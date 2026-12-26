//! The dialogs for rules, data allowances and blocked destinations. Any page
//! can open them, so there is one way to edit each of these.

use egui::{
    Align2, Color32, CursorIcon, Id, Modal, Popup, PopupCloseBehavior, Rect, ScrollArea, Sense, Ui,
    pos2, vec2,
};
use netsnitch_protocol::{
    Access, Allowance, AppId, Counted, Destination, MAX_BLOCKS, NetworkId, NetworkKind, OnceUsed,
    Period, Protocol, Request, Rule, Target,
};

use super::analytics::names::network_icon;
use super::editor::{self, Flow, Limit};
use crate::app::Cx;
use crate::format::{self, SizeUnit};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::timeframe::Calendar;
use crate::widgets::{self, Look};
use crate::{allowance, destinations, time};

pub enum Form {
    Rule(RuleForm),
    Allowance(AllowanceForm),
    Block(BlockForm),
}

pub struct Dialog {
    form: Form,
    /// The change this dialog sent and has no answer to yet.
    pub waiting: Option<Request>,
    /// Why the service refused it.
    pub error: Option<String>,
}

pub enum Step {
    Stay,
    Close,
    Send(Request),
}

impl Dialog {
    fn new(form: Form) -> Self {
        Self {
            form,
            waiting: None,
            error: None,
        }
    }

    /// A new rule, starting from what is already known about it.
    pub fn add_rule(app: Option<AppId>, network: Option<NetworkId>) -> Self {
        let mut form = RuleForm::new(Target { app, network }, Rule::default());
        form.adding = true;
        Self::new(Form::Rule(form))
    }

    pub fn edit_rule(target: Target, rule: Rule) -> Self {
        Self::new(Form::Rule(RuleForm::new(target, rule)))
    }

    /// `known` is the allowance to edit, or `None` for a new one.
    pub fn allowance(
        network: Option<NetworkId>,
        known: Option<Allowance>,
        first_weekday: u8,
    ) -> Self {
        let form = AllowanceForm::new(network, known, first_weekday);
        Self::new(Form::Allowance(form))
    }

    pub fn block() -> Self {
        Self::new(Form::Block(BlockForm::default()))
    }

    pub fn show(&mut self, ctx: &egui::Context, cx: &mut Cx<'_>) -> Step {
        let title = match &self.form {
            Form::Rule(form) if form.adding => "Add rule",
            Form::Rule(_) => "Edit rule",
            Form::Allowance(form) if form.known => "Edit data allowance",
            Form::Allowance(_) => "Add data allowance",
            Form::Block(_) => "Block an address or port",
        };
        let mut step = Step::Stay;
        let shade = Color32::from_rgba_unmultiplied(4, 34, 46, 120);
        let modal = Modal::new(Id::unique("dialog"))
            // Tinted, so that white controls stand out as they do on cards.
            .frame(widgets::popup_frame(0).fill(Color32::from_rgb(0xe9, 0xf0, 0xf3)))
            .backdrop_color(shade);
        let response = modal.show(ctx, |ui| {
            const WIDTH: f32 = 500.0;
            let origin = ui.cursor().min;
            let mut flow = Flow {
                left: origin.x + 24.0,
                width: WIDTH - 48.0,
                y: origin.y + 20.0,
            };
            let head = flow.take(30.0);
            let face = Face::new(19.0, Weight::Medium, theme::INK);
            theme::text(
                ui.painter(),
                head.left_center(),
                Align2::LEFT_CENTER,
                title,
                face,
            );
            let close =
                Rect::from_center_size(head.right_center() - vec2(12.0, 0.0), vec2(30.0, 30.0));
            if widgets::icon_button(ui, close, Icon::Close, "Close dialog", Look::Bare).clicked() {
                step = Step::Close;
            }
            flow.y += 10.0;
            let ready = match &mut self.form {
                Form::Rule(form) => form.show(ui, &mut flow, cx),
                Form::Allowance(form) => form.show(ui, &mut flow, cx),
                Form::Block(form) => form.show(ui, &mut flow, cx),
            };
            if let Some(sent) = self.buttons(ui, &mut flow, ready) {
                step = sent;
            }
            // Text fields move the cursor, so say outright what was used.
            let size = vec2(WIDTH, flow.y + 20.0 - origin.y);
            ui.expand_to_include_rect(Rect::from_min_size(origin, size));
        });
        let escape = || ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        // A click beside the dialog does not close it: too easy to lose input.
        if response.is_top_modal && !response.any_popup_open && escape() {
            return Step::Close;
        }
        step
    }

    fn buttons(
        &self,
        ui: &mut Ui,
        flow: &mut Flow,
        ready: Result<Request, Option<String>>,
    ) -> Option<Step> {
        let error = match (&self.error, &ready) {
            (_, Err(Some(error))) => Some(error.clone()),
            (Some(refused), _) => Some(format!("Not saved: {refused}")),
            _ => None,
        };
        if let Some(error) = error {
            flow.y += 6.0;
            editor::remark(
                ui,
                flow,
                &format::sentence(&error),
                editor::ALARM,
                theme::BAD,
            );
        }
        flow.y += 8.0;
        let row = flow.take(36.0);
        let mut out = None;
        let waiting = self.waiting.is_some();
        let verb = match self.form {
            Form::Block(_) => "Block",
            _ => "Save",
        };
        let label = if waiting { "Saving…" } else { verb };
        let save = Rect::from_min_size(row.right_top() - vec2(96.0, 0.0), vec2(96.0, 36.0));
        let enabled = ready.is_ok() && !waiting;
        if widgets::button(ui, save, label, None, Look::Teal, enabled).clicked()
            && let Ok(request) = ready
        {
            out = Some(Step::Send(request));
        }
        let cancel = save
            .translate(vec2(-90.0, 0.0))
            .with_max_x(save.left() - 8.0);
        if widgets::button(ui, cancel, "Cancel", None, Look::Bare, true).clicked() {
            out = Some(Step::Close);
        }
        if let Form::Allowance(form) = &self.form
            && form.known
        {
            let remove = Rect::from_min_size(row.min, vec2(96.0, 36.0));
            if widgets::button(ui, remove, "Remove", None, Look::Danger, !waiting).clicked() {
                out = Some(Step::Send(Request::SetAllowance {
                    network: form.network,
                    allowance: None,
                }));
            }
        }
        out
    }
}

/// Everything there is to say about one labelled control.
fn labelled(ui: &Ui, flow: &mut Flow, label: &str) -> Rect {
    let row = flow.take(44.0);
    let at = row.left_center();
    theme::text(ui.painter(), at, Align2::LEFT_CENTER, label, theme::BODY);
    Rect::from_min_max(
        pos2(row.left() + 140.0, row.top() + 5.0),
        row.max - vec2(0.0, 5.0),
    )
}

/// "Any network" and every network, connected ones first.
pub fn network_choices(cx: &Cx<'_>, any: &str) -> Vec<(Option<NetworkId>, String)> {
    let mut networks: Vec<_> = cx
        .data
        .catalog
        .networks
        .iter()
        .filter(|n| n.kind != NetworkKind::Loopback)
        .collect();
    networks.sort_by_key(|n| (cx.data.active(n.id).is_none(), n.name.to_lowercase()));
    let mut out = vec![(None, any.to_owned())];
    out.extend(networks.into_iter().map(|n| {
        let same = |o: &&netsnitch_protocol::NetworkInfo| o.name == n.name;
        let twins = cx.data.catalog.networks.iter().filter(same).count() > 1;
        let name = if twins {
            format!("{} ({})", n.name, n.adapter)
        } else {
            n.name.clone()
        };
        (Some(n.id), name)
    }));
    out
}

pub fn network_menu(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    current: &mut Option<NetworkId>,
    choices: &[(Option<NetworkId>, String)],
) -> bool {
    let options: Vec<_> = choices.iter().map(|(n, l)| (*n, l.as_str())).collect();
    widgets::dropdown(ui, rect, name, current, &options)
}

pub struct RuleForm {
    adding: bool,
    target: Target,
    down: Limit,
    up: Limit,
    access: Access,
    picker: bool,
    search: String,
}

impl RuleForm {
    fn new(target: Target, rule: Rule) -> Self {
        Self {
            adding: false,
            target,
            down: Limit::from(rule.down_limit),
            up: Limit::from(rule.up_limit),
            access: rule.access,
            picker: false,
            search: String::new(),
        }
    }

    /// Takes over the rule a newly picked target already has.
    fn load(&mut self, cx: &Cx<'_>) {
        let saved = cx.data.rule(self.target);
        if !saved.is_empty() {
            self.down = Limit::from(saved.down_limit);
            self.up = Limit::from(saved.up_limit);
            self.access = saved.access;
        }
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let everything = !self.adding && self.target == Target::EVERYTHING;
        if everything {
            flow.words(ui, "For everything on this PC together.", theme::SMALL, 0.0);
        } else {
            let place = labelled(ui, flow, "App");
            let mut changed = self.app_picker(ui, place, cx);
            let place = labelled(ui, flow, "Network");
            let choices = network_choices(cx, "Any network");
            changed |= network_menu(
                ui,
                place,
                "Rule network",
                &mut self.target.network,
                &choices,
            );
            if changed && self.adding {
                self.load(cx);
            }
        }
        let app = self.target.app.and_then(|id| cx.data.app(id));
        let can = app.is_none_or(|a| a.can_block);
        if !can {
            self.access = Access::Unset;
        }

        flow.y += 6.0;
        self.down.row(ui, flow, "Limit download");
        self.up.row(ui, flow, "Limit upload");
        flow.y += 4.0;
        let place = labelled(ui, flow, "Internet access");
        let mut options = vec![(Access::Unset, "Normal"), (Access::Blocked, "Block")];
        if !everything {
            options.push((Access::Allowed, "Always allow"));
        }
        if can {
            widgets::tabs(ui, place, &mut self.access, &options);
        } else {
            let at = place.left_center();
            let text = "Shared with other Windows services, so only limits work.";
            theme::fit(
                ui.painter(),
                at,
                Align2::LEFT_CENTER,
                text,
                theme::SMALL,
                place.width(),
            );
        }
        let one_app = self.target.app.is_some();
        let about = match (self.access, one_app) {
            _ if !can => "",
            (Access::Unset, true) => "Follows the rules for its network and the whole PC.",
            (Access::Unset, false) => "Follows the rules for single apps and the whole PC.",
            (Access::Blocked, true) => {
                "Nothing it sends or receives gets through, not even on the local network."
            }
            (Access::Blocked, false) => {
                "No app reaches the internet here. The local network keeps working."
            }
            (Access::Allowed, true) => {
                "Gets through even while its network or the whole PC is blocked."
            }
            (Access::Allowed, false) => "Works even while the whole PC is blocked.",
        };
        flow.words(ui, about, theme::SMALL, 140.0);
        let network = self.target.network;
        if network.is_some_and(|n| cx.data.active(n).is_none()) {
            flow.y += 8.0;
            let text = "This network is not connected. The rule takes effect when it is.";
            editor::remark(ui, flow, text, editor::CALM, theme::INK);
        }
        let known = !cx.data.rule(self.target).is_empty();
        if self.adding && known {
            flow.y += 8.0;
            let text = "There already is a rule for this. Saving changes it.";
            editor::remark(ui, flow, text, editor::CALM, theme::INK);
        }

        let rule = Rule {
            down_limit: self.down.parse().map_err(Some)?,
            up_limit: self.up.parse().map_err(Some)?,
            access: self.access,
        };
        if self.adding && self.target == Target::EVERYTHING {
            // Not a mistake yet, so nothing is said in red.
            return Err(None);
        }
        if rule.is_empty() && !known || rule == cx.data.rule(self.target) {
            return Err(None);
        }
        Ok(Request::SetRule {
            target: self.target,
            rule,
        })
    }

    /// A button with the chosen app, and a searchable list to change it.
    fn app_picker(&mut self, ui: &mut Ui, rect: Rect, cx: &mut Cx<'_>) -> bool {
        let label = match self.target.app {
            Some(app) => cx.data.app_name(app).to_owned(),
            None => "Any app".into(),
        };
        let response = widgets::menu_button(ui, rect, "Rule app", &label);
        if response.clicked() {
            self.picker = !self.picker;
            self.search.clear();
        }
        let mut open = self.picker;
        let mut picked = None;
        Popup::from_response(&response)
            .open_bool(&mut open)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .gap(6.0)
            .width(rect.width())
            .frame(widgets::popup_frame(8))
            .show(|ui| {
                let width = rect.width() - 16.0;
                let (place, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
                let hint = "Search apps";
                let icon = Some(Icon::Search);
                widgets::field(ui, place, "Search for an app", &mut self.search, icon, hint);
                let needle = self.search.trim().to_lowercase();
                let mut apps: Vec<_> = cx
                    .data
                    .catalog
                    .apps
                    .iter()
                    .filter(|a| {
                        a.name.to_lowercase().contains(&needle)
                            || a.path.to_lowercase().contains(&needle)
                    })
                    .map(|a| (a.name.to_lowercase(), a.id, a.name.clone(), a.path.clone()))
                    .collect();
                apps.sort();
                let any = needle.is_empty();
                let rows = apps.len() + usize::from(any);
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .max_height(240.0)
                    .show_rows(ui, 34.0, rows, |ui, range| {
                        for i in range {
                            let (row, response) =
                                ui.allocate_exact_size(vec2(width, 34.0), Sense::click());
                            let app = if any { i.checked_sub(1) } else { Some(i) };
                            let name = app.map_or("Any app", |i| &apps[i].2);
                            response.widget_info(|| {
                                let name = format!("Choose {name}");
                                egui::WidgetInfo::labeled(egui::Role::MenuItemRadio, true, name)
                            });
                            if response.hovered() {
                                let fill = Color32::from_rgb(0xec, 0xf3, 0xf5);
                                ui.painter().rect_filled(row, 9, fill);
                            }
                            let at = row.left_center() + vec2(18.0, 0.0);
                            let icon = Rect::from_center_size(at, vec2(20.0, 20.0));
                            match app {
                                Some(i) => {
                                    cx.icons.paint(ui.painter(), icon, &apps[i].3, name);
                                }
                                None => icons::paint(ui.painter(), icon, Icon::Apps, theme::TEAL),
                            }
                            let at = pos2(icon.right() + 10.0, row.center().y);
                            let room = row.right() - at.x - 8.0;
                            theme::fit(
                                ui.painter(),
                                at,
                                Align2::LEFT_CENTER,
                                name,
                                theme::BODY,
                                room,
                            );
                            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                                picked = Some(app.map(|i| apps[i].1));
                            }
                        }
                    });
                if rows == 0 {
                    let (row, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
                    let text = "No app matches your search";
                    let at = row.left_center() + vec2(8.0, 0.0);
                    theme::text(ui.painter(), at, Align2::LEFT_CENTER, text, theme::SMALL);
                }
            });
        self.picker = open && picked.is_none();
        let changed = picked.is_some_and(|p| p != self.target.app);
        if let Some(app) = picked {
            self.target.app = app;
        }
        changed
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Every {
    Day,
    Week,
    Month,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Once {
    Warn,
    Slow,
    Block,
}

pub struct AllowanceForm {
    network: Option<NetworkId>,
    known: bool,
    amount: String,
    unit: SizeUnit,
    counted: Counted,
    every: Every,
    weekday: u8,
    monthday: u8,
    used: String,
    used_unit: SizeUnit,
    once: Once,
    down: Limit,
    up: Limit,
}

impl AllowanceForm {
    fn new(network: Option<NetworkId>, known: Option<Allowance>, first_weekday: u8) -> Self {
        let start = known.unwrap_or(Allowance {
            bytes: 100 << 30,
            counted: Counted::Total,
            period: Period::Month { day: 1 },
            once_used: OnceUsed::Warn,
            already_used: 0,
        });
        let (amount, unit) = format::amount_input(start.bytes);
        let (used, used_unit) = format::amount_input(start.already_used);
        let (every, weekday, monthday) = match start.period {
            Period::Day => (Every::Day, first_weekday, 1),
            Period::Week { starts } => (Every::Week, starts, 1),
            Period::Month { day } => (Every::Month, first_weekday, day),
        };
        let (once, down, up) = match start.once_used {
            OnceUsed::Warn => (Once::Warn, Some(1 << 20), None),
            OnceUsed::Block => (Once::Block, Some(1 << 20), None),
            OnceUsed::Slow {
                down_limit,
                up_limit,
            } => (Once::Slow, down_limit, up_limit),
        };
        Self {
            network,
            known: known.is_some(),
            amount,
            unit,
            counted: start.counted,
            every,
            weekday,
            monthday,
            used,
            used_unit,
            once,
            down: Limit::from(down),
            up: Limit::from(up),
        }
    }

    fn period(&self) -> Period {
        match self.every {
            Every::Day => Period::Day,
            Every::Week => Period::Week {
                starts: self.weekday,
            },
            Every::Month => Period::Month { day: self.monthday },
        }
    }

    fn read(&self) -> Result<Allowance, String> {
        let bytes = format::parse_amount(&self.amount, self.unit)?;
        if bytes == 0 {
            return Err("Enter how much may be used".into());
        }
        let already_used = if self.used.trim().is_empty() {
            0
        } else {
            format::parse_amount(&self.used, self.used_unit)?
        };
        let once_used = match self.once {
            Once::Warn => OnceUsed::Warn,
            Once::Block => OnceUsed::Block,
            Once::Slow => {
                let (down_limit, up_limit) = (self.down.parse()?, self.up.parse()?);
                if down_limit.is_none() && up_limit.is_none() {
                    return Err("Switch on at least one speed to slow down to".into());
                }
                OnceUsed::Slow {
                    down_limit,
                    up_limit,
                }
            }
        };
        Ok(Allowance {
            bytes,
            counted: self.counted,
            period: self.period(),
            once_used,
            already_used,
        })
    }

    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let place = labelled(ui, flow, "For");
        if self.known {
            let name = crate::explain::holder(cx.data, self.network);
            let at = place.left_center();
            theme::fit(
                ui.painter(),
                at,
                Align2::LEFT_CENTER,
                &name,
                theme::STRONG,
                place.width(),
            );
        } else {
            let choices = network_choices(cx, "The whole PC");
            network_menu(ui, place, "Allowance for", &mut self.network, &choices);
        }
        let amount =
            |ui: &mut Ui, place: Rect, name: &str, text: &mut String, unit: &mut SizeUnit| {
                let field = place.with_max_x(place.left() + 120.0);
                widgets::field(ui, field, name, text, None, "0");
                let menu = Rect::from_min_size(
                    field.right_top() + vec2(8.0, 0.0),
                    vec2(82.0, place.height()),
                );
                widgets::dropdown(ui, menu, &format!("{name} unit"), unit, &SizeUnit::ALL);
            };
        let place = labelled(ui, flow, "Amount");
        amount(ui, place, "Amount", &mut self.amount, &mut self.unit);
        let place = labelled(ui, flow, "Counts");
        let options = [
            (Counted::Total, "Everything"),
            (Counted::Download, "Download"),
            (Counted::Upload, "Upload"),
        ];
        widgets::tabs(ui, place, &mut self.counted, &options);
        let place = labelled(ui, flow, "Starts over");
        let options = [
            (Every::Day, "Daily"),
            (Every::Week, "Weekly"),
            (Every::Month, "Monthly"),
        ];
        widgets::tabs(ui, place, &mut self.every, &options);
        match self.every {
            Every::Day => {}
            Every::Week => {
                let place = labelled(ui, flow, "On");
                let days: Vec<_> = (0u8..).zip(allowance::WEEKDAYS).collect();
                let place = place.with_max_x(place.left() + 210.0);
                widgets::dropdown(ui, place, "Start weekday", &mut self.weekday, &days);
            }
            Every::Month => {
                let place = labelled(ui, flow, "On day");
                let names: Vec<_> = (1u8..=31).map(|d| (d, d.to_string())).collect();
                let days: Vec<_> = names.iter().map(|(d, n)| (*d, n.as_str())).collect();
                let menu = place.with_max_x(place.left() + 82.0);
                widgets::dropdown(ui, menu, "Start day", &mut self.monthday, &days);
                if self.monthday > 28 {
                    let at = pos2(menu.right() + 10.0, menu.center().y);
                    let text = "In short months, on the last day.";
                    let room = place.right() - at.x;
                    theme::fit(
                        ui.painter(),
                        at,
                        Align2::LEFT_CENTER,
                        text,
                        theme::SMALL,
                        room,
                    );
                }
            }
        }
        flow.words(
            ui,
            &this_period(self.period(), &cx.calendar()),
            theme::SMALL,
            140.0,
        );
        flow.y += 6.0;
        let place = labelled(ui, flow, "Already used");
        amount(
            ui,
            place,
            "Already used",
            &mut self.used,
            &mut self.used_unit,
        );
        let text = "In this period, before NetSnitch was recording or on other devices.";
        flow.words(ui, text, theme::SMALL, 140.0);
        flow.y += 6.0;
        let place = labelled(ui, flow, "Once used up");
        let options = [
            (Once::Warn, "Warn"),
            (Once::Slow, "Slow down"),
            (Once::Block, "Block"),
        ];
        widgets::tabs(ui, place, &mut self.once, &options);
        let whole = self.network.is_none();
        match self.once {
            Once::Warn => flow.words(ui, "Tells you, and changes nothing.", theme::SMALL, 140.0),
            Once::Block => {
                let text = if whole {
                    "Blocks all internet until it starts over. Apps you always allow still work."
                } else {
                    "Blocks the internet on this network until it starts over. Apps you always allow still work."
                };
                flow.words(ui, text, theme::SMALL, 140.0);
            }
            Once::Slow => {
                self.down.row(ui, flow, "Download at most");
                self.up.row(ui, flow, "Upload at most");
            }
        }
        let allowance = self.read().map_err(Some)?;
        let saved = cx.data.allowance(self.network).map(|a| a.allowance);
        if saved == Some(allowance) {
            return Err(None);
        }
        Ok(Request::SetAllowance {
            network: self.network,
            allowance: Some(allowance),
        })
    }
}

/// When the current period began and when the next one does.
fn this_period(period: Period, cal: &Calendar) -> String {
    let (start, end) = allowance::bounds(period, cal);
    let day = |at| {
        time::local(at, cal.now.time_zone())
            .strftime("%b %-d")
            .to_string()
    };
    if period == Period::Day {
        return "Starts over every day at midnight.".into();
    }
    format!(
        "This period began on {} and starts over {}.",
        day(start),
        allowance::starts_over(end, cal)
    )
}

#[derive(Default)]
pub struct BlockForm {
    address: String,
    port: String,
    protocol: Option<Protocol>,
    label: String,
}

impl BlockForm {
    fn show(
        &mut self,
        ui: &mut Ui,
        flow: &mut Flow,
        cx: &mut Cx<'_>,
    ) -> Result<Request, Option<String>> {
        let text = "No app can connect to it or be reached from it, whatever its rules say. Leave out the address to block a port everywhere.";
        flow.words(ui, text, theme::SMALL, 0.0);
        flow.y += 6.0;
        let place = labelled(ui, flow, "Address or range");
        widgets::field(
            ui,
            place,
            "Address or range",
            &mut self.address,
            None,
            "203.0.113.7 or 203.0.113.0/24",
        );
        let place = labelled(ui, flow, "Port");
        let field = place.with_max_x(place.left() + 100.0);
        widgets::field(ui, field, "Port", &mut self.port, None, "Any");
        let tabs = place.with_min_x(field.right() + 10.0);
        let options = [
            (None, "Both"),
            (Some(Protocol::Tcp), "TCP"),
            (Some(Protocol::Udp), "UDP"),
        ];
        widgets::tabs(ui, tabs, &mut self.protocol, &options);
        let place = labelled(ui, flow, "Name");
        widgets::field(
            ui,
            place,
            "Name",
            &mut self.label,
            None,
            "Optional, to recognize it later",
        );

        if cx.data.catalog.blocks.len() >= MAX_BLOCKS {
            let text =
                format!("There are {MAX_BLOCKS} entries, which is the most. Remove one first.");
            return Err(Some(text));
        }
        if self.address.trim().is_empty() && self.port.trim().is_empty() {
            return Err(None);
        }
        let destination = destinations::parse(&self.address, &self.port, self.protocol)
            .map_err(|e| Some(e.to_owned()))?;
        flow.y += 6.0;
        if let Some(extent) = destinations::extent(&destination) {
            let text = format!("Blocks {}: {extent}.", destinations::address(&destination));
            editor::remark(ui, flow, &text, editor::CALM, theme::INK);
        }
        if let Some(what) = vital(&destination, cx) {
            let text = format!("This includes {what}. Blocking it can cut off the internet.");
            editor::remark(ui, flow, &text, editor::CAREFUL, theme::WARN);
        }
        let mut blocks = cx.data.catalog.blocks.iter();
        if blocks.any(|b| b.destination == destination) {
            let text = "This is already blocked. Saving only changes its name.";
            editor::remark(ui, flow, text, editor::CALM, theme::INK);
        }
        let label = self.label.trim().to_owned();
        Ok(Request::AddBlock { destination, label })
    }
}

/// Whether a destination takes in something the connection depends on.
fn vital(destination: &Destination, cx: &Cx<'_>) -> Option<&'static str> {
    let hits = |ips: &[std::net::IpAddr], port| {
        ips.iter()
            .any(|ip| destinations::covers(destination, *ip, port, Protocol::Udp))
    };
    let mut active = cx.data.catalog.active.iter();
    if active.any(|a| hits(&a.dns, 53)) {
        return Some("your DNS server");
    }
    let mut active = cx.data.catalog.active.iter();
    let port = destination.port.unwrap_or(0);
    (destination.ip.is_some() && active.any(|a| hits(&a.gateways, port))).then_some("your router")
}

/// An icon for a network in lists of rules.
pub fn network_badge(cx: &Cx<'_>, network: Option<NetworkId>) -> Icon {
    let known = network.and_then(|n| cx.data.network(n));
    known.map_or(Icon::Networks, |n| network_icon(n.kind))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar(now: &str) -> Calendar {
        Calendar {
            now: now.parse().unwrap(),
            first_weekday: jiff::civil::Weekday::Monday,
            since: 0,
        }
    }

    #[test]
    fn an_allowance_survives_being_edited() {
        let saved = Allowance {
            bytes: 3 << 29,
            counted: Counted::Download,
            period: Period::Week { starts: 3 },
            once_used: OnceUsed::Slow {
                down_limit: Some(300 * 1024),
                up_limit: None,
            },
            already_used: 700 << 20,
        };
        let form = AllowanceForm::new(Some(1), Some(saved), 0);
        assert_eq!(form.read(), Ok(saved));
    }

    #[test]
    fn allowances_are_checked() {
        let form = |change: fn(&mut AllowanceForm)| {
            let mut form = AllowanceForm::new(None, None, 0);
            change(&mut form);
            form.read()
        };
        assert!(form(|_| {}).is_ok());
        assert!(form(|f| f.amount = "0".into()).is_err());
        assert!(form(|f| f.amount = "lots".into()).is_err());
        assert_eq!(form(|f| f.used.clear()).unwrap().already_used, 0);
        assert!(form(|f| f.used = "-1".into()).is_err());
        let slow = form(|f| (f.once, f.down.on, f.up.on) = (Once::Slow, false, false));
        assert!(slow.unwrap_err().contains("at least one speed"));
        let month = form(|f| f.monthday = 31).unwrap();
        assert_eq!(month.period, Period::Month { day: 31 });
    }

    #[test]
    fn the_editor_says_when_it_starts_over() {
        let cal = calendar("2027-02-10T00:10[Asia/Colombo]");
        assert_eq!(
            this_period(Period::Month { day: 31 }, &cal),
            "This period began on Jan 31 and starts over in 18 days, on Feb 28."
        );
        assert!(this_period(Period::Day, &cal).contains("midnight"));
    }
}
