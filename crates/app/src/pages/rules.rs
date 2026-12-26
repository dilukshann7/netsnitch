//! What holds for the whole PC, and every rule, allowance and block there is.

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{
    Access, Block, MAX_APP_GROUPS, MAX_BLOCKS, NetworkKind, Request, Rule, RuleKey, Subject, Target,
};

use super::dialogs::network_badge;
use super::editor::{self, Flow, Limits, Setting};
use super::{allowances, groups, heading};
use crate::app::{Action, Cx, GAP};
use crate::changes::{self, Change};
use crate::data::Data;
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::widgets::{self, Look};
use crate::{allowance, destinations, explain, format, notices, schedule, time};

#[derive(Default)]
pub struct State {
    limits: Option<Limits>,
    /// "Only through a VPN" was switched on without one being connected.
    pub vpn_warning: bool,
}

const ROW: f32 = 50.0;

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let catalog = &cx.data.catalog;
    let subtitle = format!(
        "{}, {} and {}",
        format::count(catalog.rules.len(), "rule", "rules"),
        format::count(
            cx.data.allowances().len(),
            "data allowance",
            "data allowances"
        ),
        format::count(
            catalog.blocks.len(),
            "blocked address or port",
            "blocked addresses and ports"
        ),
    );
    let none = catalog.rules.is_empty() && catalog.blocks.is_empty();
    let subtitle = if none && cx.data.allowances().is_empty() {
        "Nothing is limited or blocked by a rule".into()
    } else {
        subtitle
    };
    let (content, controls) = heading(ui.painter(), area, "Rules", &subtitle, 300.0);
    let width = widgets::button_width(ui, "Add rule", Some(Icon::Plus));
    let button = Rect::from_min_size(
        pos2(controls.right() - width, controls.top()),
        vec2(width, 36.0),
    );
    if widgets::button(ui, button, "Add rule", Some(Icon::Plus), Look::White, true).clicked() {
        cx.actions.push(Action::AddRule(Target::EVERYTHING));
    }
    let label = "New group";
    let width = widgets::button_width(ui, label, Some(Icon::Group));
    let min = pos2(button.left() - 8.0 - width, controls.top());
    let button = Rect::from_min_size(min, vec2(width, 36.0));
    let room = cx.data.catalog.groups.len() < MAX_APP_GROUPS;
    if widgets::button(ui, button, label, Some(Icon::Group), Look::White, room).clicked() {
        cx.actions.push(Action::AddGroup(None));
    }
    // Room around the cards for their shadows.
    let view = content.expand2(vec2(14.0, 0.0));
    widgets::inside(ui, view, "rules", |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let origin = ui.cursor().min + vec2(14.0, 2.0);
            let left = ((content.width() - GAP) * 0.54).floor();
            let right = content.width() - GAP - left;
            // Side by side, so both are as tall as the taller one.
            let known = ["whole", "data"].map(|name| editor::height(ui, name).unwrap_or(0.0));
            let tall = known[0].max(known[1]).max(300.0);
            let whole = editor::card(ui, origin, left, tall, "whole", |ui, flow| {
                whole_pc(ui, flow, state, cx);
            });
            let at = origin + vec2(left + GAP, 0.0);
            let data = editor::card(ui, at, right, tall, "data", |ui, flow| {
                data_allowances(ui, flow, cx);
            });
            let y = whole.bottom().max(data.bottom()) + GAP;
            let at = pos2(origin.x, y);
            let list = editor::card(ui, at, content.width(), 150.0, "list", |ui, flow| {
                all_rules(ui, flow, cx);
            });
            let at = pos2(origin.x, list.bottom() + GAP);
            let groups = editor::card(ui, at, content.width(), 150.0, "groups", |ui, flow| {
                groups::list(ui, flow, cx);
            });
            let at = pos2(origin.x, groups.bottom() + GAP);
            let blocks = editor::card(ui, at, content.width(), 150.0, "blocks", |ui, flow| {
                blocked(ui, flow, cx);
            });
            let size = vec2(view.width() - 4.0, blocks.bottom() + GAP - origin.y);
            ui.allocate_space(size);
        });
    });
}

/// A card's title, with a button at its right end.
pub(super) fn title(ui: &mut Ui, flow: &mut Flow, text: &str, add: Option<(&str, bool)>) -> bool {
    let row = flow.take(32.0);
    let at = row.left_center();
    theme::text(ui.painter(), at, Align2::LEFT_CENTER, text, theme::TITLE);
    let Some((label, enabled)) = add else {
        return false;
    };
    let width = widgets::button_width(ui, label, Some(Icon::Plus));
    let button = Rect::from_min_size(row.right_top() - vec2(width, 0.0), vec2(width, 32.0));
    widgets::button(ui, button, label, Some(Icon::Plus), Look::White, enabled).clicked()
}

fn whole_pc(ui: &mut Ui, flow: &mut Flow, state: &mut State, cx: &mut Cx<'_>) {
    title(ui, flow, "Whole PC", None);
    flow.y += 6.0;
    let saved = cx.data.rule(Target::EVERYTHING);
    let blocked = saved.access == Access::Blocked;
    let still = match notices::exceptions(cx.data) {
        0 => String::new(),
        n => format!(
            " {} you always allow still gets through.",
            format::count(n, "exception", "exceptions")
        ),
    };
    let virtual_machines = cx.data.catalog.active.iter().any(|active| {
        let network = cx.data.network(active.id);
        network.is_some_and(|network| network.kind == NetworkKind::Virtual)
    });
    let machines = match virtual_machines {
        true => " WSL and virtual machines are not covered and stay online.",
        false => "",
    };
    let about = format!(
        "Nothing reaches the internet. The local network and programs on this PC talking to each other keep working.{machines}{still}"
    );
    let setting = Setting {
        label: "Block all internet",
        about: &about,
        on: blocked,
        enabled: !cx.data.is_changing(Target::EVERYTHING),
        alarming: true,
    };
    if editor::setting(ui, flow, &setting) {
        let access = if blocked {
            Access::Unset
        } else {
            Access::Blocked
        };
        let rule = Rule { access, ..saved };
        cx.actions
            .push(editor::change_rule(Target::EVERYTHING, rule));
    }
    // What the switch says is not what holds while a schedule takes over.
    editor::takeover(ui, flow, Target::EVERYTHING, cx);

    let vpns = cx.data.vpns();
    let on = cx.data.catalog.vpn_only;
    let about = if vpns.is_empty() {
        "Apps only get online through a VPN or proxy. None is connected right now.".to_owned()
    } else {
        format!(
            "Apps only get online through a VPN or proxy. Connected now: {}.",
            vpns.join(", ")
        )
    };
    let setting = Setting {
        label: "Only through a VPN or proxy",
        about: &about,
        on,
        enabled: true,
        alarming: on && vpns.is_empty(),
    };
    if editor::setting(ui, flow, &setting) {
        if on || !vpns.is_empty() {
            cx.actions.push(Action::change(Request::SetVpnOnly(!on)));
        } else {
            state.vpn_warning = !state.vpn_warning;
        }
    }
    if on || !vpns.is_empty() {
        state.vpn_warning = false;
    }
    if state.vpn_warning {
        let text = "No VPN or proxy is connected. This cuts off the internet until one is.";
        editor::remark(ui, flow, text, editor::CAREFUL, theme::WARN);
        let row = flow.take(40.0);
        let go = Rect::from_min_size(row.min, vec2(140.0, 32.0));
        if widgets::button(ui, go, "Turn on anyway", None, Look::Danger, true).clicked() {
            state.vpn_warning = false;
            cx.actions.push(Action::change(Request::SetVpnOnly(true)));
        }
        let no = Rect::from_min_size(go.right_top() + vec2(8.0, 0.0), vec2(96.0, 32.0));
        if widgets::button(ui, no, "Leave it off", None, Look::Bare, true).clicked() {
            state.vpn_warning = false;
        }
    }

    Limits::edit(&mut state.limits, ui, flow, Target::EVERYTHING, cx);
    let text =
        "Shared by everything on this PC. Limits for single apps and networks apply as well.";
    flow.words(ui, text, theme::SMALL, 50.0);
    flow.y += 8.0;
    editor::scheduled(ui, flow, Target::EVERYTHING, cx);
}

/// Ends every block on everything that is in effect: the one for all the time
/// and any scheduled one. Limits stay as they are.
pub fn unblock_everything(data: &Data) -> Action {
    let target = Target::EVERYTHING;
    let mut rules: Vec<_> = data
        .taking_over(target)
        .into_iter()
        .map(|(times, rule)| (Some(times), rule))
        .collect();
    rules.insert(0, (None, data.rule(target)));
    rules.retain(|(_, rule)| rule.access == Access::Blocked);
    let requests = rules.into_iter().map(|(schedule, rule)| {
        let access = Access::Unset;
        changes::set_rule(RuleKey { target, schedule }, Rule { access, ..rule })
    });
    Action::Change(Change {
        requests: requests.collect(),
        rules: Vec::new(),
    })
}

fn data_allowances(ui: &mut Ui, flow: &mut Flow, cx: &mut Cx<'_>) {
    if title(ui, flow, "Data allowances", Some(("Add", true))) {
        cx.actions.push(Action::AddAllowance);
    }
    flow.y += 4.0;
    let mut states = cx.data.allowances().to_vec();
    states.sort_by_key(|s| (s.network.is_some(), s.network));
    if states.is_empty() {
        let text = "Set how much data the whole PC or one network may use per day, week or month. NetSnitch warns you, slows down or blocks once it is used up.";
        flow.words(ui, text, theme::SMALL, 0.0);
        return;
    }
    for (i, state) in states.iter().enumerate() {
        if i > 0 {
            divider(ui, flow);
        }
        allowances::meter(ui, flow, state, true, cx);
    }
}

fn divider(ui: &Ui, flow: &mut Flow) {
    let line = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 60, 75, 20));
    ui.painter().hline(flow.left..=flow.right(), flow.y, line);
    flow.y += 8.0;
}

fn all_rules(ui: &mut Ui, flow: &mut Flow, cx: &mut Cx<'_>) {
    title(ui, flow, "All rules", None);
    let text = "The most precise rule decides whether traffic is blocked: one for an app, then for a group, a network and the whole PC. Limits all apply together.";
    flow.words(ui, text, theme::SMALL, 0.0);
    flow.y += 8.0;
    let mut rules = cx.data.catalog.rules.clone();
    if rules.is_empty() {
        let place = flow.take(110.0);
        let text = "Add one to limit the speed of an app or a network, or to block it.";
        widgets::nothing(ui.painter(), place, Icon::Rules, "No rules yet", text);
        return;
    }
    // Rules for one target stay together, the one for all the time first.
    rules.sort_by_cached_key(|(key, _)| {
        let (kind, name) = match key.target.subject {
            Subject::Everything => (0, String::new()),
            Subject::Group(id) => (1, cx.data.group_name(id).to_lowercase()),
            Subject::App(id) => (2, cx.data.app_name(id).to_lowercase()),
        };
        let network = key.target.network;
        let network = network.map(|n| cx.data.network_name(n).to_lowercase());
        (kind, name, network, key.schedule)
    });
    for (key, rule) in rules {
        divider_line(ui, flow);
        let row = flow.take(ROW);
        if ui.is_rect_visible(row) {
            rule_row(ui, row, key, rule, cx);
        }
    }
}

pub(super) fn divider_line(ui: &Ui, flow: &Flow) {
    let line = egui::Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 60, 75, 16));
    ui.painter().hline(flow.left..=flow.right(), flow.y, line);
}

/// One or two lines of text, centered on the row together.
fn stacked(ui: &Ui, left: egui::Pos2, room: f32, first: (&str, Face), second: (&str, Face)) {
    let painter = ui.painter();
    if second.0.is_empty() {
        theme::fit(painter, left, Align2::LEFT_CENTER, first.0, first.1, room);
        return;
    }
    let (above, below) = (left - vec2(0.0, 1.0), left + vec2(0.0, 2.0));
    theme::fit(painter, above, Align2::LEFT_BOTTOM, first.0, first.1, room);
    theme::fit(painter, below, Align2::LEFT_TOP, second.0, second.1, room);
}

/// Whether a rule holds right now, and until or from when.
fn standing(key: RuleKey, rule: Rule, cx: &Cx<'_>) -> (String, Color32) {
    let Some(times) = key.schedule else {
        let current = cx.data.current(key.target);
        let part = |own: bool, same: bool| (own && !same, own && same);
        let parts = [
            part(
                rule.down_limit.is_some(),
                rule.down_limit == current.down_limit,
            ),
            part(rule.up_limit.is_some(), rule.up_limit == current.up_limit),
            part(rule.access != Access::Unset, rule.access == current.access),
        ];
        let replaced = parts.iter().any(|(replaced, _)| *replaced);
        let kept = parts.iter().any(|(_, kept)| *kept);
        if !replaced {
            return (String::new(), theme::SOFT);
        }
        // Until what this rule says is what holds again.
        let end = cx.data.next_time(key.target, &cx.now, |now| {
            (rule.down_limit.is_none() || now.down_limit == rule.down_limit)
                && (rule.up_limit.is_none() || now.up_limit == rule.up_limit)
                && (rule.access == Access::Unset || now.access == rule.access)
        });
        let what = if kept { "Partly on hold" } else { "On hold" };
        let text = match end {
            Some(end) => format!("{what} until {}", schedule::point(&end, &cx.now)),
            None => format!("{what}, replaced"),
        };
        return (text, theme::WARN);
    };
    let (active, text) = explain::times(times, &cx.now);
    if !active {
        return (text, theme::SOFT);
    }
    let usual = !cx.data.rule(key.target).is_empty();
    let text = if usual {
        format!("{text}, takes over")
    } else {
        text
    };
    (text, theme::GOOD)
}

/// One line for a rule: what it is about, when it applies, its limits, access,
/// and what can be done with it.
fn rule_row(ui: &mut Ui, row: Rect, key: RuleKey, rule: Rule, cx: &mut Cx<'_>) {
    let target = key.target;
    let middle = row.center().y;
    let name = explain::key(cx.data, &key, &cx.calendar());
    let at = |share: f32| row.left() + row.width() * share;
    let tight = row.width() < 1100.0;

    let icon = Rect::from_center_size(pos2(row.left() + 14.0, middle), vec2(26.0, 26.0));
    let (subject, about) = match target.subject {
        Subject::App(id) => {
            let known = cx.data.app(id).map(|a| (a.path.clone(), a.name.clone()));
            let (path, name) = known.unwrap_or_else(|| (String::new(), "Unknown app".into()));
            cx.icons.paint(ui.painter(), icon, &path, &name);
            (name, String::new())
        }
        Subject::Group(id) => {
            tile(ui, icon, Icon::Group);
            let count = cx.data.group(id).map_or(0, |g| g.members.len());
            let about = format!("Group, {}", explain::apps(count));
            (cx.data.group_name(id).to_owned(), about)
        }
        Subject::Everything if target.network.is_some() => {
            tile(ui, icon, Icon::Apps);
            ("Any app".into(), String::new())
        }
        Subject::Everything => {
            tile(ui, icon, Icon::Pc);
            ("The whole PC".into(), String::new())
        }
    };
    let x = icon.right() + 11.0;
    let left = pos2(x, middle);
    let second = (about.as_str(), theme::SMALL);
    let first = (subject.as_str(), theme::STRONG);
    stacked(ui, left, at(0.235) - x - 10.0, first, second);

    let away = target.network.is_some_and(|n| cx.data.active(n).is_none());
    let small = Rect::from_center_size(pos2(at(0.235) + 8.0, middle), vec2(16.0, 16.0));
    let ink = if away { theme::FAINT } else { theme::SOFT };
    icons::paint(ui.painter(), small, network_badge(cx, target.network), ink);
    let network = match target.network {
        Some(network) => cx.data.network_name(network),
        None => "Any network",
    };
    let x = small.right() + 9.0;
    let state = if away { "Not connected" } else { "" };
    let second = (state, theme::SMALL);
    let room = at(0.385) - x - 10.0;
    stacked(ui, pos2(x, middle), room, (network, theme::BODY), second);

    let times = match key.schedule {
        Some(times) => schedule::short(times, cx.first_weekday),
        None => "All the time".into(),
    };
    let (state, color) = standing(key, rule, cx);
    let effects = explain::effects(rule, target == Target::EVERYTHING);
    let said = format!("Rule for {name}: {effects}. {state}");
    widgets::announce(ui, row, egui::Role::Row, said.trim_end_matches(". "));
    let second = (state.as_str(), theme::SMALL.color(color));
    let place = pos2(at(0.385), middle);
    let room = at(0.60) - at(0.385) - 10.0;
    stacked(ui, place, room, (&times, theme::BODY), second);

    let down = allowance::limits(rule.down_limit, None);
    let up = allowance::limits(None, rule.up_limit);
    let place = pos2(at(0.60), middle);
    let room = at(0.71) - at(0.60) - 6.0;
    match (down.is_empty(), up.is_empty()) {
        (true, true) => stacked(
            ui,
            place,
            room,
            ("No limit", theme::SMALL),
            ("", theme::SMALL),
        ),
        (true, false) => stacked(ui, place, room, (&up, theme::FIGURE), ("", theme::SMALL)),
        _ => stacked(
            ui,
            place,
            room,
            (&down, theme::FIGURE),
            (&up, theme::FIGURE),
        ),
    }

    let remove = Rect::from_center_size(pos2(row.right() - 15.0, middle), vec2(30.0, 30.0));
    let label = format!("Remove rule for {name}");
    if widgets::icon_button(ui, remove, Icon::Trash, &label, Look::Bare).clicked() {
        let none = changes::set_rule(key, Rule::default());
        cx.actions.push(Action::change(none));
    }
    let edit = remove.translate(vec2(-34.0, 0.0));
    let label = format!("Edit rule for {name}");
    if widgets::icon_button(ui, edit, Icon::Edit, &label, Look::Bare).clicked() {
        cx.actions.push(Action::EditRule(key));
    }

    let app = match target.subject {
        Subject::App(app) => cx.data.app(app),
        _ => None,
    };
    if app.is_some_and(|a| !a.can_block) {
        return;
    }
    let width = if tight { 128.0 } else { 146.0 };
    let menu = Rect::from_min_size(
        pos2(edit.left() - 14.0 - width, middle - 16.0),
        vec2(width, 32.0),
    );
    let mut options = vec![(Access::Unset, "Not blocked"), (Access::Blocked, "Blocked")];
    if target != Target::EVERYTHING {
        options.push((Access::Allowed, "Always allow"));
    } else if key.schedule.is_some() {
        options.push((Access::Allowed, "Allowed"));
    }
    let mut access = rule.access;
    let label = format!("Internet access of {name}");
    if widgets::dropdown(ui, menu, &label, &mut access, &options) {
        let rule = Rule { access, ..rule };
        cx.actions
            .push(Action::change(changes::set_rule(key, rule)));
    }
}

pub(super) fn tile(ui: &Ui, rect: Rect, icon: Icon) {
    let fill = Color32::from_rgb(0xdf, 0xea, 0xee);
    ui.painter().rect_filled(rect, 7, fill);
    icons::paint(ui.painter(), rect.shrink(5.0), icon, theme::TEAL);
}

fn blocked(ui: &mut Ui, flow: &mut Flow, cx: &mut Cx<'_>) {
    let mut blocks = cx.data.catalog.blocks.clone();
    let room = blocks.len() < MAX_BLOCKS;
    if title(ui, flow, "Blocked addresses and ports", Some(("Add", room))) {
        cx.actions.push(Action::AddBlock);
    }
    let text = "A website cannot be blocked by its name, only by its addresses. Sites often have many of them and share them with other sites, so a block can miss the one you mean or hit one you do not.";
    flow.words(ui, text, theme::SMALL, 0.0);
    flow.y += 8.0;
    if blocks.is_empty() {
        let place = flow.take(110.0);
        let text = "Add one here, or use the block button next to an address on other pages.";
        widgets::nothing(ui.painter(), place, Icon::Block, "Nothing is blocked", text);
        return;
    }
    blocks.sort_by_key(|b| std::cmp::Reverse(b.added));
    for block in &blocks {
        divider_line(ui, flow);
        // Hundreds of entries are possible; draw what can be seen.
        let place = Rect::from_min_size(pos2(flow.left, flow.y), vec2(flow.width, ROW));
        if ui.is_rect_visible(place) {
            block_row(ui, flow, block, cx);
        } else {
            flow.take(ROW);
        }
    }
}

fn block_row(ui: &mut Ui, flow: &mut Flow, block: &Block, cx: &mut Cx<'_>) {
    let row = flow.take(ROW);
    let middle = row.center().y;
    let at = |share: f32| row.left() + row.width() * share;
    let icon = Rect::from_center_size(pos2(row.left() + 14.0, middle), vec2(26.0, 26.0));
    ui.painter().rect_filled(icon, 7, editor::ALARM);
    icons::paint(ui.painter(), icon.shrink(5.0), Icon::Block, theme::BAD);
    let address = destinations::address(&block.destination);
    let label = block.label.trim();
    let name = if label.is_empty() {
        address.as_str()
    } else {
        label
    };
    let cell = |from: f32, to: f32, text: &str, face: Face| {
        let place = pos2(at(from), middle);
        let room = at(to) - at(from) - 10.0;
        theme::fit(ui.painter(), place, Align2::LEFT_CENTER, text, face, room);
    };
    let x = icon.right() + 11.0;
    let room = at(0.36) - x - 10.0;
    theme::fit(
        ui.painter(),
        pos2(x, middle),
        Align2::LEFT_CENTER,
        name,
        theme::STRONG,
        room,
    );
    cell(0.36, 0.61, &address, theme::BODY);
    cell(
        0.61,
        0.77,
        &destinations::port(&block.destination),
        theme::BODY,
    );
    cell(
        0.77,
        0.94,
        &time::friendly(block.added, &cx.now),
        theme::SMALL,
    );
    let remove = Rect::from_center_size(pos2(row.right() - 15.0, middle), vec2(30.0, 30.0));
    let label = format!("Unblock {name}");
    if widgets::icon_button(ui, remove, Icon::Trash, &label, Look::Bare).clicked() {
        let destination = block.destination;
        cx.actions
            .push(Action::change(Request::RemoveBlock { destination }));
    }
}

/// A button that blocks one address, or shows that it is and takes it back.
/// `host` becomes the entry's name.
pub fn block_button(
    ui: &mut Ui,
    center: egui::Pos2,
    ip: std::net::IpAddr,
    host: Option<&str>,
    cx: &mut Cx<'_>,
) {
    // Loopback is the way to a local proxy, not a place on the internet.
    if ip.is_loopback() {
        return;
    }
    let destination = destinations::single(ip);
    let blocked = cx
        .data
        .catalog
        .blocks
        .iter()
        .any(|b| b.destination == destination);
    let rect = Rect::from_center_size(center, vec2(26.0, 26.0));
    let name = if blocked {
        format!("Unblock {ip}")
    } else {
        format!("Block {ip}")
    };
    let id = ui.scope_id().with(("block-address", ip, center.y as i32));
    let response = ui.interact(rect, id, Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
    let lit = response.hovered() || response.has_focus();
    if lit || blocked {
        let fill = if blocked {
            editor::ALARM
        } else {
            Color32::WHITE
        };
        ui.painter().circle_filled(center, 13.0, fill);
    }
    let color = if lit || blocked {
        theme::BAD
    } else {
        theme::FAINT
    };
    icons::paint(ui.painter(), rect.shrink(5.0), Icon::Block, color);
    let hint = if blocked {
        "Blocked. Click to unblock this address."
    } else {
        "Block this address"
    };
    let response = response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text(hint);
    if response.clicked() {
        cx.actions.push(Action::change(if blocked {
            Request::RemoveBlock { destination }
        } else {
            let label = host.unwrap_or_default().to_owned();
            Request::AddBlock { destination, label }
        }));
    }
}

/// Small label for a rule in lists of apps.
pub fn rule_badge(ui: &Ui, at: egui::Pos2, rule: Rule, width: f32) {
    let blocked = rule.access == Access::Blocked;
    let color = if blocked { theme::BAD } else { theme::TEAL };
    let icon = Rect::from_center_size(at + vec2(7.0, 0.0), vec2(15.0, 15.0));
    let mark = match rule.access {
        Access::Blocked => Icon::Block,
        Access::Allowed if !rule.has_limit() => Icon::Check,
        _ => Icon::Gauge,
    };
    icons::paint(ui.painter(), icon, mark, color);
    let face = Face::new(12.5, Weight::Medium, color);
    let lines = explain::rule_lines(rule);
    for (i, line) in lines.iter().enumerate() {
        let offset = (i as f32 - (lines.len() - 1) as f32 / 2.0) * 16.0;
        let at = at + vec2(21.0, offset);
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            line,
            face,
            width - 21.0,
        );
    }
}
