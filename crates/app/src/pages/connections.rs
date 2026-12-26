//! Open connections, live.

use std::cmp::Ordering;
use std::time::Duration;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{Connection, ConnectionState, Protocol, Request, Scope};

use super::{Column, Sort, Table, copyable, heading, remote_name, route, rules};
use crate::app::{Action, Cx};
use crate::format;
use crate::icons::Icon;
use crate::theme::{self, Face, Weight};
use crate::{answer, gpu, widgets};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    App,
    Remote,
    Local,
    Protocol,
    State,
    Network,
    Down,
    Up,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Show {
    Connected,
    Active,
    Internet,
    Vpn,
    Proxied,
    Lan,
    Listening,
}

const SHOW: [(Show, &str); 7] = [
    (Show::Connected, "All connections"),
    (Show::Active, "Active now"),
    (Show::Internet, "Internet"),
    (Show::Vpn, "Through a VPN"),
    (Show::Proxied, "Through a proxy"),
    (Show::Lan, "Local network"),
    (Show::Listening, "Listening ports"),
];

impl Show {
    fn accepts(self, c: &Connection) -> bool {
        // Without another end it is a port waiting for traffic. Browsers keep
        // dozens of those, which would bury the real connections.
        let waiting = c.remote.is_none();
        match self {
            Self::Listening => waiting,
            _ if waiting => false,
            Self::Connected => true,
            Self::Active => !c.rate.is_zero(),
            Self::Internet => c.scope == Scope::Internet,
            Self::Vpn => c.scope == Scope::Vpn,
            Self::Proxied => c.scope == Scope::Proxied,
            Self::Lan => c.scope == Scope::Lan,
        }
    }
}

pub struct State {
    pub search: String,
    show: Show,
    sort: Sort<Key>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            search: String::new(),
            show: Show::Connected,
            sort: Sort {
                key: Key::App,
                descending: false,
            },
        }
    }
}

fn state_words(state: ConnectionState) -> &'static str {
    match state {
        ConnectionState::Listening => "Listening",
        ConnectionState::Connecting => "Connecting",
        ConnectionState::Established => "Connected",
        ConnectionState::Closing => "Closing",
        ConnectionState::Datagram => "Open",
    }
}

fn protocol_words(protocol: Protocol) -> &'static str {
    match protocol {
        Protocol::Tcp => "TCP",
        Protocol::Udp => "UDP",
    }
}

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let answer = cx
        .data
        .get(Request::Connections, Duration::from_millis(900));
    let all = answer!(answer, Connections);
    let needle = state.search.trim().to_lowercase();
    let mut rows: Vec<&Connection> = all
        .into_iter()
        .flatten()
        .filter(|c| state.show.accepts(c) && matches(c, &needle, cx))
        .collect();
    let open = all
        .into_iter()
        .flatten()
        .filter(|c| Show::Connected.accepts(c))
        .count();
    let apps: std::collections::HashSet<_> = all
        .into_iter()
        .flatten()
        .filter(|c| Show::Connected.accepts(c))
        .map(|c| c.app)
        .collect();
    let sub = format!(
        "{} open by {}",
        format::count(open, "connection", "connections"),
        format::count(apps.len(), "app", "apps")
    );
    let (content, controls) = heading(ui.painter(), area, "Connections", &sub, 418.0);
    let filter = Rect::from_min_size(
        pos2(controls.right() - 172.0, controls.top()),
        vec2(172.0, 36.0),
    );
    widgets::dropdown(ui, filter, "Show", &mut state.show, &SHOW);
    let search = Rect::from_min_size(
        pos2(filter.left() - 10.0 - 236.0, controls.top()),
        vec2(236.0, 36.0),
    );
    let hint = "App, address or port";
    let field = widgets::field(
        ui,
        search,
        "Search connections",
        &mut state.search,
        Some(Icon::Search),
        hint,
    );
    if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
        field.request_focus();
    }

    rows.sort_by(|a, b| order(a, b, state.sort, cx));
    widgets::card(ui.painter(), content);
    let column = |key, title, min, weight, right| Column {
        key,
        title,
        min,
        weight,
        right,
    };
    let wide = content.width() > 1080.0;
    let mut columns = vec![
        column(Key::App, "App", 138.0, 1.2, false),
        column(Key::Remote, "Remote address", 168.0, 2.0, false),
        column(Key::Local, "Local address", 138.0, 0.5, false),
        column(Key::Protocol, "Type", 36.0, 0.0, false),
        column(Key::State, "State", 74.0, 0.0, false),
        column(Key::Network, "Network", 96.0, 0.7, false),
        column(
            Key::Down,
            if wide { "Download" } else { "Speed" },
            82.0,
            0.0,
            true,
        ),
    ];
    if wide {
        columns.push(column(Key::Up, "Upload", 82.0, 0.0, true));
    }
    let table = Table::new(columns, content.left() + 20.0, content.right() - 20.0);
    let head = Rect::from_min_size(content.min + vec2(0.0, 6.0), vec2(content.width(), 36.0));
    table.header(ui, head, &mut state.sort, |k| {
        !matches!(k, Key::Down | Key::Up)
    });
    let body = Rect::from_min_max(
        pos2(content.left(), head.bottom() + 2.0),
        content.max - vec2(0.0, 6.0),
    );
    if rows.is_empty() {
        let (title, text) = if all.is_none() {
            ("Loading…", "")
        } else if !needle.is_empty() {
            (
                "No connection matches your search",
                "Search by app, host name, address or port.",
            )
        } else {
            (
                "Nothing to show",
                "No connection fits this filter right now.",
            )
        };
        return widgets::nothing(ui.painter(), body, Icon::Connections, title, text);
    }
    const ROW: f32 = 48.0;
    widgets::inside(ui, body, "rows", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, ROW, rows.len(), |ui, range| {
                for connection in &rows[range] {
                    let size = vec2(ui.available_width(), ROW);
                    let (area, hover) = ui.allocate_exact_size(size, Sense::hover());
                    if hover.contains_pointer() {
                        let tile = area.shrink2(vec2(8.0, 1.0));
                        gpu::panel(
                            ui.painter(),
                            tile,
                            12.0,
                            [theme::white(0.8); 2],
                            Color32::TRANSPARENT,
                        );
                    }
                    line(ui, area, &table, connection, wide, cx);
                }
            });
    });
}

fn matches(c: &Connection, needle: &str, cx: &Cx<'_>) -> bool {
    needle.is_empty()
        || cx.data.app_name(c.app).to_lowercase().contains(needle)
        || c.host
            .as_ref()
            .is_some_and(|h| h.to_lowercase().contains(needle))
        || c.remote.is_some_and(|r| r.to_string().contains(needle))
        || c.local.to_string().contains(needle)
        || c.pid.to_string() == needle
}

fn order(a: &Connection, b: &Connection, sort: Sort<Key>, cx: &Cx<'_>) -> Ordering {
    let name = |c: &Connection| cx.data.app_name(c.app).to_lowercase();
    let network = |c: &Connection| {
        c.network
            .and_then(|n| cx.data.network(n))
            .map(|n| n.name.clone())
    };
    let order = match sort.key {
        Key::App => name(a).cmp(&name(b)),
        // Named hosts before bare addresses.
        Key::Remote => {
            (a.host.is_none(), &a.host, a.remote).cmp(&(b.host.is_none(), &b.host, b.remote))
        }
        Key::Local => a.local.cmp(&b.local),
        Key::Protocol => protocol_words(a.protocol).cmp(protocol_words(b.protocol)),
        Key::State => state_words(a.state).cmp(state_words(b.state)),
        Key::Network => (network(a), route(a.scope)).cmp(&(network(b), route(b.scope))),
        Key::Down => a.rate.down.cmp(&b.rate.down),
        Key::Up => a.rate.up.cmp(&b.rate.up),
    };
    let order = if sort.descending {
        order.reverse()
    } else {
        order
    };
    // A full tie-break keeps rows still between refreshes.
    order
        .then_with(|| name(a).cmp(&name(b)))
        .then_with(|| (a.pid, a.local, a.remote).cmp(&(b.pid, b.local, b.remote)))
        .then_with(|| protocol_words(a.protocol).cmp(protocol_words(b.protocol)))
}

fn line(ui: &mut Ui, area: Rect, table: &Table<Key>, c: &Connection, wide: bool, cx: &mut Cx<'_>) {
    let middle = area.center().y;
    let small = Face {
        weight: Weight::Figures,
        ..theme::SMALL
    };
    let key = (c.pid, c.local, c.remote, protocol_words(c.protocol));
    if let Some(cell) = table.cell(Key::App, area) {
        let (path, name) = cx.data.app(c.app).map_or_else(
            || (String::new(), "Unknown app".into()),
            |a| (a.path.clone(), a.name.clone()),
        );
        let response = ui.interact(cell, ui.scope_id().with(("open", key)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open {name}"))
        });
        let icon = Rect::from_center_size(pos2(cell.left() + 12.0, middle), vec2(24.0, 24.0));
        cx.icons.paint(ui.painter(), icon, &path, &name);
        let x = icon.right() + 10.0;
        let room = cell.right() - x;
        let face = if response.hovered() {
            theme::STRONG.color(theme::DOWN)
        } else {
            theme::STRONG
        };
        theme::fit(
            ui.painter(),
            pos2(x, middle - 1.0),
            Align2::LEFT_BOTTOM,
            &name,
            face,
            room,
        );
        let pid = format!("Process {}", c.pid);
        theme::fit(
            ui.painter(),
            pos2(x, middle + 2.0),
            Align2::LEFT_TOP,
            &pid,
            theme::SMALL,
            room,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            cx.actions.push(Action::OpenApp(c.app));
        }
    }
    if let Some(mut cell) = table.cell(Key::Remote, area) {
        if let Some(remote) = c.remote {
            let button = pos2(cell.right() - 13.0, middle);
            rules::block_button(ui, button, remote.ip(), c.host.as_deref(), cx);
            cell.max.x -= 30.0;
        }
        let top = pos2(cell.left(), middle - 9.0);
        let below = pos2(cell.left(), middle + 10.0);
        let host = c
            .remote
            .and_then(|r| remote_name(cx, c.scope, r.ip(), Some(r.port()), c.host.as_ref()));
        match (&host, c.remote) {
            (Some(host), Some(remote)) => {
                copyable(ui, top, host, theme::BODY, cell.width(), cx, ("host", key));
                copyable(
                    ui,
                    below,
                    &remote.to_string(),
                    theme::SMALL,
                    cell.width(),
                    cx,
                    ("remote", key),
                );
            }
            (_, Some(remote)) => {
                let at = pos2(cell.left(), middle);
                copyable(
                    ui,
                    at,
                    &remote.to_string(),
                    theme::BODY,
                    cell.width(),
                    cx,
                    ("remote", key),
                );
            }
            (_, None) => {
                let face = theme::BODY.color(theme::FAINT);
                theme::text(
                    ui.painter(),
                    pos2(cell.left(), middle),
                    Align2::LEFT_CENTER,
                    "–",
                    face,
                );
            }
        }
    }
    if let Some(cell) = table.cell(Key::Local, area) {
        let at = pos2(cell.left(), middle);
        copyable(
            ui,
            at,
            &c.local.to_string(),
            small,
            cell.width(),
            cx,
            ("local", key),
        );
    }
    let painter = ui.painter();
    let text = |column, text: &str, face: Face| {
        if let Some(cell) = table.cell(column, area) {
            theme::fit(
                painter,
                pos2(cell.left(), middle),
                Align2::LEFT_CENTER,
                text,
                face,
                cell.width(),
            );
        }
    };
    text(Key::Protocol, protocol_words(c.protocol), theme::SMALL);
    text(Key::State, state_words(c.state), theme::SMALL);
    if let Some(cell) = table.cell(Key::Network, area) {
        let network = c
            .network
            .and_then(|n| cx.data.network(n))
            .map(|n| n.name.as_str());
        let width = cell.width();
        if let Some(network) = network {
            let at = pos2(cell.left(), middle - 1.0);
            theme::fit(
                painter,
                at,
                Align2::LEFT_BOTTOM,
                network,
                theme::BODY,
                width,
            );
            let at = pos2(cell.left(), middle + 2.0);
            theme::fit(
                painter,
                at,
                Align2::LEFT_TOP,
                route(c.scope),
                theme::SMALL,
                width,
            );
        } else {
            let at = pos2(cell.left(), middle);
            theme::fit(
                painter,
                at,
                Align2::LEFT_CENTER,
                route(c.scope),
                theme::BODY,
                width,
            );
        }
    }
    let rate = |column, value: u64| {
        if let Some(cell) = table.cell(column, area) {
            let (words, face) = if value == 0 {
                ("–".to_owned(), theme::FIGURE.color(theme::FAINT))
            } else {
                (format::rate(value as f64), theme::FIGURE)
            };
            theme::text(
                painter,
                cell.right_center(),
                Align2::RIGHT_CENTER,
                &words,
                face,
            );
        }
    };
    if wide {
        rate(Key::Down, c.rate.down);
        rate(Key::Up, c.rate.up);
    } else if let Some(cell) = table.cell(Key::Down, area) {
        // Without room for a second column, both directions share this one.
        if c.rate.is_zero() {
            let face = theme::FIGURE.color(theme::FAINT);
            theme::text(
                painter,
                cell.right_center(),
                Align2::RIGHT_CENTER,
                "–",
                face,
            );
            return;
        }
        let row = |y: f32, arrow: &str, value: u64, anchor| {
            let words = format!("{arrow} {}", format::rate(value as f64));
            theme::text(
                painter,
                pos2(cell.right(), y),
                anchor,
                &words,
                small.color(theme::INK),
            );
        };
        row(middle - 1.0, "↓", c.rate.down, Align2::RIGHT_BOTTOM);
        row(middle + 2.0, "↑", c.rate.up, Align2::RIGHT_TOP);
    }
}
