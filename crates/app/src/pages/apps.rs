//! Every app with its usage, and a panel to inspect and limit one of them.

use std::time::Duration;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{
    Access, AppGroupId, AppId, AppInfo, NetworkId, Request, Rule, Subject, Target, Traffic,
};

use super::dialogs::{network_choices, network_menu};
use super::editor::{self, Flow, Limits, Setting};
use super::{Column, Sort, Span, Table, analytics, copyable, groups, heading, remote_name, rules};
use crate::app::{Action, Cx, GAP};
use crate::charts::{self, Bars, Metric};
use crate::explain;
use crate::format;
use crate::icons::Icon;
use crate::policy::{Cause, Verdict};
use crate::prefs::Kind;
use crate::theme::{self, Face, Weight};
use crate::timeframe::Timeframe;
use crate::widgets::{self, Look};
use crate::{answer, gpu, time};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Name,
    Down,
    Up,
    Now,
    Share,
    Rule,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Show {
    All,
    Limited,
}

pub struct State {
    pub search: String,
    span: Span,
    show: Show,
    sort: Sort<Key>,
    selected: Option<AppId>,
    limits: Option<Limits>,
    /// The network the rule editor is about, and for which app that was set.
    network: (AppId, Option<NetworkId>),
}

impl Default for State {
    fn default() -> Self {
        Self {
            search: String::new(),
            span: Span::Today,
            show: Show::All,
            sort: Sort {
                key: Key::Share,
                descending: true,
            },
            selected: None,
            limits: None,
            network: (0, None),
        }
    }
}

impl State {
    pub fn open(&mut self, app: AppId) {
        self.selected = Some(app);
    }
}

struct Row {
    app: AppId,
    used: Traffic,
    now: (f64, f64),
    /// The app's own rule for any network, as it holds right now.
    rule: Rule,
    /// Networks it has a rule of its own for.
    places: usize,
    /// It has a rule that does not apply right now.
    waiting: bool,
    /// The tightest limit it shares with a group, and the group.
    shared: Option<(Rule, AppGroupId)>,
    /// Blocked by something broader than its own rule.
    stopped: Option<Cause>,
}

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let (from, to) = state.span.range(cx);
    let totals = cx.data.get(
        Request::Totals {
            from,
            to,
            network: None,
        },
        Duration::from_secs(3),
    );
    let raw = answer!(totals, Totals);
    let loading = raw.is_none();
    let used = cx.data.split(raw.map_or(&[][..], |r| r));
    let whole: u64 = used.iter().map(|(_, t)| t.total()).sum();
    let sub = format!(
        "{} by {}",
        format::bytes(whole),
        format::count(
            used.iter().filter(|(_, t)| !t.is_zero()).count(),
            "app",
            "apps"
        ),
    );
    let (content, controls) = heading(ui.painter(), area, "Apps", &sub, 542.0);

    let right = controls.right();
    let span = Rect::from_min_size(pos2(right - 142.0, controls.top()), vec2(142.0, 36.0));
    widgets::dropdown(ui, span, "Period", &mut state.span, &Span::ALL);
    let options = [(Show::All, "All"), (Show::Limited, "With rules")];
    let tabs = Rect::from_min_size(
        pos2(span.left() - 10.0 - 180.0, controls.top()),
        vec2(180.0, 36.0),
    );
    widgets::tabs(ui, tabs, &mut state.show, &options);
    let search = Rect::from_min_size(
        pos2(tabs.left() - 10.0 - 200.0, controls.top()),
        vec2(200.0, 36.0),
    );
    let search_field = widgets::field(
        ui,
        search,
        "Search apps",
        &mut state.search,
        Some(Icon::Search),
        "Search apps",
    );
    if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
        search_field.request_focus();
    }

    if state
        .selected
        .is_some_and(|id| cx.data.loaded && cx.data.app(id).is_none())
    {
        state.selected = None;
    }
    let mut list = content;
    if let Some(app) = state.selected {
        let width = (content.width() * 0.36).clamp(352.0, 430.0);
        list.max.x -= width + GAP;
        let panel = Rect::from_min_max(pos2(list.right() + GAP, content.top()), content.max);
        detail(ui, panel, app, state, cx);
    }

    let rates = cx.data.rates();
    let needle = state.search.trim().to_lowercase();
    let mut rows: Vec<Row> = Vec::new();
    for app in &cx.data.catalog.apps {
        let used = used
            .iter()
            .find(|(id, _)| *id == app.id)
            .map_or(Traffic::ZERO, |(_, t)| *t);
        let now = rates
            .iter()
            .find(|(id, ..)| *id == app.id)
            .map_or((0.0, 0.0), |r| (r.1, r.2));
        let target = Target::app(app.id);
        let own = cx.data.catalog.rules.iter();
        let own = own.filter(|(key, _)| key.target.subject == target.subject);
        let mut places: Vec<_> = own.clone().filter_map(|(k, _)| k.target.network).collect();
        places.sort_unstable();
        places.dedup();
        let rule = cx.data.current(target);
        let verdict = cx.data.verdict(app.id);
        let stopped = verdict.blocked.filter(|c| *c != Cause::Rule(target));
        let shared = shared_limit(&verdict);
        let groups = cx.data.groups_of(app.id);
        let grouped = cx.data.catalog.rules.iter().any(|(key, _)| {
            matches!(key.target.subject, Subject::Group(group) if groups.contains(&group))
        });
        let ruled = own.clone().next().is_some() || grouped;
        let relevant = !used.is_zero() || ruled || state.span == Span::Ever;
        let found = needle.is_empty()
            || app.name.to_lowercase().contains(&needle)
            || app.path.to_lowercase().contains(&needle)
            || app
                .service
                .as_ref()
                .is_some_and(|s| s.to_lowercase().contains(&needle));
        let wanted = state.show == Show::All || ruled;
        if (relevant || !needle.is_empty()) && found && wanted {
            rows.push(Row {
                app: app.id,
                used,
                now,
                rule,
                places: places.len(),
                waiting: own.count() > 0,
                shared,
                stopped,
            });
        }
    }
    sort(&mut rows, state.sort, cx);
    table(ui, list, &rows, whole, loading, state, cx);
}

/// The lowest limits that come from one of the app's groups.
fn shared_limit(verdict: &Verdict) -> Option<(Rule, AppGroupId)> {
    let limits = verdict.limits.iter().filter_map(|limit| match limit.cause {
        Cause::Rule(Target {
            subject: Subject::Group(group),
            ..
        }) => Some((limit, group)),
        _ => None,
    });
    // The download is what people notice.
    let order = |limit: Option<u64>| limit.unwrap_or(u64::MAX);
    let tightest = limits.min_by_key(|(limit, _)| (order(limit.down), order(limit.up)));
    tightest.map(|(limit, group)| {
        let rule = Rule {
            down_limit: limit.down,
            up_limit: limit.up,
            access: Access::Unset,
        };
        (rule, group)
    })
}

fn sort(rows: &mut [Row], sort: Sort<Key>, cx: &Cx<'_>) {
    let name = |row: &Row| cx.data.app_name(row.app).to_lowercase();
    rows.sort_by(|a, b| {
        let order = match sort.key {
            Key::Name => name(a).cmp(&name(b)),
            Key::Down => a.used.down.cmp(&b.used.down),
            Key::Up => a.used.up.cmp(&b.used.up),
            Key::Share => a.used.total().cmp(&b.used.total()),
            Key::Now => (a.now.0 + a.now.1).total_cmp(&(b.now.0 + b.now.1)),
            Key::Rule => {
                let rank = |r: &Row| {
                    let blocked = r.stopped.is_some() || r.rule.access == Access::Blocked;
                    let limited = r.rule.has_limit() || r.shared.is_some();
                    (blocked, limited, !r.rule.is_empty(), r.waiting)
                };
                rank(a).cmp(&rank(b))
            }
        };
        let order = if sort.descending {
            order.reverse()
        } else {
            order
        };
        order
            .then_with(|| name(a).cmp(&name(b)))
            .then(a.app.cmp(&b.app))
    });
}

fn table(
    ui: &mut Ui,
    rect: Rect,
    rows: &[Row],
    whole: u64,
    loading: bool,
    state: &mut State,
    cx: &mut Cx<'_>,
) {
    widgets::card(ui.painter(), rect);
    let column = |key, title, min, weight, right| Column {
        key,
        title,
        min,
        weight,
        right,
    };
    let mut columns = vec![
        column(Key::Name, "App", 150.0, 3.0, false),
        column(Key::Down, "Download", 74.0, 0.3, true),
        column(Key::Up, "Upload", 74.0, 0.3, true),
        column(Key::Now, "Right now", 90.0, 0.3, true),
    ];
    if rect.width() > 700.0 {
        columns.push(column(Key::Share, "Share", 96.0, 0.6, false));
    }
    columns.push(column(Key::Rule, "Rule", 94.0, 0.2, false));
    let table = Table::new(columns, rect.left() + 20.0, rect.right() - 20.0);
    let head = Rect::from_min_size(rect.min + vec2(0.0, 6.0), vec2(rect.width(), 36.0));
    table.header(ui, head, &mut state.sort, |k| k == Key::Name);
    let body = Rect::from_min_max(
        pos2(rect.left(), head.bottom() + 2.0),
        rect.max - vec2(0.0, 6.0),
    );
    if rows.is_empty() {
        let (title, text) = if loading {
            ("Loading…", "")
        } else if !state.search.trim().is_empty() {
            (
                "No app matches your search",
                "Try part of its name or file name.",
            )
        } else if state.show == Show::Limited {
            (
                "No rules yet",
                "Select an app to limit its speed or block it.",
            )
        } else {
            (
                "No usage in this period",
                "Apps appear here as soon as one uses the internet.",
            )
        };
        return widgets::nothing(ui.painter(), body, Icon::Apps, title, text);
    }
    const ROW: f32 = 52.0;
    widgets::inside(ui, body, "rows", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, ROW, rows.len(), |ui, range| {
                for row in &rows[range] {
                    let size = vec2(ui.available_width(), ROW);
                    let (area, _) = ui.allocate_exact_size(size, Sense::hover());
                    let response =
                        ui.interact(area, ui.scope_id().with(("app", row.app)), Sense::click());
                    let Some(app) = cx.data.app(row.app).cloned() else {
                        continue;
                    };
                    app_row(
                        ui,
                        area,
                        &table,
                        &app,
                        row,
                        whole,
                        &response,
                        state.selected == Some(row.app),
                        cx,
                    );
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        state.selected = (state.selected != Some(row.app)).then_some(row.app);
                    }
                }
            });
    });
}

#[expect(clippy::too_many_arguments)]
fn app_row(
    ui: &Ui,
    area: Rect,
    table: &Table<Key>,
    app: &AppInfo,
    row: &Row,
    whole: u64,
    response: &egui::Response,
    selected: bool,
    cx: &mut Cx<'_>,
) {
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Row, true, selected, &app.name));
    let painter = ui.painter();
    let lit = ui
        .ctx()
        .animate_bool(response.id, response.hovered() || selected);
    let tile = area.shrink2(vec2(8.0, 2.0));
    if lit > 0.0 {
        let color = if selected {
            Color32::from_rgb(0xdc, 0xea, 0xef)
        } else {
            theme::white(0.8)
        };
        gpu::panel(
            painter,
            tile,
            12.0,
            [color.gamma_multiply(lit); 2],
            Color32::TRANSPARENT,
        );
    }
    widgets::focus_ring(painter, tile, 12.0, response);
    let middle = area.center().y;
    if let Some(cell) = table.cell(Key::Name, area) {
        let icon = Rect::from_center_size(pos2(cell.left() + 14.0, middle), vec2(28.0, 28.0));
        cx.icons.paint(painter, icon, &app.path, &app.name);
        let x = icon.right() + 11.0;
        let room = cell.right() - x;
        theme::fit(
            painter,
            pos2(x, middle - 1.0),
            Align2::LEFT_BOTTOM,
            &app.name,
            theme::STRONG,
            room,
        );
        let sub = subtitle(app, cx.data.shares_name(app));
        theme::fit(
            painter,
            pos2(x, middle + 2.0),
            Align2::LEFT_TOP,
            &sub,
            theme::SMALL,
            room,
        );
    }
    let number = |key, text: &str, quiet: bool| {
        if let Some(cell) = table.cell(key, area) {
            let face = if quiet {
                theme::FIGURE.color(theme::FAINT)
            } else {
                theme::FIGURE
            };
            theme::text(
                painter,
                cell.right_center(),
                Align2::RIGHT_CENTER,
                text,
                face,
            );
        }
    };
    number(Key::Down, &format::bytes(row.used.down), row.used.down == 0);
    number(Key::Up, &format::bytes(row.used.up), row.used.up == 0);
    let now = row.now.0 + row.now.1;
    if now > 0.0 {
        number(Key::Now, &format::rate(now), false)
    } else {
        number(Key::Now, "–", true)
    }
    if let Some(cell) = table.cell(Key::Share, area) {
        let share = if whole > 0 {
            row.used.total() as f32 / whole as f32
        } else {
            0.0
        };
        let meter = Rect::from_center_size(
            pos2(cell.left() + (cell.width() - 40.0) / 2.0, middle),
            vec2(cell.width() - 44.0, 14.0),
        );
        widgets::meter(painter, meter, share);
        let text = format::percent(row.used.total(), whole);
        theme::text(
            painter,
            cell.right_center(),
            Align2::RIGHT_CENTER,
            &text,
            theme::FIGURE,
        );
    }
    if let Some(cell) = table.cell(Key::Rule, area) {
        let at = pos2(cell.left(), middle);
        if let Some(cause) = row.stopped {
            // Why comes second: that it is blocked matters most.
            let blocked = Rule {
                access: Access::Blocked,
                ..Rule::default()
            };
            rules::rule_badge(ui, at - vec2(0.0, 8.0), blocked, cell.width());
            let why = match cause {
                Cause::Rule(target) => match target.subject {
                    Subject::App(_) => "On its network",
                    Subject::Group(group) => cx.data.group_name(group),
                    Subject::Everything if target.network.is_some() => "Network",
                    Subject::Everything => "Whole PC",
                },
                Cause::Allowance(_) => "Data used up",
                Cause::VpnOnly => "VPN only",
            };
            let at = at + vec2(21.0, 9.0);
            let room = cell.width() - 21.0;
            theme::fit(painter, at, Align2::LEFT_CENTER, why, theme::SMALL, room);
        } else if !row.rule.is_empty() {
            rules::rule_badge(ui, at, row.rule, cell.width());
        } else if let Some((rule, group)) = row.shared {
            // Only one of two limits, as the group's name needs the other line.
            let one = Rule {
                up_limit: rule.up_limit.filter(|_| rule.down_limit.is_none()),
                ..rule
            };
            rules::rule_badge(ui, at - vec2(0.0, 8.0), one, cell.width());
            let at = at + vec2(21.0, 9.0);
            let name = cx.data.group_name(group);
            let room = cell.width() - 21.0;
            theme::fit(painter, at, Align2::LEFT_CENTER, name, theme::SMALL, room);
        } else if row.places > 0 || row.waiting {
            let words = if row.places > 0 {
                format::count(row.places, "network", "networks")
            } else {
                "Scheduled".into()
            };
            theme::fit(
                painter,
                at,
                Align2::LEFT_CENTER,
                &words,
                theme::SMALL,
                cell.width(),
            );
        }
    }
}

pub fn subtitle(app: &AppInfo, ambiguous: bool) -> String {
    if app.carrier {
        return "Carries other apps' traffic".into();
    }
    match &app.service {
        Some(service) => format!("Windows service ({service})"),
        None => match app.path.rsplit_once('\\') {
            Some((folder, file)) if ambiguous => format!("{file} in {folder}"),
            Some((_, file)) => file.to_owned(),
            None => app.path.clone(),
        },
    }
}

fn detail(ui: &mut Ui, panel: Rect, id: AppId, state: &mut State, cx: &mut Cx<'_>) {
    let Some(app) = cx.data.app(id).cloned() else {
        return;
    };
    widgets::card(ui.painter(), panel);
    let close = Rect::from_min_size(panel.right_top() + vec2(-46.0, 14.0), vec2(30.0, 30.0));
    if widgets::icon_button(ui, close, Icon::Close, "Close details", Look::Bare).clicked()
        || ui.input(|i| i.key_pressed(egui::Key::Escape))
    {
        state.selected = None;
    }
    let view = panel.shrink2(vec2(4.0, 6.0));
    // Before the scroll area so the close button is above it.
    let view = Rect::from_min_max(pos2(view.left(), view.top() + 62.0), view.max);
    let icon = Rect::from_min_size(panel.min + vec2(18.0, 16.0), vec2(40.0, 40.0));
    cx.icons.paint(ui.painter(), icon, &app.path, &app.name);
    let x = icon.right() + 12.0;
    let room = close.left() - 8.0 - x;
    let face = Face::new(17.0, Weight::Medium, theme::INK);
    let name = theme::fit(
        ui.painter(),
        pos2(x, icon.top()),
        Align2::LEFT_TOP,
        &app.name,
        face,
        room,
    );
    ui.interact(name, ui.scope_id().with("app-name"), Sense::hover())
        .on_hover_text(&app.name);
    let seen = format!(
        "First seen {}",
        time::friendly(app.first_seen, &cx.now).to_lowercase_first()
    );
    theme::fit(
        ui.painter(),
        pos2(x, icon.top() + 23.0),
        Align2::LEFT_TOP,
        &seen,
        theme::SMALL,
        room,
    );

    widgets::inside(ui, view, ("detail", id), |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let origin = ui.cursor().min;
            let mut flow = Flow {
                left: origin.x + 15.0,
                width: view.width() - 32.0,
                y: origin.y,
            };
            details(ui, &mut flow, &app, state, cx);
            flow.y += 14.0;
            ui.allocate_space(vec2(view.width() - 4.0, flow.y - origin.y));
        });
    });
}

trait LowerFirst {
    fn to_lowercase_first(&self) -> String;
}

impl LowerFirst for str {
    /// `Today, 10:00` in the middle of a sentence. Month names keep their case.
    fn to_lowercase_first(&self) -> String {
        for word in ["Today", "Yesterday", "Just"] {
            if let Some(rest) = self.strip_prefix(word) {
                return word.to_lowercase() + rest;
            }
        }
        self.to_owned()
    }
}

fn details(ui: &mut Ui, flow: &mut Flow, app: &AppInfo, state: &mut State, cx: &mut Cx<'_>) {
    if app.path.contains('\\') {
        let row = flow.take(22.0);
        copyable(
            ui,
            row.left_center(),
            &app.path,
            theme::SMALL,
            flow.width,
            cx,
            "path",
        );
    }
    if app.carrier {
        let text = format!(
            "{} moves traffic for other apps. That traffic is counted for the app it belongs to, so only the remainder is shown for {0}. A limit here slows every app that uses it.",
            app.name
        );
        let face = theme::SMALL.color(theme::INK);
        let text = theme::paragraph(ui.painter(), &text, face, flow.width - 24.0, 6);
        flow.y += 6.0;
        let note = flow.take(text.size().y + 18.0);
        ui.painter()
            .rect_filled(note, 12, Color32::from_rgb(0xdd, 0xea, 0xee));
        ui.painter()
            .galley(note.min + vec2(12.0, 9.0), text, theme::INK);
    }
    flow.y -= 8.0;
    flow.heading(ui, "Rule");
    rule_editor(ui, flow, app, state, cx);

    flow.heading(ui, "Groups");
    groups::of_app(ui, flow, app.id, cx);

    flow.heading(ui, "Last 14 days");
    let edges = time::day_edges(&cx.now, 14);
    let label = "See in Analytics";
    let width = widgets::button_width(ui, label, None);
    let place = pos2(flow.left + flow.width - width + 8.0, flow.y - 31.0);
    let button = Rect::from_min_size(place, vec2(width, 30.0));
    if widgets::button(ui, button, label, None, Look::Bare, true).clicked() {
        let days = Timeframe::of(edges[0], edges[14], &cx.calendar());
        cx.actions
            .push(Action::Analyze(days, analytics::only(Some(app.id), None)));
    }
    let zone = cx.now.time_zone().clone();
    let labels: Vec<_> = edges[..14]
        .iter()
        .enumerate()
        .map(|(i, at)| {
            let day = time::local(*at, &zone);
            if i == 13 {
                "Today".into()
            } else if (13 - i) % 3 == 0 {
                day.strftime("%-d").to_string()
            } else {
                String::new()
            }
        })
        .collect();
    let titles: Vec<_> = edges[..14]
        .iter()
        .map(|at| time::local(*at, &zone).strftime("%A, %b %-d").to_string())
        .collect();
    let request = Request::Series {
        edges,
        app: Some(app.id),
        network: None,
    };
    let series = cx.data.get(request, Duration::from_secs(5));
    let chart = flow.take(136.0);
    if let Some(rows) = answer!(series, Series) {
        let values: Vec<_> = rows
            .iter()
            .map(|s| {
                if app.carrier {
                    s.internet + s.vpn
                } else {
                    s.any_route()
                }
            })
            .collect();
        let bars = Bars {
            values: &values,
            labels: &labels,
            titles: &titles,
            metric: Metric::Total,
            marked: Some(13),
            selectable: false,
        };
        charts::bars(ui, chart, "app-days", &bars);
        if app.carrier {
            let row = flow.take(20.0);
            let text = "Includes what it moved for other apps.";
            theme::text(
                ui.painter(),
                row.left_center(),
                Align2::LEFT_CENTER,
                text,
                theme::SMALL,
            );
        }
    }

    flow.heading(ui, "VPN or proxy");
    carrier_editor(ui, flow, app, cx);
    if !app.carrier {
        unusual_editor(ui, flow, app, cx);
    }

    flow.heading(ui, "Addresses");
    addresses(ui, flow, app, state.span, cx);
}

/// Whether the app moves other apps' traffic, for when that is not recognised.
fn carrier_editor(ui: &mut Ui, flow: &mut Flow, app: &AppInfo, cx: &mut Cx<'_>) {
    let text = "Does it carry other apps' traffic? Then that traffic counts for those apps, not for this one.";
    flow.words(ui, text, theme::SMALL, 0.0);
    flow.y += 8.0;
    let mut choice = cx.data.carrier_choice(app.id);
    let options = [
        (None, "Automatic"),
        (Some(true), "Yes"),
        (Some(false), "No"),
    ];
    if widgets::tabs(ui, flow.take(34.0), &mut choice, &options) {
        cx.actions.push(Action::change(Request::SetCarrier {
            app: app.id,
            carrier: choice,
        }));
    }
    flow.y += 8.0;
    let what = match choice {
        None if app.carrier => "NetSnitch thinks so.",
        None => "NetSnitch does not think so.",
        Some(_) => {
            "Earlier traffic is counted anew too, except what apps sent through a local proxy."
        }
    };
    // It opens a way out, so this is said before anything is chosen.
    let passes = if app.can_pass_vpn_only() {
        "A VPN or proxy gets online even with \"Only through a VPN or proxy\" switched on."
    } else {
        "\"Only through a VPN or proxy\" blocks it either way, as Windows cannot let a single service through."
    };
    flow.words(ui, &format!("{what} {passes}"), theme::SMALL, 0.0);
}

/// Whether a notification about this app is welcome.
fn unusual_editor(ui: &mut Ui, flow: &mut Flow, app: &AppInfo, cx: &mut Cx<'_>) {
    flow.heading(ui, "Notifications");
    let sent = cx.prefs.tray && cx.prefs.wants(Kind::Unusual);
    let minds = cx.prefs.minds(app.id);
    let setting = Setting {
        label: "Tell me about unusual usage",
        about: if sent {
            "When it uses far more within an hour than it normally does."
        } else {
            "Switched off for all apps. The gear at the top right switches it on."
        },
        on: sent && minds,
        enabled: sent,
        alarming: false,
    };
    if editor::setting(ui, flow, &setting) {
        cx.actions.push(Action::Mind(app.id, !minds));
    }
}

/// Limits and access of one app, on any network or on one.
fn rule_editor(ui: &mut Ui, flow: &mut Flow, app: &AppInfo, state: &mut State, cx: &mut Cx<'_>) {
    if state.network.0 != app.id {
        state.network = (app.id, None);
    }
    let row = flow.take(40.0);
    let at = row.left_center();
    theme::text(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        "Applies on",
        theme::BODY,
    );
    let min = pos2(row.left() + 92.0, row.top() + 4.0);
    let menu = Rect::from_min_max(min, pos2(row.right(), row.top() + 36.0));
    let choices = network_choices(cx, "Any network");
    network_menu(ui, menu, "Applies on", &mut state.network.1, &choices);
    flow.y += 4.0;

    let network = state.network.1;
    let target = Target {
        network,
        ..Target::app(app.id)
    };
    let saved = cx.data.rule(target);
    let verdict = match network {
        Some(network) => cx.data.verdict_on(app.id, network),
        None => cx.data.verdict(app.id),
    };
    if let Some((tone, text)) = explain::verdict(cx.data, &cx.calendar(), &verdict, target) {
        let (fill, ink) = editor::colors(tone);
        editor::remark(ui, flow, &text, fill, ink);
    }
    editor::takeover(ui, flow, target, cx);
    if network.is_some_and(|n| cx.data.active(n).is_none()) {
        let text = "This network is not connected. Its rule takes effect when it is.";
        editor::remark(ui, flow, text, editor::CALM, theme::INK);
    }

    Limits::edit(&mut state.limits, ui, flow, target, cx);
    flow.y += 6.0;
    let blocked = saved.access == Access::Blocked;
    let allowed = saved.access == Access::Allowed;
    let ready = !cx.data.is_changing(target);
    let mut change = None;
    let about = if app.can_block {
        ""
    } else if app.service.is_some() {
        "Windows services share one program file, so blocking this one would also block others."
    } else {
        "This is part of Windows itself and has no program file to block."
    };
    let setting = Setting {
        label: "Block network access",
        about,
        on: blocked,
        enabled: (app.can_block || blocked) && ready,
        alarming: true,
    };
    if editor::setting(ui, flow, &setting) {
        change = Some(if blocked {
            Access::Unset
        } else {
            Access::Blocked
        });
    }
    // An exception only helps against something broader, and not against a
    // block that is really about the proxy it goes through.
    let less = |cause: Cause| cause.precision() < target.precision();
    let broader = verdict.blocked.is_some_and(less) && verdict.through.is_none();
    if allowed || (broader && app.can_block) {
        let setting = Setting {
            label: "Allow anyway",
            about: "Gets through even while a group, its network or the whole PC is blocked.",
            on: allowed,
            enabled: ready,
            alarming: false,
        };
        if editor::setting(ui, flow, &setting) {
            change = Some(if allowed {
                Access::Unset
            } else {
                Access::Allowed
            });
        }
    }
    if let Some(access) = change {
        let rule = Rule { access, ..saved };
        cx.actions.push(editor::change_rule(target, rule));
    }
    editor::scheduled(ui, flow, target, cx);
    flow.y += 4.0;

    let others = cx.data.catalog.rules.iter().filter_map(|(key, _)| {
        let same = key.target.subject == target.subject && key.target.network != network;
        key.target.network.filter(|_| same)
    });
    let mut others: Vec<_> = others.map(|n| cx.data.network_name(n).to_owned()).collect();
    others.sort();
    others.dedup();
    if !others.is_empty() {
        let text = format!("It also has a rule for {}.", others.join(" and "));
        flow.words(ui, &text, theme::SMALL, 0.0);
    }
}

fn addresses(ui: &mut Ui, flow: &mut Flow, app: &AppInfo, span: Span, cx: &mut Cx<'_>) {
    const LIMIT: u32 = 100;
    let (from, to) = span.range(cx);
    let request = Request::Remotes {
        from,
        to,
        app: Some(app.id),
        limit: LIMIT,
    };
    let remotes = cx.data.get(request, Duration::from_secs(5));
    let Some(rows) = answer!(remotes, Remotes) else {
        return;
    };
    let period = Span::ALL
        .iter()
        .find(|(s, _)| *s == span)
        .map_or("", |(_, l)| l);
    let line = if rows.is_empty() {
        format!("None recorded ({}).", period.to_lowercase())
    } else if rows.len() as u32 == LIMIT {
        format!("{period}, the {LIMIT} with the most traffic")
    } else {
        period.to_owned()
    };
    flow.y -= 5.0;
    let row = flow.take(20.0);
    theme::text(
        ui.painter(),
        row.left_top(),
        Align2::LEFT_TOP,
        &line,
        theme::SMALL,
    );
    for (i, remote) in rows.iter().enumerate() {
        let row = flow.take(44.0);
        if !ui.is_rect_visible(row) {
            continue;
        }
        let bytes = format::bytes(remote.traffic.total());
        let button = pos2(row.right() - 13.0, row.center().y);
        rules::block_button(ui, button, remote.ip, remote.host.as_deref(), cx);
        let at = pos2(button.x - 22.0, row.center().y);
        let used = theme::text(
            ui.painter(),
            at,
            Align2::RIGHT_CENTER,
            &bytes,
            theme::FIGURE,
        );
        let room = used.left() - 12.0 - row.left();
        let ip = remote.ip.to_string();
        let detail = format!(
            "{}, {}",
            super::route(remote.scope),
            time::friendly(remote.last_seen, &cx.now)
        );
        let top = pos2(row.left(), row.center().y - 9.0);
        let below = pos2(row.left(), row.center().y + 10.0);
        let name = remote_name(cx, remote.scope, remote.ip, None, remote.host.as_ref());
        if let Some(host) = &name {
            copyable(ui, top, host, theme::BODY, room, cx, ("host", i));
            copyable(ui, below, &ip, theme::SMALL, room, cx, ("ip", i));
        } else {
            copyable(ui, top, &ip, theme::BODY, room, cx, ("ip", i));
            theme::fit(
                ui.painter(),
                below,
                Align2::LEFT_CENTER,
                &detail,
                theme::SMALL,
                room,
            );
        }
        let line = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 60, 75, 16));
        ui.painter().hline(row.x_range(), row.bottom(), line);
    }
}
