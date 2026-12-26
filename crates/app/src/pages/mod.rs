pub mod allowances;
pub mod analytics;
pub mod apps;
pub mod connections;
pub mod dialogs;
pub mod editor;
pub mod groups;
pub mod networks;
pub mod onboarding;
pub mod overview;
pub mod rules;

use std::net::IpAddr;

use egui::{Align2, Color32, CursorIcon, Painter, Rect, Response, Sense, Stroke, Ui, pos2, vec2};
use netsnitch_protocol::{Scope, UnixTime};

use crate::app::Cx;
use crate::theme::{self, Face, Weight};
use crate::time;
use crate::widgets;

const HEADING: Face = Face::new(26.0, Weight::Medium, Color32::WHITE);
const SUBHEADING: Face = Face::new(14.0, Weight::Regular, Color32::from_rgb(0xdd, 0xeb, 0xef));

/// A page's title row. Returns the space left for the page's content and the
/// rectangle controls may use at the right of the title, `taken` wide.
fn heading(painter: &Painter, area: Rect, title: &str, subtitle: &str, taken: f32) -> (Rect, Rect) {
    let at = area.min + vec2(4.0, 8.0);
    let title = theme::text(painter, at, Align2::LEFT_TOP, title, HEADING);
    let at = pos2(at.x, title.bottom() + 1.0);
    theme::fit(
        painter,
        at,
        Align2::LEFT_TOP,
        subtitle,
        SUBHEADING,
        area.width() - taken - 24.0,
    );
    let controls = Rect::from_min_max(
        pos2(area.left(), area.top() + 14.0),
        pos2(area.right(), area.top() + 50.0),
    );
    (
        Rect::from_min_max(pos2(area.left(), area.top() + 78.0), area.max),
        controls,
    )
}

/// Spans of time a list can cover.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Span {
    #[default]
    Today,
    Week,
    Month,
    Ever,
}

impl Span {
    pub const ALL: [(Self, &'static str); 4] = [
        (Self::Today, "Today"),
        (Self::Week, "Last 7 days"),
        (Self::Month, "Last 30 days"),
        (Self::Ever, "All time"),
    ];

    pub fn range(self, cx: &Cx<'_>) -> (UnixTime, UnixTime) {
        let days = match self {
            Self::Today => 1,
            Self::Week => 7,
            Self::Month => 30,
            Self::Ever => {
                let since = cx.data.status.as_ref().map_or(0, |s| s.recording_since);
                return (since - 86_400, time::today(&cx.now).1);
            }
        };
        let edges = time::day_edges(&cx.now, days);
        (edges[0], edges[edges.len() - 1])
    }
}

/// How traffic left the PC, in words.
pub fn route(scope: Scope) -> &'static str {
    match scope {
        Scope::Internet => "Internet",
        Scope::Lan => "Local network",
        Scope::Vpn => "VPN",
        Scope::Proxied => "Proxy",
        Scope::Local => "This PC",
    }
}

/// What to call a remote address: its host name or, for traffic handed to a
/// local proxy, the proxy. Where the proxy sends it on to is not visible.
pub fn remote_name(
    cx: &Cx<'_>,
    scope: Scope,
    ip: IpAddr,
    port: Option<u16>,
    host: Option<&String>,
) -> Option<String> {
    if scope != Scope::Proxied || !ip.is_loopback() {
        return host.cloned();
    }
    let proxies = &cx.data.catalog.proxies;
    let proxy = match port {
        Some(port) => proxies
            .iter()
            .find(|p| p.endpoints.iter().any(|e| e.port() == port)),
        None => proxies.first().filter(|_| proxies.len() == 1),
    };
    Some(match proxy {
        Some(proxy) => format!("{} on this PC", cx.data.app_name(proxy.app)),
        None => "Proxy on this PC".into(),
    })
}

/// One column of a table. `weight` shares out the width `min` leaves over.
pub struct Column<K> {
    key: K,
    title: &'static str,
    min: f32,
    weight: f32,
    right: bool,
}

pub struct Table<K> {
    columns: Vec<Column<K>>,
    /// Left and right edge of each column.
    edges: Vec<(f32, f32)>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Sort<K> {
    pub key: K,
    pub descending: bool,
}

impl<K: Copy + PartialEq> Table<K> {
    fn new(columns: Vec<Column<K>>, left: f32, right: f32) -> Self {
        const GUTTER: f32 = 20.0;
        let fixed: f32 =
            columns.iter().map(|c| c.min).sum::<f32>() + GUTTER * (columns.len() - 1) as f32;
        let weights: f32 = columns.iter().map(|c| c.weight).sum::<f32>().max(0.001);
        let spare = (right - left - fixed).max(0.0);
        let mut x = left;
        let edges = columns
            .iter()
            .map(|c| {
                let width = c.min + spare * c.weight / weights;
                let edge = (x, x + width);
                x += width + GUTTER;
                edge
            })
            .collect();
        Self { columns, edges }
    }

    fn cell(&self, key: K, row: Rect) -> Option<Rect> {
        let i = self.columns.iter().position(|c| c.key == key)?;
        let (left, right) = self.edges[i];
        Some(Rect::from_min_max(
            pos2(left, row.top()),
            pos2(right, row.bottom()),
        ))
    }

    fn header(&self, ui: &mut Ui, row: Rect, sort: &mut Sort<K>, text_first: impl Fn(K) -> bool) {
        let line = Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 60, 75, 26));
        ui.painter()
            .hline(row.x_range().shrink(4.0), row.bottom(), line);
        for (column, (left, right)) in self.columns.iter().zip(&self.edges) {
            let cell = Rect::from_min_max(pos2(*left, row.top()), pos2(*right, row.bottom()));
            let id = ui.scope_id().with(("sort", column.title));
            let response = ui.interact(cell.expand2(vec2(6.0, 0.0)), id, Sense::click());
            response.widget_info(|| {
                let name = format!("Sort by {}", column.title);
                egui::WidgetInfo::labeled(egui::Role::Button, true, name)
            });
            let current = sort.key == column.key;
            let color = if current || response.hovered() {
                theme::INK
            } else {
                theme::SOFT
            };
            let face = Face::new(12.5, Weight::Medium, color);
            let arrow = if !current {
                ""
            } else if sort.descending {
                " ↓"
            } else {
                " ↑"
            };
            let label = format!("{}{arrow}", column.title);
            let (at, anchor) = if column.right {
                (cell.right_center(), Align2::RIGHT_CENTER)
            } else {
                (cell.left_center(), Align2::LEFT_CENTER)
            };
            theme::text(ui.painter(), at, anchor, &label, face);
            widgets::focus_ring(ui.painter(), cell, 6.0, &response);
            if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                *sort = Sort {
                    key: column.key,
                    descending: if current {
                        !sort.descending
                    } else {
                        !text_first(column.key)
                    },
                };
            }
        }
    }
}

/// Text that copies itself when clicked.
fn copyable(
    ui: &mut Ui,
    at: egui::Pos2,
    text: &str,
    face: Face,
    width: f32,
    cx: &mut Cx<'_>,
    id: impl std::hash::Hash + std::fmt::Debug,
) -> Response {
    let galley = theme::line(ui.painter(), text, face, width);
    let rect = Align2::LEFT_CENTER.anchor_size(at, galley.size());
    let id = ui.scope_id().with(("copy", egui::Id::unique(id)));
    let response = ui.interact(rect.expand2(vec2(3.0, 2.0)), id, Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Copy {text}"))
    });
    ui.painter().galley(rect.min, galley, face.color);
    if response.hovered() {
        let line = Stroke::new(1.0, theme::DOWN);
        ui.painter().hline(rect.x_range(), rect.bottom(), line);
    }
    if response.clicked() {
        cx.actions.push(crate::app::Action::Copy(text.to_owned()));
    }
    response
        .on_hover_cursor(CursorIcon::PointingHand)
        .on_hover_text("Click to copy")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn columns_fill_the_width_without_overlap() {
        let column = |key, min, weight| Column {
            key,
            title: "",
            min,
            weight,
            right: false,
        };
        let table = Table::new(
            vec![
                column(0, 100.0, 1.0),
                column(1, 80.0, 0.0),
                column(2, 60.0, 3.0),
            ],
            10.0,
            610.0,
        );
        assert!(table.edges.windows(2).all(|w| w[1].0 >= w[0].1));
        assert!((table.edges[2].1 - 610.0).abs() < 0.01);
        assert_eq!(table.edges[1].1 - table.edges[1].0, 80.0);
    }
}
