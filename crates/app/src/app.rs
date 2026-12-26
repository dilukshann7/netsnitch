//! The window: backdrop, header, navigation, notices and dialogs around pages.

mod menus;

use std::sync::mpsc::{self, Receiver, Sender};

use egui::{
    Align2, Color32, CursorIcon, Id, Rect, ResizeDirection, Sense, Ui, ViewportCommand, pos2, vec2,
};
use jiff::Zoned;
use jiff::civil::Weekday;
use netsnitch_protocol::{
    Allowance, AppGroupId, AppId, Filter, NetworkId, Request, RuleKey, Target,
};

use crate::alerts::Seen;
use crate::changes::{Change, Job};
use crate::data::{Data, Link};
use crate::hidden::{self, Opens};
use crate::icons::{self, AppIcons, Icon};
use crate::pages::dialogs::{Dialog, Step};
use crate::prefs::{Kind, Prefs};
use crate::theme::{self, Face, Weight};
use crate::time::{self, Clock};
use crate::timeframe::{Calendar, Timeframe};
use crate::toasts::Toasts;
use crate::widgets::{self, Look};
use crate::win::{self, Setup, SetupError};
use crate::{explain, format, gpu, notices, pages};

pub const MIN_SIZE: egui::Vec2 = vec2(1040.0, 680.0);
pub const MARGIN: f32 = 18.0;
pub const GAP: f32 = 14.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Overview,
    Apps,
    Connections,
    Networks,
    Rules,
    Analytics,
}

const PAGES: [(Page, &str, Icon); 6] = [
    (Page::Overview, "Overview", Icon::Overview),
    (Page::Apps, "Apps", Icon::Apps),
    (Page::Connections, "Connections", Icon::Connections),
    (Page::Networks, "Networks", Icon::Networks),
    (Page::Rules, "Rules", Icon::Rules),
    (Page::Analytics, "Analytics", Icon::Analytics),
];

impl Page {
    /// Finds a page by its name in the navigation, in any case.
    pub fn named(name: &str) -> Option<Self> {
        // What this page was called before it could do more.
        if name.eq_ignore_ascii_case("history") {
            return Some(Self::Analytics);
        }
        PAGES
            .iter()
            .find(|(_, n, _)| n.eq_ignore_ascii_case(name))
            .map(|(page, ..)| *page)
    }

    pub fn name(self) -> &'static str {
        PAGES[self as usize].1
    }

    /// The other way round from `page as usize`.
    pub fn at(index: usize) -> Option<Self> {
        PAGES.get(index).map(|(page, ..)| *page)
    }
}

/// What a page wants done once it has finished drawing.
pub enum Action {
    Go(Page),
    OpenApp(AppId),
    Analyze(Timeframe, Filter),
    /// A change to rules, groups, blocks or allowances. Reported with an undo.
    Change(Change),
    EditRule(RuleKey),
    /// Opens the rule for all the time, or starts a new one.
    AddRule(Target),
    /// Starts a new rule for certain times.
    AddTimes(Target),
    /// Starts a new group, with this app in it.
    AddGroup(Option<AppId>),
    EditGroup(AppGroupId),
    /// Asks first if rules go with it.
    RemoveGroup(AppGroupId),
    AddAllowance,
    /// `None` is the whole PC.
    EditAllowance(Option<NetworkId>),
    AddBlock,
    /// Whether to tell when this app uses unusually much.
    Mind(AppId, bool),
    Copy(String),
    /// Suggested file name and contents.
    Export(String, Vec<format::CsvRow>),
}

impl Action {
    pub fn change(request: Request) -> Self {
        Self::Change(request.into())
    }
}

/// Everything a page gets to work with.
pub struct Cx<'a> {
    pub data: &'a mut Data,
    pub icons: &'a mut AppIcons,
    pub now: Zoned,
    pub first_weekday: Weekday,
    pub prefs: &'a Prefs,
    pub actions: Vec<Action>,
}

impl Cx<'_> {
    pub fn calendar(&self) -> Calendar {
        let now = time::seconds(&self.now);
        Calendar {
            now: self.now.clone(),
            first_weekday: self.first_weekday,
            since: self.data.status.as_ref().map_or(now, |s| s.recording_since),
        }
    }
}

/// Results from threads that wait on a dialog.
enum Finished {
    Setup(Setup, Result<(), SetupError>),
    Export(Result<String, String>),
}

pub struct App {
    pub page: Page,
    pub overview: pages::overview::State,
    pub apps: pages::apps::State,
    pub connections: pages::connections::State,
    pub networks: pages::networks::State,
    pub rules: pages::rules::State,
    pub analytics: pages::analytics::State,
    pub setup_error: Option<(Setup, SetupError)>,
    pub settings_open: bool,
    pub bell_open: bool,
    data: Data,
    icons: AppIcons,
    clock: Clock,
    demo: bool,
    first_name: Option<String>,
    pub first_weekday: Weekday,
    setup_running: Option<Setup>,
    confirm_removal: bool,
    pub dialog: Option<Dialog>,
    seen: Seen,
    pub prefs: Prefs,
    /// What the tray, or a second start of this program, wants shown.
    pub opened: Option<Receiver<Opens>>,
    toasts: Toasts,
    /// Changes that are on their way.
    jobs: Vec<Job>,
    finished: Receiver<Finished>,
    report: Sender<Finished>,
    #[cfg(test)]
    pub exported: Option<(String, Vec<format::CsvRow>)>,
}

impl App {
    pub fn new(ctx: &egui::Context, data: Data, clock: Clock, demo: bool) -> Self {
        theme::install_fonts(ctx);
        theme::install_style(ctx);
        let wake = ctx.clone();
        let (report, finished) = mpsc::channel();
        let (seen, prefs) = if demo {
            (Seen::default(), Prefs::in_memory())
        } else {
            (Seen::load("new-apps-seen"), Prefs::load())
        };
        Self {
            page: Page::Overview,
            overview: Default::default(),
            apps: Default::default(),
            connections: Default::default(),
            networks: Default::default(),
            rules: Default::default(),
            analytics: Default::default(),
            setup_error: None,
            settings_open: false,
            bell_open: false,
            data,
            icons: AppIcons::new(move || wake.request_repaint()),
            clock,
            demo,
            first_name: if demo {
                Some("Alex".into())
            } else {
                win::first_name()
            },
            first_weekday: win::first_weekday(),
            setup_running: None,
            confirm_removal: false,
            dialog: None,
            seen,
            prefs,
            opened: None,
            toasts: Toasts::default(),
            jobs: Vec::new(),
            finished,
            report,
            #[cfg(test)]
            exported: None,
        }
    }

    /// Nothing is loading, so a screenshot taken now is complete.
    pub fn settled(&self) -> bool {
        !self.icons.busy() && !self.data.busy() && self.data.link != Link::Connecting
    }

    #[cfg(test)]
    pub fn use_system_clock(&mut self) {
        self.clock = Clock::System;
    }

    #[cfg(test)]
    pub fn link(&self) -> &Link {
        &self.data.link
    }

    #[cfg(test)]
    pub fn data(&self) -> &Data {
        &self.data
    }

    #[cfg(test)]
    pub fn newest_tick(&self) -> u64 {
        self.data.ticks.back().map_or(0, |t| t.seq)
    }

    pub fn now(&self) -> Zoned {
        self.clock.now()
    }

    pub fn show(&mut self, ui: &mut Ui) {
        let ctx = ui.ctx().clone();
        self.data.pump();
        self.icons.pump(&ctx);
        let now = self.clock.now();
        self.data.tell_time(&now);
        self.receive();
        if let Some(rest) = self.data.quiet_for(&now) {
            // A schedule begins or ends then, and something looks different.
            ctx.request_repaint_after(rest);
        }

        let visible = ctx.viewport_rect();
        // Windows can force a window below its minimum. Pages are then cut off
        // instead of squeezed to sizes their layouts cannot handle.
        let window = Rect::from_min_size(visible.min, visible.size().max(MIN_SIZE));
        let online = self.data.link == Link::Online;
        let reach = match (online, self.page) {
            (false, _) => window.height() * 2.1,
            (true, Page::Overview) => 560.0,
            (true, _) => 400.0,
        };
        let reach = widgets::spring(&ctx, Id::unique("reach"), f64::from(reach)) as f32;
        // The gradient drifts while pages change and rests otherwise.
        let index = PAGES
            .iter()
            .position(|(p, ..)| *p == self.page)
            .unwrap_or(0);
        let phase = widgets::spring(&ctx, Id::unique("phase"), index as f64 * 0.8) as f32;
        let light = widgets::spring(&ctx, Id::unique("light"), if online { 0.8 } else { 0.45 });
        gpu::backdrop(
            ui.painter(),
            window,
            reach,
            light as f32,
            phase + 0.4,
            theme::PAGE,
        );

        let mut actions = Vec::new();
        self.title_bar(ui, window, online);
        if online {
            self.content(ui, window, &mut actions);
        } else {
            let action = pages::onboarding::show(
                ui,
                window,
                &self.data.link,
                self.setup_running,
                self.setup_error.as_ref(),
            );
            match action {
                Some(pages::onboarding::Action::Install) => self.start_setup(&ctx, Setup::Install),
                Some(pages::onboarding::Action::Retry) => self.data.reconnect(),
                None => {}
            }
        }
        if online {
            self.show_dialog(&ctx, &mut actions);
        }
        actions.extend(self.toasts.show(&ctx, window));
        for action in actions {
            self.run(&ctx, action);
        }
        self.data.flush();
        resize_edges(ui, visible);
    }

    fn content(&mut self, ui: &mut Ui, window: Rect, actions: &mut Vec<Action>) {
        let ctx = ui.ctx().clone();
        let mut area = Rect::from_min_max(
            pos2(window.left() + MARGIN, window.top() + 62.0),
            window.max - vec2(MARGIN, MARGIN),
        );
        let notices = notices::collect(&self.data, &self.calendar(), &self.seen.hidden);
        let (height, clicked) = notices::show(ui, area, notices);
        area.min.y += height;
        match clicked {
            Some(notices::Clicked::Do(action)) => actions.push(action),
            Some(notices::Clicked::Hide(mark)) => {
                self.seen.hidden.insert(mark);
                self.seen.save();
            }
            None => {}
        }
        let shown = Id::unique("shown-page");
        let since = Id::unique("shown-since");
        let now = ctx.input(|i| i.time);
        let page = self.page as usize;
        if ctx.data(|d| d.get_temp::<usize>(shown)) != Some(page) {
            ctx.data_mut(|d| {
                d.insert_temp(shown, page);
                d.insert_temp(since, now);
            });
        }
        let age = (now - ctx.data(|d| d.get_temp::<f64>(since)).unwrap_or(now)) as f32;
        let enter = 1.0 - (1.0 - (age / 0.24).clamp(0.0, 1.0)).powi(3);
        if enter < 1.0 {
            ctx.request_repaint();
        }
        let area = area.translate(vec2(0.0, (1.0 - enter) * 10.0));
        let mut cx = Cx {
            data: &mut self.data,
            icons: &mut self.icons,
            now: self.clock.now(),
            first_weekday: self.first_weekday,
            prefs: &self.prefs,
            actions: Vec::new(),
        };
        widgets::inside(ui, window, ("page", page), |ui| {
            ui.set_opacity(0.15 + 0.85 * enter);
            match self.page {
                Page::Overview => {
                    let name = self.first_name.as_deref();
                    pages::overview::show(ui, area, &mut self.overview, name, &mut cx);
                }
                Page::Apps => pages::apps::show(ui, area, &mut self.apps, &mut cx),
                Page::Connections => {
                    pages::connections::show(ui, area, &mut self.connections, &mut cx);
                }
                Page::Networks => pages::networks::show(ui, area, &mut self.networks, &mut cx),
                Page::Rules => pages::rules::show(ui, area, &mut self.rules, &mut cx),
                Page::Analytics => pages::analytics::show(ui, area, &mut self.analytics, &mut cx),
            }
        });
        actions.append(&mut cx.actions);
    }

    fn calendar(&self) -> Calendar {
        let now = self.clock.now();
        let seconds = time::seconds(&now);
        Calendar {
            now,
            first_weekday: self.first_weekday,
            since: self
                .data
                .status
                .as_ref()
                .map_or(seconds, |s| s.recording_since),
        }
    }

    fn show_dialog(&mut self, ctx: &egui::Context, actions: &mut Vec<Action>) {
        let Some(mut dialog) = self.dialog.take() else {
            return;
        };
        let mut cx = Cx {
            data: &mut self.data,
            icons: &mut self.icons,
            now: self.clock.now(),
            first_weekday: self.first_weekday,
            prefs: &self.prefs,
            actions: Vec::new(),
        };
        let step = dialog.show(ctx, &mut cx);
        actions.append(&mut cx.actions);
        match step {
            Step::Close => return,
            Step::Send(request) => {
                dialog.error = None;
                dialog.waiting = Some(request.clone());
                actions.push(Action::change(request));
            }
            Step::Stay => {}
        }
        self.dialog = Some(dialog);
    }

    /// Tells about allowances that just ran low or out.
    fn watch_allowances(&mut self) {
        let news = self.seen.news(self.data.allowances());
        if news.is_empty() {
            return;
        }
        self.seen.save();
        if !self.demo && self.prefs.wants(Kind::Allowance) && hidden::is_tray_running() {
            // The same words twice at the same moment are no help.
            return;
        }
        for (state, percent) in news {
            let holder = explain::holder(&self.data, state.network);
            let text = if percent == 100 {
                format!("Data allowance used up: {holder}")
            } else {
                let left = state.allowance.bytes.saturating_sub(state.used);
                format!(
                    "Data allowance nearly used up: {holder} has {} left",
                    format::bytes(left)
                )
            };
            self.toasts.push(text, false, None);
        }
    }

    fn title_bar(&mut self, ui: &mut Ui, window: Rect, online: bool) {
        let ctx = ui.ctx().clone();
        let bar = Rect::from_min_size(window.min, vec2(window.width(), 58.0));
        // Below the buttons, so they win where they overlap.
        let drag = ui.interact(bar, Id::unique("title-bar"), Sense::click_and_drag());
        let maximized = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
        if drag.double_clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        } else if drag.drag_started_by(egui::PointerButton::Primary) {
            ctx.send_viewport_cmd(ViewportCommand::StartDrag);
        }

        icons::logo(
            ui.painter(),
            bar.min + vec2(24.0, 21.0),
            16.0,
            Color32::WHITE,
        );
        let brand = Face::new(20.0, Weight::Medium, Color32::WHITE);
        let at = bar.min + vec2(62.0, 29.5);
        let mut left =
            theme::text(ui.painter(), at, Align2::LEFT_CENTER, "NetSnitch", brand).right();
        if self.demo {
            let tag = Rect::from_min_size(pos2(left + 10.0, bar.top() + 19.5), vec2(76.0, 20.0));
            gpu::panel(
                ui.painter(),
                tag,
                10.0,
                [theme::white(0.92); 2],
                Color32::TRANSPARENT,
            );
            let face = Face::new(11.0, Weight::Semibold, theme::WARN);
            theme::text(
                ui.painter(),
                tag.center(),
                Align2::CENTER_CENTER,
                "Demo data",
                face,
            );
            left = tag.right();
        }

        let mut right = bar.right() - 12.0;
        let mut slot = |width: f32| {
            right -= width;
            Rect::from_center_size(
                pos2(right + width / 2.0, bar.top() + 29.0),
                vec2(32.0, 32.0),
            )
        };
        let close = slot(36.0);
        let max = slot(36.0);
        let min = slot(36.0);
        if self.light_icon(ui, close, Icon::Close, "Close").clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
        let (icon, name) = if maximized {
            (Icon::Restore, "Restore")
        } else {
            (Icon::Maximize, "Maximize")
        };
        if self.light_icon(ui, max, icon, name).clicked() {
            ctx.send_viewport_cmd(ViewportCommand::Maximized(!maximized));
        }
        if self
            .light_icon(ui, min, Icon::Minimize, "Minimize")
            .clicked()
        {
            ctx.send_viewport_cmd(ViewportCommand::Minimized(true));
        }
        if !online {
            return;
        }
        slot(10.0);
        let gear = slot(38.0);
        let bell = slot(38.0);
        self.settings(ui, gear);
        self.bell(ui, bell);

        let room = bell.left() - 14.0 - (left + 14.0);
        let gaps = 6.0 * (PAGES.len() - 1) as f32;
        let measure = |icons: bool| -> Vec<f32> {
            let width = |(_, label, icon): &(Page, &str, Icon)| {
                widgets::button_width(ui, label, icons.then_some(*icon))
            };
            PAGES.iter().map(width).collect()
        };
        // Names matter more than symbols when it gets tight.
        let with_icons = measure(true);
        let icons = with_icons.iter().sum::<f32>() + gaps <= room + 40.0;
        let widths = if icons { with_icons } else { measure(false) };
        let full = widths.iter().sum::<f32>() + gaps;
        let squeeze = ((full - room) / PAGES.len() as f32).max(0.0);
        let total = full.min(room);
        let mut x = (bar.center().x - total / 2.0)
            .min(bell.left() - 14.0 - total)
            .max(left + 14.0);
        for ((page, label, icon), width) in PAGES.into_iter().zip(widths) {
            let width = width - squeeze;
            let rect = Rect::from_min_size(pos2(x, bar.top() + 11.0), vec2(width, 36.0));
            let current = page == self.page;
            let icon = icons.then_some(icon);
            if widgets::button(ui, rect, label, icon, Look::Nav(current), true).clicked() {
                self.page = page;
            }
            x += width + 6.0;
        }
    }

    /// A header icon button that stays readable where the backdrop turns pale.
    fn light_icon(&self, ui: &mut Ui, rect: Rect, icon: Icon, name: &str) -> egui::Response {
        let response = ui.interact(rect, Id::unique(("window", name)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, name));
        let lit = ui.ctx().animate_bool(response.id, response.hovered());
        let close = icon == Icon::Close;
        let fill = if close {
            theme::BAD.gamma_multiply(lit)
        } else {
            theme::white(0.16 + 0.34 * lit)
        };
        if close {
            gpu::panel(
                ui.painter(),
                rect,
                16.0,
                [theme::white(0.16); 2],
                Color32::TRANSPARENT,
            );
        }
        gpu::panel(ui.painter(), rect, 16.0, [fill; 2], Color32::TRANSPARENT);
        widgets::focus_ring(ui.painter(), rect, 16.0, &response);
        // The corner is pale behind the pages and dark behind the welcome screen.
        let ink = if self.data.link == Link::Online {
            Color32::from_rgb(0x04, 0x32, 0x43)
        } else {
            Color32::WHITE
        };
        let color = if close {
            gpu::mix(ink, Color32::WHITE, lit)
        } else {
            ink
        };
        let at = Rect::from_center_size(rect.center(), vec2(17.0, 17.0));
        icons::paint(ui.painter(), at, icon, color);
        response.on_hover_text(name)
    }

    fn open_app(&mut self, app: AppId) {
        self.page = Page::Apps;
        self.apps.open(app);
    }

    fn run(&mut self, ctx: &egui::Context, action: Action) {
        match action {
            Action::Go(page) => self.page = page,
            Action::OpenApp(app) => self.open_app(app),
            Action::Analyze(timeframe, filter) => {
                self.page = Page::Analytics;
                self.analytics.open(timeframe, filter);
            }
            Action::Change(change) => {
                if let Some(job) = Job::new(&self.data, change) {
                    self.data.change(job.sent.clone());
                    self.jobs.push(job);
                }
            }
            Action::EditRule(key) => {
                self.dialog = Some(Dialog::edit_rule(key, self.data.saved(key)));
            }
            Action::AddRule(target) => {
                let saved = self.data.rule(target);
                self.dialog = Some(if target == Target::EVERYTHING || saved.is_empty() {
                    Dialog::add_rule(target)
                } else {
                    let schedule = None;
                    Dialog::edit_rule(RuleKey { target, schedule }, saved)
                });
            }
            Action::AddTimes(target) => self.dialog = Some(Dialog::add_times(target)),
            Action::AddGroup(app) => {
                self.dialog = Some(Dialog::group(None, "", app.as_slice()));
            }
            Action::EditGroup(id) => {
                if let Some(group) = self.data.group(id) {
                    self.dialog = Some(Dialog::group(Some(id), &group.name, &group.members));
                }
            }
            Action::RemoveGroup(id) => {
                if explain::group_rules(&self.data, id).is_empty() {
                    return self.run(ctx, Action::change(Request::RemoveGroup(id)));
                }
                self.dialog = Some(Dialog::remove_group(id));
            }
            Action::AddAllowance => self.dialog = Some(self.allowance_dialog(None, None)),
            Action::EditAllowance(network) => {
                let known = self.data.allowance(network).map(|a| a.allowance);
                self.dialog = Some(self.allowance_dialog(network, known));
            }
            Action::AddBlock => self.dialog = Some(Dialog::block()),
            Action::Mind(app, on) => {
                self.prefs.mind(app, on);
                self.save_prefs();
            }
            Action::Copy(text) => {
                self.toast(format!("Copied {text}"), true);
                ctx.copy_text(text);
            }
            Action::Export(name, rows) => {
                #[cfg(test)]
                {
                    self.exported = Some((name.clone(), rows.clone()));
                }
                let report = self.report.clone();
                let wake = ctx.clone();
                std::thread::spawn(move || {
                    if let Some(result) = export(&name, &rows) {
                        let _ = report.send(Finished::Export(result));
                        wake.request_repaint();
                    }
                });
            }
        }
        ctx.request_repaint();
    }

    fn allowance_dialog(&self, network: Option<NetworkId>, known: Option<Allowance>) -> Dialog {
        let weekday = self.first_weekday.to_monday_zero_offset() as u8;
        Dialog::allowance(network, known, weekday)
    }

    fn start_setup(&mut self, ctx: &egui::Context, setup: Setup) {
        if self.setup_running.is_some() {
            return;
        }
        self.setup_running = Some(setup);
        self.setup_error = None;
        let report = self.report.clone();
        let wake = ctx.clone();
        std::thread::spawn(move || {
            let _ = report.send(Finished::Setup(setup, win::run_setup(setup)));
            wake.request_repaint();
        });
    }

    /// Shows what the tray or the command line asks for.
    pub fn open(&mut self, opens: Opens) {
        if let Some(page) = opens.page {
            self.page = page;
        }
        if let Some(app) = opens.app {
            self.open_app(app);
        }
    }

    /// Switches the tray icon on or off, now and for the next time.
    fn set_tray(&mut self, on: bool) {
        self.prefs.tray = on;
        self.save_prefs();
        if self.demo {
            return;
        }
        if on {
            hidden::start_tray();
        } else {
            hidden::stop_tray();
            hidden::start_at_sign_in(false);
        }
    }

    fn save_prefs(&mut self) {
        if let Err(error) = self.prefs.save() {
            self.toast(format!("The setting could not be saved: {error}"), false);
        }
    }

    fn receive(&mut self) {
        let opened = self.opened.iter().flat_map(Receiver::try_iter).last();
        if let Some(opens) = opened {
            self.open(opens);
        }
        while let Ok(done) = self.finished.try_recv() {
            match done {
                Finished::Setup(setup, result) => {
                    self.setup_running = None;
                    self.confirm_removal = false;
                    match result {
                        Ok(()) => {
                            self.settings_open = false;
                            self.data.reconnect();
                            match setup {
                                Setup::Install if self.prefs.tray => hidden::start_tray(),
                                Setup::Install => {}
                                // It would only say that nothing is recorded.
                                Setup::Uninstall => hidden::stop_tray(),
                            }
                        }
                        Err(error) if setup == Setup::Uninstall => {
                            self.toast(pages::onboarding::explain(setup, &error), false);
                        }
                        Err(error) => self.setup_error = Some((setup, error)),
                    }
                }
                Finished::Export(Ok(path)) => self.toast(format!("Saved {path}"), true),
                Finished::Export(Err(error)) => {
                    self.toast(format!("The file could not be saved: {error}"), false);
                }
            }
        }
        for (request, result) in std::mem::take(&mut self.data.changes) {
            let Some(index) = self.jobs.iter().position(|job| job.sent == request) else {
                continue;
            };
            let next = match &result {
                Ok(response) => self.jobs[index].answered(response),
                Err(_) => None,
            };
            if let Some(next) = next {
                self.data.change(next);
                continue;
            }
            let job = self.jobs.remove(index);
            // The dialog waits for the first request, which is the one it sent.
            let ours = |d: &Dialog| {
                d.waiting.is_some() && d.waiting.as_ref() == job.change.requests.first()
            };
            let asked = self.dialog.as_ref().is_some_and(ours);
            match result {
                Ok(_) => {
                    let cal = self.calendar();
                    let text = explain::done(&self.data, &job.change, job.undo.as_ref(), &cal);
                    self.toasts.push(text, true, job.undo.map(Action::Change));
                    if asked {
                        self.dialog = None;
                    }
                }
                // The dialog is still open and says it there.
                Err(error) if asked => {
                    if let Some(dialog) = &mut self.dialog {
                        dialog.waiting = None;
                        dialog.error = Some(error);
                    }
                }
                Err(error) if job.begun => {
                    let undo = job.undo.map(Action::Change);
                    self.toasts
                        .push(format!("Not all of it was saved: {error}"), false, undo);
                }
                Err(error) => self.toast(format!("Not saved: {error}"), false),
            }
        }
        self.watch_allowances();
    }

    fn toast(&mut self, text: String, good: bool) {
        self.toasts.push(text, good, None);
    }
}

/// Lets a frameless window be resized by its edges.
fn resize_edges(ui: &mut Ui, window: Rect) {
    let ctx = ui.ctx();
    let fixed = ctx.input(|i| {
        let v = i.viewport();
        v.maximized.unwrap_or(false) || v.fullscreen.unwrap_or(false)
    });
    let Some(at) = ctx.input(|i| i.pointer.hover_pos()).filter(|_| !fixed) else {
        return;
    };
    const EDGE: f32 = 5.0;
    const CORNER: f32 = 14.0;
    let near = |a: f32, b: f32, reach: f32| (a - b).abs() <= reach;
    let (l, r) = (
        near(at.x, window.left(), EDGE),
        near(at.x, window.right(), EDGE),
    );
    let (t, b) = (
        near(at.y, window.top(), EDGE),
        near(at.y, window.bottom(), EDGE),
    );
    let (cl, cr) = (
        near(at.x, window.left(), CORNER),
        near(at.x, window.right(), CORNER),
    );
    let (ct, cb) = (
        near(at.y, window.top(), CORNER),
        near(at.y, window.bottom(), CORNER),
    );
    let (direction, cursor) = if (t && cl) || (l && ct) {
        (ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest)
    } else if (t && cr) || (r && ct) {
        (ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast)
    } else if (b && cl) || (l && cb) {
        (ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest)
    } else if (b && cr) || (r && cb) {
        (ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast)
    } else if l {
        (ResizeDirection::West, CursorIcon::ResizeWest)
    } else if r {
        (ResizeDirection::East, CursorIcon::ResizeEast)
    } else if t {
        (ResizeDirection::North, CursorIcon::ResizeNorth)
    } else if b {
        (ResizeDirection::South, CursorIcon::ResizeSouth)
    } else {
        return;
    };
    ctx.set_cursor_icon(cursor);
    if ctx.input(|i| i.pointer.primary_pressed()) {
        ctx.send_viewport_cmd(ViewportCommand::BeginResize(direction));
    }
}

/// Asks where to save and writes the file. `None` when the person cancelled.
fn export(name: &str, rows: &[format::CsvRow]) -> Option<Result<String, String>> {
    let path = choose_file(name)?;
    let shown = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    Some(
        std::fs::write(&path, format::csv(rows))
            .map(|()| shown)
            .map_err(|e| e.to_string()),
    )
}

#[cfg(not(test))]
fn choose_file(name: &str) -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .set_title("Export usage")
        .set_file_name(name)
        .add_filter("CSV", &["csv"])
        .save_file()
}

/// Tests look at the rows and must never open a dialog.
#[cfg(test)]
fn choose_file(_: &str) -> Option<std::path::PathBuf> {
    None
}

/// Unwraps one kind of cached answer.
#[macro_export]
macro_rules! answer {
    ($value:expr, $kind:ident) => {
        match $value.as_deref() {
            Some(netsnitch_protocol::Response::$kind(rows)) => Some(rows),
            _ => None,
        }
    };
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut Ui, _frame: &mut eframe::Frame) {
        self.show(ui);
    }

    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        gpu::clear()
    }
}
