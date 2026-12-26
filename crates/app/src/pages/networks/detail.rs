//! One network or proxy: what it carried, for whom and where to, and the
//! rules and allowance it has.

use std::net::IpAddr;
use std::sync::Arc;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{
    Access, AppId, Dimension, Filter, Group, Key, NetworkId, Reach, Request, Rule, Subject, Target,
};

use super::{Pick, State, badge, kind};
use crate::app::{Action, Cx, GAP};
use crate::charts::Metric;
use crate::format;
use crate::icons::Icon;
use crate::pages::analytics::chart::{self, Layer, Picked, Stack};
use crate::pages::analytics::names::{self, CHARTED};
use crate::pages::analytics::questions::{Shown, View, pace};
use crate::pages::editor::{self, Flow, Limits, Setting};
use crate::pages::{Span, allowances, analytics, copyable, rules};
use crate::theme::{self, Face, Weight};
use crate::time;
use crate::timeframe::{Step, Timeframe};
use crate::widgets::{self, Look};

/// Rows of a list before "Show all".
const FEW: usize = 6;

/// `whole` is all the network carried, VPN tunnels included, if there were any.
pub fn show(
    ui: &mut Ui,
    place: Rect,
    pick: Pick,
    whole: Option<u64>,
    state: &mut State,
    cx: &mut Cx<'_>,
) {
    // Room around the cards for their shadows.
    let view = Rect::from_min_max(place.min - vec2(8.0, 0.0), place.max + vec2(14.0, 0.0));
    widgets::inside(ui, view, ("detail", pick), |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let origin = ui.cursor().min + vec2(8.0, 2.0);
            let width = place.width();
            let usage = usage(ui, pick, state, cx);
            let head = editor::card(ui, origin, width, 340.0, "usage", |ui, flow| {
                header(ui, flow, pick, state.span, cx);
                history(ui, flow, pick, whole, state, usage.as_ref(), cx);
            });
            let left = ((width - GAP) * 0.56).floor();
            let right = width - GAP - left;
            let top = pos2(origin.x, head.bottom() + GAP);
            let apps = editor::card(ui, top, left, 120.0, "apps", |ui, flow| {
                apps(ui, flow, pick, state, usage.as_ref(), cx);
            });
            let at = pos2(origin.x, apps.bottom() + GAP);
            let addresses = editor::card(ui, at, left, 120.0, "addresses", |ui, flow| {
                addresses(ui, flow, pick, state, cx);
            });

            let x = origin.x + left + GAP;
            let mut y = top.y;
            if let Pick::Network(id) = pick {
                let at = pos2(x, y);
                let card = editor::card(ui, at, right, 90.0, "allowance", |ui, flow| {
                    allowance(ui, flow, id, cx);
                });
                y = card.bottom() + GAP;
            }
            let card = editor::card(ui, pos2(x, y), right, 120.0, "rule", |ui, flow| {
                rule(ui, flow, pick, state, cx);
            });
            y = card.bottom() + GAP;
            let details = editor::card(ui, pos2(x, y), right, 120.0, "details", |ui, flow| {
                details(ui, flow, pick, cx);
            });
            let end = addresses.bottom().max(details.bottom()) + GAP;
            ui.allocate_space(vec2(view.width() - 4.0, end - origin.y));
        });
    });
}

/// What to ask about: everything on a network, or everything through a proxy.
fn filter(pick: Pick) -> Filter {
    match pick {
        Pick::Network(id) => analytics::only(None, Some(id)),
        Pick::Proxy(_) => Filter {
            reach: Reach::Proxied,
            ..Filter::default()
        },
    }
}

fn name(pick: Pick, cx: &Cx<'_>) -> String {
    match pick {
        Pick::Network(id) => cx.data.network_name(id).to_owned(),
        Pick::Proxy(app) => cx.data.app_name(app).to_owned(),
    }
}

/// An answer about something else is worse than none while switching.
fn about(view: Option<View>, wanted: &Filter) -> Option<View> {
    view.filter(|v| match &v.shown.request {
        Request::Analyze { filter, .. } => filter == wanted,
        _ => false,
    })
}

/// Usage over time and by app, in one question.
fn usage(ui: &Ui, pick: Pick, state: &mut State, cx: &mut Cx<'_>) -> Option<View> {
    let cal = cx.calendar();
    let (from, to) = analytics::timeframe(state.span).range(&cal);
    let edges = Step::natural(from, to, &cal).edges(from, to, &cal);
    let wanted = filter(pick);
    let request = Request::Analyze {
        edges,
        filter: wanted.clone(),
        by: Dimension::App,
        limit: 200,
        series: CHARTED as u32,
    };
    let view = state.usage.ask(ui, cx, request, pace(from, to, &cal));
    about(view, &wanted)
}

fn header(ui: &mut Ui, flow: &mut Flow, pick: Pick, span: Span, cx: &mut Cx<'_>) {
    let row = flow.take(48.0);
    let tile = Rect::from_min_size(row.min, vec2(48.0, 48.0));
    let (about, good, now) = match pick {
        Pick::Network(id) => {
            let active = cx.data.active(id);
            let state = match active {
                Some(a) if a.default_route => "Main connection",
                Some(_) => "Connected",
                None => "Not connected",
            };
            let kind = cx.data.network(id).map_or("Network", |n| kind(n.kind));
            let tick = cx.data.ticks.back();
            let now = tick.and_then(|t| {
                let own = t.networks.iter().find(|(n, _)| *n == id);
                own.map(|(_, bytes)| format::scaled(*bytes, t.interval_ms))
            });
            ((kind, state), active.is_some(), now)
        }
        Pick::Proxy(app) => {
            let tick = cx.data.ticks.back();
            let now = tick.and_then(|t| {
                let own = t.apps.iter().find(|(a, _)| *a == app);
                own.map(|(_, s)| format::scaled(s.internet + s.vpn, t.interval_ms))
            });
            (("Local proxy", "Running"), true, now)
        }
    };
    badge(ui, tile, pick, good, cx);
    let label = "Open in Analytics";
    let width = widgets::button_width(ui, label, None);
    let button = Rect::from_min_size(
        pos2(row.right() - width, row.center().y - 17.0),
        vec2(width, 34.0),
    );
    let place = button.left() - 18.0;
    let (down, up) = now.unwrap_or_default();
    let figures = |y: f32, arrow: &str, value: f64, anchor| {
        let ink = if value > 0.0 { theme::INK } else { theme::SOFT };
        let text = format!("{arrow} {}", format::rate(value));
        let face = theme::FIGURE.color(ink);
        theme::text(ui.painter(), pos2(place, y), anchor, &text, face)
    };
    let a = figures(row.center().y - 1.0, "↓", down, Align2::RIGHT_BOTTOM);
    let b = figures(row.center().y + 1.0, "↑", up, Align2::RIGHT_TOP);

    let x = tile.right() + 14.0;
    let room = a.left().min(b.left()) - 14.0 - x;
    let face = Face::new(20.0, Weight::Medium, theme::INK);
    let name = name(pick, cx);
    theme::fit(
        ui.painter(),
        pos2(x, row.top()),
        Align2::LEFT_TOP,
        &name,
        face,
        room,
    );
    let at = pos2(x, row.bottom());
    let sub = theme::text(ui.painter(), at, Align2::LEFT_BOTTOM, about.0, theme::SMALL);
    let color = if good { theme::GOOD } else { theme::SOFT };
    let at = pos2(sub.right() + 8.0, sub.center().y);
    widgets::badge(ui.painter(), at, Align2::LEFT_CENTER, about.1, color);
    if widgets::button(ui, button, label, None, Look::White, true).clicked() {
        let timeframe = analytics::timeframe(span);
        cx.actions.push(Action::Analyze(timeframe, filter(pick)));
    }
    flow.y += 12.0;
    if let Some(text) = carried(pick, cx) {
        editor::remark(ui, flow, &text, editor::CALM, theme::INK);
    }
}

/// How a VPN's or proxy's traffic relates to the main connection's.
fn carried(pick: Pick, cx: &Cx<'_>) -> Option<String> {
    let main = cx.data.main_network().map(|n| cx.data.network_name(n));
    let main = main.unwrap_or("your main connection");
    let name = name(pick, cx);
    match pick {
        Pick::Network(id) if cx.data.is_vpn(id) => Some(format!(
            "What apps send through {name} travels inside {main}, whose figure already includes it."
        )),
        Pick::Network(_) => None,
        Pick::Proxy(_) => Some(format!(
            "{name} passes on what other apps send. It leaves through {main}, whose figure already includes it."
        )),
    }
}

/// The chart, with a legend above it. Picking a time opens Analytics there.
fn history(
    ui: &mut Ui,
    flow: &mut Flow,
    pick: Pick,
    whole: Option<u64>,
    state: &mut State,
    usage: Option<&View>,
    cx: &mut Cx<'_>,
) {
    let span = Span::ALL.iter().find(|(s, _)| *s == state.span);
    let span = span.map_or("", |(_, l)| l);
    let row = flow.take(24.0);
    let title = match pick {
        Pick::Network(_) => "Internet use by app",
        Pick::Proxy(_) => "Internet use through it, by app",
    };
    let at = row.left_center();
    let title = theme::text(ui.painter(), at, Align2::LEFT_CENTER, title, theme::TITLE);
    let total = usage.map(|v| v.shown.total());
    let total = total.map(|t| {
        let (down, up) = (format::bytes(t.down), format::bytes(t.up));
        let own = format!("{span}: {}  (↓ {down}  ↑ {up})", format::bytes(t.total()));
        match tunnelled(pick, whole, t.total(), cx) {
            Some(rest) => format!("{own}, plus {} carried for a VPN", format::bytes(rest)),
            None => own,
        }
    });
    let at = pos2(title.right() + 12.0, row.center().y);
    let room = row.right() - at.x;
    let total = total.unwrap_or_default();
    theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        &total,
        theme::SMALL,
        room,
    );
    let legend = flow.take(24.0);
    let plot = flow.take(204.0);
    let Some(view) = usage else {
        return widgets::nothing(ui.painter(), plot, Icon::Analytics, "Loading…", "");
    };
    let shown = &view.shown;
    if shown.total().is_zero() {
        let text = "No internet traffic went this way in the chosen period.";
        return widgets::nothing(ui.painter(), plot, Icon::Analytics, "Nothing used", text);
    }
    let analysis = shown.analysis();
    let groups: Vec<_> = charted(shown);
    let keys: Vec<_> = groups.iter().map(|g| g.key.clone()).collect();
    let colors = state.colors.assign(&keys);
    let layers: Vec<_> = groups
        .iter()
        .zip(&colors)
        .map(|(group, color)| Layer {
            name: names::describe(cx, &group.key, None).title,
            color: *color,
            series: &group.series,
        })
        .collect();
    let mut x = legend.left();
    let rest = analysis.group_count as usize > layers.len();
    let share = (legend.width() / (layers.len() + 1) as f32 - 30.0).clamp(40.0, 170.0);
    let entries = layers.iter().map(|l| (l.name.as_str(), l.color));
    for (name, color) in entries.chain(rest.then_some(("Other", names::OTHER))) {
        let text = theme::line(ui.painter(), name, theme::SMALL.color(theme::INK), share);
        let y = legend.center().y;
        ui.painter().circle_filled(pos2(x + 4.5, y), 4.5, color);
        let at = pos2(x + 15.0, y - text.size().y / 2.0);
        let width = text.size().x;
        ui.painter().galley(at, text, theme::INK);
        x += width + 31.0;
    }
    let cal = cx.calendar();
    let (from, to) = analytics::timeframe(state.span).range(&cal);
    let stack = Stack {
        edges: shown.edges(),
        step: Step::natural(from, to, &cal),
        total: &analysis.total,
        layers,
        metric: Metric::Total,
        chosen: None,
        complete_from: analysis.complete_from,
    };
    if let Some(Picked::Bar(from, to) | Picked::Span(from, to)) =
        chart::stack(ui, plot, &stack, &cal)
    {
        let timeframe = Timeframe::of(from, to, &cal);
        cx.actions.push(Action::Analyze(timeframe, filter(pick)));
    }
}

/// What a network carried for a VPN. That belongs to the VPN's own chart, but
/// is part of this network's figure in the list, so the gap is explained.
fn tunnelled(pick: Pick, whole: Option<u64>, own: u64, cx: &Cx<'_>) -> Option<u64> {
    let Pick::Network(id) = pick else { return None };
    let rest = whole?.saturating_sub(own);
    // Less than this is the two answers being seconds apart.
    (!cx.data.is_vpn(id) && rest > own / 100 && rest >= 1 << 20).then_some(rest)
}

fn charted(shown: &Arc<Shown>) -> Vec<&Group> {
    let groups = shown.analysis().groups.iter();
    groups
        .filter(|g| !g.series.is_empty() && !g.total.is_zero())
        .take(CHARTED)
        .collect()
}

/// A list's title, and the switch between a few rows and all of them.
fn list_title(ui: &mut Ui, flow: &mut Flow, title: &str, count: usize, all: &mut bool) {
    let row = flow.take(30.0);
    let at = row.left_center();
    theme::text(ui.painter(), at, Align2::LEFT_CENTER, title, theme::TITLE);
    if count > FEW {
        let label = if *all {
            "Show fewer".into()
        } else {
            format!("Show all {count}")
        };
        let width = widgets::button_width(ui, &label, None);
        let min = row.right_top() - vec2(width - 12.0, 0.0);
        let button = Rect::from_min_size(min, vec2(width, 30.0));
        if widgets::button(ui, button, &label, None, Look::Bare, true).clicked() {
            *all = !*all;
        }
    }
    flow.y += 4.0;
}

fn apps(
    ui: &mut Ui,
    flow: &mut Flow,
    pick: Pick,
    state: &mut State,
    usage: Option<&View>,
    cx: &mut Cx<'_>,
) {
    let groups: Vec<_> = usage
        .iter()
        .flat_map(|v| &v.shown.analysis().groups)
        .filter(|g| !g.total.is_zero())
        .collect();
    list_title(ui, flow, "Apps", groups.len(), &mut state.all_apps);
    if groups.is_empty() {
        let text = if usage.is_some() {
            "No app used it in this period."
        } else {
            "Loading…"
        };
        return flow.words(ui, text, theme::SMALL, 0.0);
    }
    let whole = usage.map_or(1, |v| v.shown.total().total().max(1));
    let shown = if state.all_apps { groups.len() } else { FEW };
    for group in groups.into_iter().take(shown) {
        let Key::App(app) = group.key else { continue };
        let row = flow.take(46.0);
        if !ui.is_rect_visible(row) {
            continue;
        }
        app_row(ui, row, pick, app, group, whole, cx);
    }
}

fn app_row(
    ui: &mut Ui,
    row: Rect,
    pick: Pick,
    app: AppId,
    group: &Group,
    whole: u64,
    cx: &mut Cx<'_>,
) {
    let network = match pick {
        Pick::Network(id) => Some(id),
        Pick::Proxy(_) => None,
    };
    let target = Target {
        subject: Subject::App(app),
        network,
    };
    let middle = row.center().y;
    let name = cx.data.app_name(app).to_owned();
    let path = cx
        .data
        .app(app)
        .map_or_else(String::new, |a| a.path.clone());
    let open = Rect::from_min_max(row.min, pos2(row.right() - 130.0, row.bottom()));
    let response = ui.interact(open, ui.scope_id().with(("open", app)), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open {name}"))
    });
    let icon = Rect::from_center_size(pos2(row.left() + 13.0, middle), vec2(26.0, 26.0));
    cx.icons.paint(ui.painter(), icon, &path, &name);

    let button = Rect::from_center_size(pos2(row.right() - 14.0, middle), vec2(30.0, 30.0));
    let place = match pick {
        Pick::Network(id) => format!(" on {}", cx.data.network_name(id)),
        Pick::Proxy(_) => String::new(),
    };
    let label = format!("Limit or block {name}{place}");
    if widgets::icon_button(ui, button, Icon::Gauge, &label, Look::Bare).clicked() {
        cx.actions.push(Action::AddRule(target));
    }
    let at = pos2(button.left() - 10.0, middle);
    let used = format::bytes(group.total.total());
    let used = theme::text(ui.painter(), at, Align2::RIGHT_CENTER, &used, theme::FIGURE);

    let x = icon.right() + 11.0;
    let room = used.left().min(button.left() - 78.0) - 12.0 - x;
    let face = if response.hovered() {
        theme::BODY.color(theme::DOWN)
    } else {
        theme::BODY
    };
    let at = pos2(x, middle - 1.0);
    theme::fit(ui.painter(), at, Align2::LEFT_BOTTOM, &name, face, room);
    let rule = cx.data.current(target);
    if rule.is_empty() {
        let share = group.total.total() as f32 / whole as f32;
        let track = Rect::from_min_size(pos2(x, middle + 8.0), vec2(room.min(180.0), 4.0));
        ui.painter()
            .rect_filled(track, 2, Color32::from_rgb(0xdc, 0xe3, 0xe6));
        let filled = vec2((track.width() * share).max(3.0), 4.0);
        ui.painter()
            .rect_filled(Rect::from_min_size(track.min, filled), 2, theme::TEAL);
    } else {
        let blocked = rule.access == Access::Blocked;
        let color = if blocked { theme::BAD } else { theme::TEAL };
        let words = crate::explain::rule_lines(rule).join("  ");
        let words = if network.is_some() {
            format!("{words} here")
        } else {
            words
        };
        let at = pos2(x, middle + 2.0);
        let face = theme::SMALL.color(color);
        theme::fit(ui.painter(), at, Align2::LEFT_TOP, &words, face, room);
    }
    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
        cx.actions.push(Action::OpenApp(app));
    }
}

fn addresses(ui: &mut Ui, flow: &mut Flow, pick: Pick, state: &mut State, cx: &mut Cx<'_>) {
    let cal = cx.calendar();
    let (from, to) = analytics::timeframe(state.span).range(&cal);
    // Beyond a proxy nothing can be seen, so show where the proxy itself goes.
    let wanted = match pick {
        Pick::Network(_) => filter(pick),
        Pick::Proxy(app) => analytics::only(Some(app), None),
    };
    let request = Request::Analyze {
        edges: vec![from, to],
        filter: wanted.clone(),
        by: Dimension::Address,
        limit: 100,
        series: 0,
    };
    let view = state.addresses.ask(ui, cx, request, pace(from, to, &cal));
    let view = about(view, &wanted);
    let groups = view.iter().flat_map(|v| &v.shown.analysis().groups);
    let groups: Vec<_> = groups
        .filter_map(|g| match g.key {
            Key::Address(ip) => Some((ip, g)),
            _ => None,
        })
        .collect();
    list_title(
        ui,
        flow,
        "Top addresses",
        groups.len(),
        &mut state.all_addresses,
    );
    if groups.is_empty() {
        let text = if view.is_some() {
            "None in this period."
        } else {
            "Loading…"
        };
        return flow.words(ui, text, theme::SMALL, 0.0);
    }
    let shown = if state.all_addresses {
        groups.len()
    } else {
        FEW
    };
    for (ip, group) in groups.into_iter().take(shown) {
        let row = flow.take(44.0);
        if ui.is_rect_visible(row) {
            address_row(ui, row, ip, group, cx);
        }
    }
}

fn address_row(ui: &mut Ui, row: Rect, ip: IpAddr, group: &Group, cx: &mut Cx<'_>) {
    let middle = row.center().y;
    let host = names::describe(cx, &group.key, group.host.as_ref());
    let button = pos2(row.right() - 14.0, middle);
    rules::block_button(ui, button, ip, group.host.as_deref(), cx);
    let at = pos2(button.x - 24.0, middle);
    let used = format::bytes(group.total.total());
    let used = theme::text(ui.painter(), at, Align2::RIGHT_CENTER, &used, theme::FIGURE);
    let room = used.left() - 12.0 - row.left();
    let text = ip.to_string();
    if host.sub.is_empty() {
        let at = pos2(row.left(), middle);
        copyable(ui, at, &text, theme::BODY, room, cx, ("ip", ip));
    } else {
        let at = pos2(row.left(), middle - 9.0);
        copyable(ui, at, &host.title, theme::BODY, room, cx, ("host", ip));
        let at = pos2(row.left(), middle + 10.0);
        copyable(ui, at, &text, theme::SMALL, room, cx, ("ip", ip));
    }
}

fn allowance(ui: &mut Ui, flow: &mut Flow, id: NetworkId, cx: &mut Cx<'_>) {
    let row = flow.take(28.0);
    let at = row.left_center();
    theme::text(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        "Data allowance",
        theme::TITLE,
    );
    if let Some(state) = cx.data.allowance(Some(id)).copied() {
        return allowances::meter(ui, flow, &state, false, cx);
    }
    let text = "Set how much data this network may use per day, week or month.";
    flow.words(ui, text, theme::SMALL, 0.0);
    flow.y += 8.0;
    let label = "Set an allowance";
    let row = flow.take(32.0);
    let size = vec2(widgets::button_width(ui, label, Some(Icon::Plus)), 32.0);
    let button = Rect::from_min_size(row.min, size);
    if widgets::button(ui, button, label, Some(Icon::Plus), Look::White, true).clicked() {
        cx.actions.push(Action::EditAllowance(Some(id)));
    }
}

fn rule(ui: &mut Ui, flow: &mut Flow, pick: Pick, state: &mut State, cx: &mut Cx<'_>) {
    let name = name(pick, cx);
    let (target, title, about) = match pick {
        Pick::Network(id) => (
            Target {
                subject: Subject::Everything,
                network: Some(id),
            },
            "Rule for this network",
            "No app reaches the internet over it. The local network keeps working.",
        ),
        Pick::Proxy(app) => (
            Target::app(app),
            "Rule for this proxy",
            "Every app that goes online through it loses its connection.",
        ),
    };
    let row = flow.take(28.0);
    theme::text(
        ui.painter(),
        row.left_center(),
        Align2::LEFT_CENTER,
        title,
        theme::TITLE,
    );
    flow.y += 4.0;
    let away = matches!(pick, Pick::Network(id) if cx.data.active(id).is_none());
    if away {
        let text = format!("{name} is not connected. These settings take effect when it is.");
        editor::remark(ui, flow, &text, editor::CALM, theme::INK);
    }
    editor::takeover(ui, flow, target, cx);
    let saved = cx.data.rule(target);
    let blocked = saved.access == Access::Blocked;
    let app = match pick {
        Pick::Network(_) => None,
        Pick::Proxy(app) => cx.data.app(app),
    };
    let can = app.is_none_or(|a| a.can_block);
    let label = match pick {
        Pick::Network(_) => "Block internet on this network".to_owned(),
        Pick::Proxy(_) => format!("Block {name}"),
    };
    let enabled = (can || blocked) && !cx.data.is_changing(target);
    let mut change = None;
    let setting = Setting {
        label: &label,
        about,
        on: blocked,
        enabled,
        alarming: true,
    };
    if editor::setting(ui, flow, &setting) {
        change = Some(if blocked {
            Access::Unset
        } else {
            Access::Blocked
        });
    }
    let allowed = saved.access == Access::Allowed;
    if allowed || cx.data.blocks_everything() {
        let setting = Setting {
            label: "Allow anyway",
            about: "Keeps working while the whole PC is blocked.",
            on: allowed,
            enabled,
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
    Limits::edit(&mut state.limits, ui, flow, target, cx);
    let text = match pick {
        Pick::Network(_) => "Shared by everything that uses this network.",
        Pick::Proxy(_) => "Shared by every app that goes online through it.",
    };
    flow.words(ui, text, theme::SMALL, 50.0);
    flow.y += 8.0;
    editor::scheduled(ui, flow, target, cx);
}

enum Value {
    Plain(String),
    /// Each of these copies itself when clicked.
    Copy(Vec<String>),
}

fn details(ui: &mut Ui, flow: &mut Flow, pick: Pick, cx: &mut Cx<'_>) {
    let row = flow.take(28.0);
    let at = row.left_center();
    theme::text(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        "Details",
        theme::TITLE,
    );
    flow.y += 2.0;
    for (label, value) in fields(pick, cx) {
        let values = match value {
            Value::Plain(text) => vec![(text, false)],
            Value::Copy(texts) if texts.is_empty() => vec![("–".into(), false)],
            Value::Copy(texts) => texts.into_iter().map(|t| (t, true)).collect(),
        };
        for (i, (text, copies)) in values.into_iter().enumerate() {
            let row = flow.take(24.0);
            let y = row.center().y;
            if i == 0 {
                let at = pos2(row.left(), y);
                theme::text(ui.painter(), at, Align2::LEFT_CENTER, label, theme::SMALL);
            }
            let at = pos2(row.left() + 92.0, y);
            let room = row.right() - at.x;
            let face = Face::new(13.0, Weight::Regular, theme::INK);
            if copies {
                copyable(ui, at, &text, face, room, cx, (label, &text));
            } else {
                let place = theme::fit(ui.painter(), at, Align2::LEFT_CENTER, &text, face, room);
                let id = ui.scope_id().with(("detail", label));
                ui.interact(place, id, Sense::hover()).on_hover_text(&text);
            }
        }
    }
}

fn fields(pick: Pick, cx: &Cx<'_>) -> Vec<(&'static str, Value)> {
    let copies = |ips: &[IpAddr]| Value::Copy(ips.iter().map(ToString::to_string).collect());
    let id = match pick {
        Pick::Network(id) => id,
        Pick::Proxy(app) => {
            let proxy = cx.data.catalog.proxies.iter().find(|p| p.app == app);
            let endpoints = proxy.iter().flat_map(|p| &p.endpoints);
            let system = proxy.is_some_and(|p| p.system_proxy);
            let path = cx.data.app(app).map(|a| a.path.clone());
            return vec![
                (
                    "Listens on",
                    Value::Copy(endpoints.map(ToString::to_string).collect()),
                ),
                (
                    "Windows",
                    Value::Plain(if system {
                        "Uses it as the system proxy".into()
                    } else {
                        "Not the system proxy".into()
                    }),
                ),
                ("Program", Value::Copy(path.into_iter().collect())),
            ];
        }
    };
    let Some(info) = cx.data.network(id) else {
        return Vec::new();
    };
    let mut out = vec![("Adapter", Value::Plain(info.adapter.clone()))];
    if let Some(active) = cx.data.active(id) {
        if !active.description.is_empty() {
            out.push(("Hardware", Value::Plain(active.description.clone())));
        }
        out.push(("IP address", copies(&active.addresses)));
        if !active.gateways.is_empty() {
            out.push(("Gateway", copies(&active.gateways)));
        }
        if !active.dns.is_empty() {
            out.push(("DNS server", copies(&active.dns)));
        }
        if active.link_bps > 0 {
            out.push((
                "Link speed",
                Value::Plain(format::link_speed(active.link_bps)),
            ));
        }
    }
    let first = time::friendly(info.first_seen, &cx.now);
    out.push(("First used", Value::Plain(first)));
    out
}
