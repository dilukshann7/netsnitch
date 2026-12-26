//! The breakdown: one row for each app, website, address, network, port or
//! connection.

use std::cmp::Ordering;
use std::collections::HashMap;
use std::sync::Arc;

use egui::{Align2, Color32, CursorIcon, Rect, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{Analysis, Dimension, Filter, Group, Key, UnixTime};

use super::names::{self, Name};
use super::questions::Shown;
use super::summary::Change;
use crate::app::Cx;
use crate::format;
use crate::gpu;
use crate::pages::{Column, Sort, Table, route, rules};
use crate::theme::{self, Face, Weight};
use crate::timeframe::Calendar;
use crate::widgets;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Col {
    Name,
    Down,
    Up,
    Total,
    Share,
    Change,
    Count,
    First,
    Last,
    // Only for single connections:
    App,
    Service,
    Network,
}

pub const TABS: [(Dimension, &str); 6] = [
    (Dimension::App, "Apps"),
    (Dimension::Site, "Websites"),
    (Dimension::Address, "Addresses"),
    (Dimension::Network, "Networks"),
    (Dimension::Service, "Ports"),
    (Dimension::Connection, "Connections"),
];

pub const ROW: f32 = 46.0;

/// A group with everything about it that takes work to find out.
pub struct Line {
    /// Its place in the answer.
    pub index: usize,
    pub name: Name,
    /// The app's name, for connections.
    pub app: String,
    pub change: Change,
}

/// The rows in the order they are shown, kept until something changes.
#[derive(Default)]
pub struct Lines {
    stamp: Option<Stamp>,
    pub lines: Vec<Line>,
}

#[derive(Clone, PartialEq)]
struct Stamp {
    answer: usize,
    before: Option<usize>,
    revision: u64,
    sort: Sort<Col>,
    search: String,
}

impl Lines {
    pub fn update(
        &mut self,
        cx: &Cx<'_>,
        shown: &Arc<Shown>,
        before: Option<&Arc<Shown>>,
        sort: Sort<Col>,
        search: &str,
    ) {
        let stamp = Stamp {
            answer: Arc::as_ptr(shown) as usize,
            before: before.map(|b| Arc::as_ptr(b) as usize),
            revision: cx.data.status.as_ref().map_or(0, |s| s.catalog_revision),
            sort,
            search: search.trim().to_lowercase(),
        };
        if self.stamp.as_ref() == Some(&stamp) {
            return;
        }
        let analysis = shown.analysis();
        // Where part of either period has no port or network, a port seems new
        // only because it was not written down before.
        let vague = |s: &Arc<Shown>| {
            let mut groups = s.analysis().groups.iter();
            groups.any(|g| names::is_unrecorded(&g.key) && !g.total.is_zero())
        };
        let before = before.filter(|b| !vague(b) && !vague(shown));
        let earlier: Option<HashMap<&Key, u64>> = before.map(|b| {
            let groups = b.analysis().groups.iter();
            groups.map(|g| (&g.key, g.total.total())).collect()
        });
        let all_earlier = before.is_some_and(|b| {
            let a = b.analysis();
            a.groups.len() as u32 >= a.group_count
        });
        self.lines = analysis
            .groups
            .iter()
            .enumerate()
            .map(|(index, group)| {
                let change = match earlier.as_ref().map(|e| e.get(&group.key)) {
                    None => Change::Unknown,
                    Some(Some(was)) => Change::between(*was, group.total.total()),
                    Some(None) if all_earlier => Change::between(0, group.total.total()),
                    Some(None) => Change::Unknown,
                };
                let app = match &group.key {
                    Key::Connection { app, .. } => cx.data.app_name(*app).to_owned(),
                    _ => String::new(),
                };
                let name = names::describe(cx, &group.key, group.host.as_ref());
                Line {
                    index,
                    name,
                    app,
                    change,
                }
            })
            .filter(|line| {
                let text = &stamp.search;
                let service = match &analysis.groups[line.index].key {
                    Key::Connection { service, .. } => names::service(cx, *service),
                    _ => Default::default(),
                };
                let words = [
                    &line.name.title,
                    &line.name.sub,
                    &line.app,
                    &service.0,
                    &service.1,
                ];
                text.is_empty() || words.iter().any(|w| w.to_lowercase().contains(text))
            })
            .collect();
        let groups = &analysis.groups;
        self.lines.sort_by(|a, b| {
            let order = compare(cx, sort.key, (a, &groups[a.index]), (b, &groups[b.index]));
            let order = if sort.descending {
                order.reverse()
            } else {
                order
            };
            order.then(a.index.cmp(&b.index))
        });
        self.stamp = Some(stamp);
    }
}

fn compare(cx: &Cx<'_>, by: Col, (a, x): (&Line, &Group), (b, y): (&Line, &Group)) -> Ordering {
    let lower = |text: &str| text.to_lowercase();
    match by {
        Col::Name => lower(&a.name.title).cmp(&lower(&b.name.title)),
        Col::App => lower(&a.app).cmp(&lower(&b.app)),
        Col::Down => x.total.down.cmp(&y.total.down),
        Col::Up => x.total.up.cmp(&y.total.up),
        Col::Total | Col::Share => x.total.total().cmp(&y.total.total()),
        Col::Change => a.change.rank().total_cmp(&b.change.rank()),
        Col::Count => x.connections.cmp(&y.connections),
        Col::First => x.first_seen.cmp(&y.first_seen),
        Col::Last => x.last_seen.cmp(&y.last_seen),
        Col::Service => {
            let port = |g: &Group| match &g.key {
                Key::Connection { service, .. } => service.map(|s| (s.port, s.incoming)),
                _ => None,
            };
            port(x).cmp(&port(y))
        }
        Col::Network => {
            let network = |g: &Group| match &g.key {
                Key::Connection { network, scope, .. } => {
                    (names::network(cx, *network).0, route(*scope))
                }
                _ => Default::default(),
            };
            network(x).cmp(&network(y))
        }
    }
}

pub fn text_first(col: Col) -> bool {
    matches!(col, Col::Name | Col::App | Col::Service | Col::Network)
}

pub fn columns(by: Dimension, width: f32) -> Vec<Column<Col>> {
    let column = |key, title, min, weight, right| Column {
        key,
        title,
        min,
        weight,
        right,
    };
    if by == Dimension::Connection {
        let wide = width > 1100.0;
        let mut out = vec![
            column(Col::App, "App", 128.0, 1.0, false),
            column(Col::Name, "Address", 164.0, 1.8, false),
            column(Col::Service, "Port", 118.0, 0.5, false),
            column(Col::Network, "Network", 92.0, 0.6, false),
        ];
        if wide {
            out.push(column(Col::Count, "Opened", 54.0, 0.0, true));
            out.push(column(Col::Down, "Download", 74.0, 0.0, true));
            out.push(column(Col::Up, "Upload", 74.0, 0.0, true));
        } else {
            out.push(column(Col::Total, "Data", 82.0, 0.0, true));
        }
        out.push(column(Col::Last, "Time", 118.0, 0.2, false));
        return out;
    }
    let name = TABS.iter().find(|(d, _)| *d == by).map_or("", |(_, l)| l);
    let singular = match by {
        Dimension::Address => "Address",
        _ => name.trim_end_matches('s'),
    };
    let mut out = vec![
        column(Col::Name, singular, 150.0, 3.0, false),
        column(Col::Down, "Download", 74.0, 0.2, true),
        column(Col::Up, "Upload", 74.0, 0.2, true),
        column(Col::Total, "Total", 74.0, 0.2, true),
        column(Col::Share, "Share", 98.0, 0.8, false),
        column(Col::Change, "Change", 62.0, 0.0, true),
        column(Col::Count, "Opened", 58.0, 0.1, true),
    ];
    if width > 1080.0 {
        out.push(column(Col::First, "First seen", 100.0, 0.2, false));
    }
    out.push(column(Col::Last, "Last seen", 100.0, 0.2, false));
    out
}

pub struct Paint<'a> {
    pub table: &'a Table<Col>,
    pub analysis: &'a Analysis,
    pub filter: &'a Filter,
    /// Chart colors of the groups that have one.
    pub colors: &'a [(Key, Color32)],
    pub whole: u64,
    /// The span is short enough for times to say more than dates.
    pub one_day: bool,
    /// Where the span ends.
    pub end: UnixTime,
    pub cal: &'a Calendar,
}

impl Paint<'_> {
    /// Paints a row and returns its key when it was clicked.
    pub fn row(&self, ui: &mut Ui, area: Rect, line: &Line, cx: &mut Cx<'_>) -> Option<Key> {
        let group = &self.analysis.groups[line.index];
        let known = !names::is_unrecorded(&group.key);
        let id = ui.scope_id().with(("group", &group.key));
        let sense = if known {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(area, id, sense);
        let chosen = names::is_chosen(self.filter, &group.key);
        response.widget_info(|| {
            let name = if line.app.is_empty() {
                format!("Filter by {}", line.name.title)
            } else {
                format!("Filter by {} to {}", line.app, line.name.title)
            };
            egui::WidgetInfo::selected(egui::Role::Row, known, chosen, name)
        });
        let lit = response.hovered() && known;
        if lit || chosen {
            let fill = if chosen {
                Color32::from_rgb(0xdc, 0xea, 0xef)
            } else {
                theme::white(0.8)
            };
            let tile = area.shrink2(vec2(8.0, 1.0));
            gpu::panel(ui.painter(), tile, 12.0, [fill; 2], Color32::TRANSPARENT);
        }
        widgets::focus_ring(ui.painter(), area.shrink2(vec2(8.0, 1.0)), 12.0, &response);
        self.cells(ui, area, line, group, cx);
        // After the row, so that a click on it does not filter as well.
        if let Key::Address(ip) | Key::Connection { ip, .. } = &group.key
            && let Some(cell) = self.table.cell(Col::Name, area)
        {
            let button = pos2(cell.right() - 13.0, area.center().y);
            rules::block_button(ui, button, *ip, group.host.as_deref(), cx);
        }
        let hint = match (known, chosen) {
            (false, _) => "Recorded before ports and connections were",
            (true, true) => "Click to show everything again",
            (true, false) => "Click to show only this",
        };
        if known && response.hovered() {
            ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
        }
        let clicked = response.clicked();
        let _ = response.on_hover_text(hint);
        clicked.then(|| group.key.clone())
    }

    fn cells(&self, ui: &Ui, area: Rect, line: &Line, group: &Group, cx: &mut Cx<'_>) {
        let painter = ui.painter();
        let middle = area.center().y;
        let quiet = |zero: bool| {
            if zero {
                theme::FIGURE.color(theme::FAINT)
            } else {
                theme::FIGURE
            }
        };
        let right = |col, text: &str, face: Face| {
            if let Some(cell) = self.table.cell(col, area) {
                theme::text(
                    painter,
                    cell.right_center(),
                    Align2::RIGHT_CENTER,
                    text,
                    face,
                );
            }
        };
        let two = |x: f32, room: f32, title: &str, sub: &str| {
            if sub.is_empty() {
                let at = pos2(x, middle);
                theme::fit(painter, at, Align2::LEFT_CENTER, title, theme::BODY, room);
                return;
            }
            let at = pos2(x, middle - 1.0);
            theme::fit(painter, at, Align2::LEFT_BOTTOM, title, theme::BODY, room);
            let at = pos2(x, middle + 2.0);
            theme::fit(painter, at, Align2::LEFT_TOP, sub, theme::SMALL, room);
        };

        let connection = match &group.key {
            Key::Connection {
                service,
                network,
                scope,
                ..
            } => Some((*service, *network, *scope)),
            _ => None,
        };
        let first = if connection.is_some() {
            Col::App
        } else {
            Col::Name
        };
        if let Some(cell) = self.table.cell(first, area) {
            let mut x = cell.left();
            let color = self.colors.iter().find(|(k, _)| *k == group.key);
            if let Some((_, color)) = color {
                let mark = Rect::from_center_size(pos2(x + 2.0, middle), vec2(4.0, 24.0));
                painter.rect_filled(mark, 2, *color);
            }
            if connection.is_none() {
                x += 11.0;
            }
            let icon = Rect::from_center_size(pos2(x + 13.0, middle), vec2(26.0, 26.0));
            names::paint_badge(cx, painter, icon, &line.name.badge);
            let x = icon.right() + 10.0;
            if connection.is_some() {
                two(x, cell.right() - x, &line.app, "");
            } else {
                let button = matches!(group.key, Key::Address(_));
                let room = cell.right() - x - if button { 30.0 } else { 0.0 };
                two(x, room, &line.name.title, &line.name.sub);
            }
        }
        if let Some((service, network, scope)) = connection {
            if let Some(cell) = self.table.cell(Col::Name, area) {
                let room = cell.width() - 30.0;
                two(cell.left(), room, &line.name.title, &line.name.sub);
            }
            if let Some(cell) = self.table.cell(Col::Service, area) {
                let (name, detail) = names::service(cx, service);
                let detail = if service.is_some() {
                    detail
                } else {
                    String::new()
                };
                two(cell.left(), cell.width(), &name, &detail);
            }
            if let Some(cell) = self.table.cell(Col::Network, area) {
                let name = match network {
                    Some(_) => names::network(cx, network).0,
                    None => route(scope).into(),
                };
                let sub = if network.is_some() { route(scope) } else { "" };
                two(cell.left(), cell.width(), &name, sub);
            }
            if let Some(cell) = self.table.cell(Col::Last, area) {
                let (from, to) = (self.moment(group.first_seen), self.moment(group.last_seen));
                if from == to {
                    two(cell.left(), cell.width(), &from, "");
                } else {
                    two(cell.left(), cell.width(), &from, &format!("to {to}"));
                }
            }
        } else {
            for (col, at) in [(Col::First, group.first_seen), (Col::Last, group.last_seen)] {
                if let Some(cell) = self.table.cell(col, area) {
                    let face = theme::SMALL.color(theme::INK);
                    let text = self.moment(at);
                    theme::fit(
                        painter,
                        cell.left_center(),
                        Align2::LEFT_CENTER,
                        &text,
                        face,
                        cell.width(),
                    );
                }
            }
        }

        let total = group.total.total();
        right(
            Col::Down,
            &format::bytes(group.total.down),
            quiet(group.total.down == 0),
        );
        right(
            Col::Up,
            &format::bytes(group.total.up),
            quiet(group.total.up == 0),
        );
        right(
            Col::Total,
            &format::bytes(total),
            Face {
                weight: Weight::Figures,
                ..quiet(total == 0)
            },
        );
        if let Some(cell) = self.table.cell(Col::Share, area) {
            let share = if self.whole > 0 {
                total as f32 / self.whole as f32
            } else {
                0.0
            };
            let track = Rect::from_min_max(
                pos2(cell.left(), middle - 3.0),
                pos2(cell.right() - 42.0, middle + 3.0),
            );
            painter.rect_filled(track, 3, Color32::from_rgb(0xdc, 0xe3, 0xe6));
            if total > 0 {
                let width = (track.width() * share).max(4.0);
                let filled = Rect::from_min_size(track.min, vec2(width, 6.0));
                painter.rect_filled(filled, 3, theme::TEAL);
            }
            let text = format::percent(total, self.whole);
            theme::text(
                painter,
                cell.right_center(),
                Align2::RIGHT_CENTER,
                &text,
                theme::FIGURE,
            );
        }
        let change = line.change.short();
        right(Col::Change, &change, quiet(change == "–"));
        let recorded = group.connections > 0;
        let count = if recorded {
            group.connections.to_string()
        } else {
            "–".into()
        };
        right(Col::Count, &count, quiet(!recorded));
    }

    /// Dates only where the timeframe spans several days.
    pub fn moment(&self, at: UnixTime) -> String {
        let local = self.cal.at(at);
        if self.one_day && at == self.end && (local.hour(), local.minute()) == (0, 0) {
            return "24:00".into();
        }
        let pattern = match (self.one_day, at % 60) {
            (false, _) => "%b %-d, %H:%M",
            // On the minute means it was only recorded to the minute.
            (true, 0) => "%H:%M",
            (true, _) => "%H:%M:%S",
        };
        local.strftime(pattern).to_string()
    }
}
