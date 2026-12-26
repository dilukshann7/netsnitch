//! App groups: the card on the Rules page, and an app's own groups.

use egui::{Align2, Color32, Rect, Ui, pos2, vec2};
use netsnitch_protocol::{AppGroup, AppId, Filter, MAX_APP_GROUPS, Request, Subject, Target};

use super::editor::Flow;
use crate::app::{Action, Cx};
use crate::icons::{self, Icon};
use crate::schedule;
use crate::theme::{self, Face, Weight};
use crate::timeframe::Timeframe;
use crate::widgets::{self, Look};
use crate::{explain, format};

const ROW: f32 = 58.0;
/// Icons shown before the rest becomes a number.
const FACES: usize = 4;

pub fn list(ui: &mut Ui, flow: &mut Flow, cx: &mut Cx<'_>) {
    let groups = cx.data.catalog.groups.clone();
    let room = groups.len() < MAX_APP_GROUPS;
    if super::rules::title(ui, flow, "App groups", Some(("New group", room))) {
        cx.actions.push(Action::AddGroup(None));
    }
    let text = "One rule for several apps, and one filter for them in Analytics. An app can be in several groups.";
    flow.words(ui, text, theme::SMALL, 0.0);
    flow.y += 8.0;
    if groups.is_empty() {
        let place = flow.take(110.0);
        let text = "Put games, updaters or work apps together to limit or block them at once.";
        widgets::nothing(ui.painter(), place, Icon::Group, "No groups yet", text);
        return;
    }
    for group in &groups {
        super::rules::divider_line(ui, flow);
        let row = flow.take(ROW);
        if ui.is_rect_visible(row) {
            group_row(ui, row, group, cx);
        }
    }
}

fn group_row(ui: &mut Ui, row: Rect, group: &AppGroup, cx: &mut Cx<'_>) {
    let middle = row.center().y;
    let at = |share: f32| row.left() + row.width() * share;
    let target = Target {
        subject: Subject::Group(group.id),
        network: None,
    };

    let mut right = row.right();
    let mut action = |ui: &mut Ui, icon: Icon, label: &str| {
        let button = Rect::from_center_size(pos2(right - 15.0, middle), vec2(30.0, 30.0));
        right -= 34.0;
        widgets::icon_button(ui, button, icon, label, Look::Bare).clicked()
    };
    if action(ui, Icon::Trash, &format!("Delete group {}", group.name)) {
        cx.actions.push(Action::RemoveGroup(group.id));
    }
    if action(ui, Icon::Edit, &format!("Edit group {}", group.name)) {
        cx.actions.push(Action::EditGroup(group.id));
    }
    if action(ui, Icon::Gauge, &format!("Limit or block {}", group.name)) {
        cx.actions.push(Action::AddRule(target));
    }
    if action(
        ui,
        Icon::Analytics,
        &format!("See {} in Analytics", group.name),
    ) {
        let filter = Filter {
            group: Some(group.id),
            ..Filter::default()
        };
        cx.actions.push(Action::Analyze(Timeframe::Week, filter));
    }

    let tile = Rect::from_center_size(pos2(row.left() + 14.0, middle), vec2(28.0, 28.0));
    super::rules::tile(ui, tile, Icon::Group);
    let x = tile.right() + 11.0;
    let room = at(0.27) - x - 10.0;
    let name = pos2(x, middle - 1.0);
    let painter = ui.painter();
    theme::fit(
        painter,
        name,
        Align2::LEFT_BOTTOM,
        &group.name,
        theme::STRONG,
        room,
    );
    let count = match group.members.len() {
        0 => "No apps, so its rules do nothing".into(),
        n => explain::apps(n),
    };
    let below = pos2(x, middle + 2.0);
    theme::fit(painter, below, Align2::LEFT_TOP, &count, theme::SMALL, room);
    faces(ui, pos2(at(0.27), middle), &group.members, cx);

    let rules = explain::group_rules(cx.data, group.id);
    let left = at(0.47);
    let room = right - left - 12.0;
    let line = |i: usize| {
        let (key, rule) = &rules[i];
        let place = key
            .target
            .network
            .map_or_else(String::new, |n| format!(" on {}", cx.data.network_name(n)));
        let times = key.schedule.map_or_else(String::new, |s| {
            let times = schedule::short(s, cx.first_weekday);
            format!(", {}", schedule::lower(&times))
        });
        let what = format::sentence(&explain::effects(*rule, false));
        format!("{what}{place}{times}")
    };
    let lines: Vec<String> = match rules.len() {
        0 => vec!["No rules".into()],
        1 | 2 => (0..rules.len()).map(line).collect(),
        n => vec![line(0), format!("and {} more rules", n - 1)],
    };
    for (i, text) in lines.iter().enumerate() {
        let offset = (i as f32 - (lines.len() - 1) as f32 / 2.0) * 18.0;
        let face = if rules.is_empty() || i > 0 && rules.len() > 2 {
            theme::SMALL
        } else {
            theme::SMALL.color(theme::INK)
        };
        let at = pos2(left, middle + offset);
        theme::fit(ui.painter(), at, Align2::LEFT_CENTER, text, face, room);
    }
}

/// The first few members' icons, overlapping, and how many more there are.
fn faces(ui: &Ui, left: egui::Pos2, members: &[AppId], cx: &mut Cx<'_>) {
    const SIZE: f32 = 24.0;
    let shown = if members.len() > FACES + 1 {
        FACES
    } else {
        members.len()
    };
    let mut x = left.x;
    for app in &members[..shown] {
        let known = cx.data.app(*app).map(|a| (a.path.clone(), a.name.clone()));
        let (path, name) = known.unwrap_or_else(|| (String::new(), "?".into()));
        let rect = Rect::from_min_size(pos2(x, left.y - SIZE / 2.0), vec2(SIZE, SIZE));
        let rim = Color32::from_rgb(0xf6, 0xf9, 0xfa);
        ui.painter().rect_filled(rect.expand(2.0), 9, rim);
        cx.icons.paint(ui.painter(), rect, &path, &name);
        x += SIZE - 4.0;
    }
    if members.len() > shown {
        let more = format!("+{}", members.len() - shown);
        let at = pos2(x + 10.0, left.y);
        theme::text(ui.painter(), at, Align2::LEFT_CENTER, &more, theme::SMALL);
    }
}

/// The groups one app is in, each with a cross, and a menu to add it to more.
pub fn of_app(ui: &mut Ui, flow: &mut Flow, app: AppId, cx: &mut Cx<'_>) {
    let own = cx.data.groups_of(app).to_vec();
    let app_name = cx.data.app_name(app).to_owned();
    let mut at = pos2(flow.left, flow.y);
    let mut slot = |width: f32| {
        if at.x > flow.left && at.x + width > flow.left + flow.width {
            at = pos2(flow.left, at.y + 38.0);
        }
        let rect = Rect::from_min_size(at, vec2(width, 32.0));
        at.x += width + 6.0;
        rect
    };
    for id in &own {
        let Some(group) = cx.data.group(*id).cloned() else {
            continue;
        };
        let face = Face::new(13.0, Weight::Medium, theme::INK);
        let text = theme::line(ui.painter(), &group.name, face, 200.0);
        let rect = slot(text.size().x + 50.0);
        ui.painter().rect_filled(rect, 16, theme::white(0.85));
        let place = pos2(rect.left() + 13.0, rect.center().y - text.size().y / 2.0);
        ui.painter().galley(place, text, theme::INK);
        let cross = Rect::from_center_size(rect.right_center() - vec2(17.0, 0.0), vec2(26.0, 26.0));
        let name = format!("Remove {app_name} from {}", group.name);
        if widgets::icon_button(ui, cross, Icon::Close, &name, Look::Bare).clicked() {
            let mut members = group.members;
            members.retain(|member| *member != app);
            cx.actions.push(Action::change(Request::SaveGroup {
                id: Some(group.id),
                name: group.name,
                members,
            }));
        }
    }
    let others = cx.data.catalog.groups.iter();
    let others: Vec<_> = others.filter(|g| !own.contains(&g.id)).cloned().collect();
    let mut options: Vec<_> = others.iter().map(|g| (Some(g.id), &g.name[..])).collect();
    options.push((None, "New group…"));
    let rect = slot(156.0);
    match widgets::action_menu(ui, rect, "Add to a group", &options) {
        Some(None) => cx.actions.push(Action::AddGroup(Some(app))),
        Some(Some(id)) => {
            if let Some(group) = others.iter().find(|g| g.id == id) {
                let mut members = group.members.clone();
                members.push(app);
                members.sort_unstable();
                cx.actions.push(Action::change(Request::SaveGroup {
                    id: Some(id),
                    name: group.name.clone(),
                    members,
                }));
            }
        }
        None => {}
    }
    flow.y = at.y + 38.0;
}

/// A small tile for a group in lists of apps.
pub fn icon(ui: &Ui, rect: Rect) {
    ui.painter()
        .rect_filled(rect, 6, Color32::from_rgb(0xdf, 0xea, 0xee));
    icons::paint(ui.painter(), rect.shrink(3.0), Icon::Group, theme::TEAL);
}
