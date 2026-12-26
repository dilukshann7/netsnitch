//! Every network, VPN and proxy this PC has used, one of them in detail.

mod detail;

use std::time::Duration;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{
    AppId, Dimension, Filter, Key, NetworkId, NetworkInfo, NetworkKind, Request, Traffic, UnixTime,
};

use super::analytics::names::{Colors, network_icon};
use super::analytics::questions::Keep;
use super::editor::Limits;
use super::{Span, heading};
use crate::app::{Cx, GAP};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::timeframe::Timeframe;
use crate::widgets;
use crate::{answer, format, gpu, time};

const EXPLANATION: &str = "VPN and proxy programs send every byte a second time. NetSnitch counts it once, for the app that asked for it.";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Pick {
    Network(NetworkId),
    Proxy(AppId),
}

#[derive(Default)]
pub struct State {
    pub span: Span,
    /// `None` shows the main connection.
    pub picked: Option<Pick>,
    limits: Option<Limits>,
    all_apps: bool,
    all_addresses: bool,
    colors: Colors,
    usage: Keep,
    addresses: Keep,
    last_used: Keep,
}

impl State {
    fn pick(&mut self, pick: Pick) {
        self.picked = Some(pick);
        self.all_apps = false;
        self.all_addresses = false;
    }
}

fn kind(kind: NetworkKind) -> &'static str {
    match kind {
        NetworkKind::Wifi => "Wi-Fi",
        NetworkKind::Ethernet => "Ethernet",
        NetworkKind::Cellular => "Mobile data",
        NetworkKind::Vpn => "VPN",
        NetworkKind::Virtual => "Virtual network",
        NetworkKind::Loopback => "This PC",
    }
}

/// One line of the list.
struct Entry {
    pick: Pick,
    name: String,
    /// Kind and state.
    about: String,
    connected: bool,
    used: Traffic,
    /// Bytes per second.
    now: (f64, f64),
}

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let (content, controls) = heading(ui.painter(), area, "Networks", EXPLANATION, 142.0);
    let min = pos2(controls.right() - 142.0, controls.top());
    let span = Rect::from_min_size(min, vec2(142.0, 36.0));
    widgets::dropdown(ui, span, "Period", &mut state.span, &Span::ALL);

    let (networks, proxies) = entries(ui, state, cx);
    if networks.is_empty() && proxies.is_empty() {
        widgets::card(ui.painter(), content);
        let body = "Networks appear here when this PC connects to one.";
        let title = "No networks yet";
        return widgets::nothing(ui.painter(), content, Icon::Networks, title, body);
    }
    let known = |pick: &Pick| {
        let mut all = networks.iter().chain(&proxies);
        all.any(|e| e.pick == *pick)
    };
    let picked = state.picked.filter(known);
    let main = networks.first().or(proxies.first()).map(|e| e.pick);
    let Some(shown) = picked.or(main) else { return };

    let width = (content.width() * 0.26).clamp(276.0, 350.0).floor();
    // The detail's cards start a little lower, inside their scroll area.
    let min = content.min + vec2(0.0, 2.0);
    let side = Rect::from_min_max(min, pos2(min.x + width, content.bottom()));
    list(ui, side, shown, &networks, &proxies, state, cx);

    let left = side.right() + GAP;
    let place = Rect::from_min_max(pos2(left, content.top()), content.max);
    let all = networks.iter().chain(&proxies);
    let used = all.filter(|e| e.pick == shown).map(|e| e.used).next();
    // Without any VPN traffic, a difference is only a matter of timing.
    let vpn = |e: &&Entry| matches!(e.pick, Pick::Network(id) if cx.data.is_vpn(id));
    let tunnelled = networks.iter().filter(vpn).any(|e| !e.used.is_zero());
    let whole = used.filter(|_| tunnelled).map(|u| u.total());
    detail::show(ui, place, shown, whole, state, cx);
}

/// Networks, connected ones first and then by when they were last used, and
/// the running proxies.
fn entries(ui: &Ui, state: &mut State, cx: &mut Cx<'_>) -> (Vec<Entry>, Vec<Entry>) {
    let (from, to) = state.span.range(cx);
    let totals = Request::NetworkTotals { from, to };
    let totals = cx.data.get(totals, Duration::from_secs(3));
    let totals = answer!(totals, NetworkTotals).cloned().unwrap_or_default();
    let apps = Request::Totals {
        from,
        to,
        network: None,
    };
    let apps = cx.data.get(apps, Duration::from_secs(3));
    let apps = answer!(apps, Totals).cloned().unwrap_or_default();
    let cal = cx.calendar();
    let ever = Timeframe::Ever.range(&cal);
    let request = Request::Analyze {
        edges: vec![ever.0, ever.1],
        filter: Filter::default(),
        by: Dimension::Network,
        limit: 1000,
        series: 0,
    };
    // This only sorts networks that are away, so it may be a while old.
    let used = state
        .last_used
        .ask(ui, cx, request, Duration::from_secs(600));
    let last_used = |network: &NetworkInfo| -> UnixTime {
        let groups = used.iter().flat_map(|v| &v.shown.analysis().groups);
        let mut own = groups.filter(|g| g.key == Key::Network(Some(network.id)));
        own.next().map_or(network.first_seen, |g| g.last_seen)
    };

    let tick = cx.data.ticks.back();
    let rate = |bytes: Traffic| {
        let interval = tick.map_or(1000, |t| t.interval_ms);
        format::scaled(bytes, interval)
    };
    let mut networks: Vec<_> = cx
        .data
        .catalog
        .networks
        .iter()
        .filter(|n| n.kind != NetworkKind::Loopback)
        .map(|n| {
            let active = cx.data.active(n.id);
            let main = active.is_some_and(|a| a.default_route);
            let last = last_used(n);
            let state = match active {
                Some(_) if main => "main connection".to_owned(),
                Some(_) => "connected".to_owned(),
                None => format!("last used {}", lower_first(&time::friendly(last, &cx.now))),
            };
            let bytes = totals.iter().find(|(id, _)| *id == n.id);
            let bytes = bytes.map_or(Traffic::ZERO, |(_, s)| s.internet + s.vpn);
            let now = tick.and_then(|t| t.networks.iter().find(|(id, _)| *id == n.id));
            let entry = Entry {
                pick: Pick::Network(n.id),
                name: n.name.clone(),
                about: format!("{}, {state}", kind(n.kind)),
                connected: active.is_some(),
                used: bytes,
                now: now.map_or((0.0, 0.0), |(_, t)| rate(*t)),
            };
            (
                (!main, active.is_none(), std::cmp::Reverse(last), n.id),
                entry,
            )
        })
        .collect();
    networks.sort_by_key(|(order, _)| *order);
    let proxies = cx.data.catalog.proxies.iter().map(|p| {
        let bytes = apps.iter().find(|(id, _)| *id == p.app);
        let now = tick.and_then(|t| t.apps.iter().find(|(id, _)| *id == p.app));
        let about = if p.system_proxy {
            "Windows uses it"
        } else {
            "Running"
        };
        Entry {
            pick: Pick::Proxy(p.app),
            name: cx.data.app_name(p.app).to_owned(),
            about: about.into(),
            connected: true,
            used: bytes.map_or(Traffic::ZERO, |(_, s)| s.internet + s.vpn),
            now: now.map_or((0.0, 0.0), |(_, s)| rate(s.internet + s.vpn)),
        }
    });
    let proxies = proxies.collect();
    (networks.into_iter().map(|(_, e)| e).collect(), proxies)
}

/// `Today, 10:00` in the middle of a sentence. Month names keep their capital.
fn lower_first(text: &str) -> String {
    for word in ["Today", "Yesterday", "Just"] {
        if let Some(rest) = text.strip_prefix(word) {
            return word.to_lowercase() + rest;
        }
    }
    text.to_owned()
}

fn list(
    ui: &mut Ui,
    card: Rect,
    shown: Pick,
    networks: &[Entry],
    proxies: &[Entry],
    state: &mut State,
    cx: &mut Cx<'_>,
) {
    widgets::card(ui.painter(), card);
    const ROW: f32 = 60.0;
    let view = card.shrink2(vec2(6.0, 8.0));
    widgets::inside(ui, view, "network-list", |ui| {
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let width = view.width();
            for (title, entries) in [("Networks", networks), ("Local proxies", proxies)] {
                if entries.is_empty() {
                    continue;
                }
                let (head, _) = ui.allocate_exact_size(vec2(width, 34.0), Sense::hover());
                let at = head.left_center() + vec2(12.0, 2.0);
                let face = Face::new(12.5, Weight::Medium, theme::SOFT);
                theme::text(ui.painter(), at, Align2::LEFT_CENTER, title, face);
                for entry in entries {
                    let size = vec2(width, ROW);
                    let (row, response) = ui.allocate_exact_size(size, Sense::click());
                    let chosen = entry.pick == shown;
                    response.widget_info(|| {
                        let name = format!("Show {}", entry.name);
                        egui::WidgetInfo::selected(egui::Role::Row, true, chosen, name)
                    });
                    paint_entry(ui, row, entry, chosen, response.hovered(), cx);
                    widgets::focus_ring(ui.painter(), row.shrink(3.0), 12.0, &response);
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        state.pick(entry.pick);
                    }
                }
            }
        });
    });
}

fn paint_entry(ui: &Ui, row: Rect, entry: &Entry, chosen: bool, lit: bool, cx: &mut Cx<'_>) {
    let painter = ui.painter();
    if chosen || lit {
        let fill = if chosen {
            Color32::from_rgb(0xdc, 0xea, 0xef)
        } else {
            theme::white(0.8)
        };
        let tile = row.shrink2(vec2(2.0, 2.0));
        gpu::panel(painter, tile, 13.0, [fill; 2], Color32::TRANSPARENT);
    }
    let middle = row.center().y;
    let tile = Rect::from_center_size(pos2(row.left() + 30.0, middle), vec2(36.0, 36.0));
    badge(ui, tile, entry.pick, entry.connected, cx);
    let right = row.right() - 12.0;
    let used = format::bytes(entry.used.total());
    let busy = entry.now.0 + entry.now.1 > 0.0;
    let (at, anchor) = if busy {
        (pos2(right, middle - 1.0), Align2::RIGHT_BOTTOM)
    } else {
        (pos2(right, middle), Align2::RIGHT_CENTER)
    };
    let mut edge = theme::text(painter, at, anchor, &used, theme::FIGURE).left();
    if busy {
        let now = format::rate(entry.now.0 + entry.now.1);
        let face = Face {
            size: 12.0,
            weight: Weight::Figures,
            color: theme::DOWN,
        };
        let at = pos2(right, middle + 2.0);
        edge = edge.min(theme::text(painter, at, Align2::RIGHT_TOP, &now, face).left());
    }
    let x = tile.right() + 11.0;
    let room = edge - 10.0 - x;
    let at = pos2(x, middle - 1.0);
    theme::fit(
        painter,
        at,
        Align2::LEFT_BOTTOM,
        &entry.name,
        theme::STRONG,
        room,
    );
    let at = pos2(x, middle + 2.0);
    theme::fit(
        painter,
        at,
        Align2::LEFT_TOP,
        &entry.about,
        theme::SMALL,
        room,
    );
}

/// A network's symbol, filled while it is connected, or a proxy's icon.
fn badge(ui: &Ui, tile: Rect, pick: Pick, connected: bool, cx: &mut Cx<'_>) {
    match pick {
        Pick::Network(id) => {
            let kind = cx.data.network(id).map_or(NetworkKind::Virtual, |n| n.kind);
            let fill = if connected {
                theme::TEAL
            } else {
                theme::white(0.75)
            };
            let radius = tile.width() * 0.31;
            gpu::panel(ui.painter(), tile, radius, [fill; 2], Color32::TRANSPARENT);
            let color = if connected {
                Color32::WHITE
            } else {
                theme::SOFT
            };
            let icon = tile.shrink(tile.width() * 0.25);
            icons::paint(ui.painter(), icon, network_icon(kind), color);
        }
        Pick::Proxy(app) => {
            let app = cx.data.app(app).map(|a| (a.path.clone(), a.name.clone()));
            let (path, name) = app.unwrap_or_default();
            cx.icons.paint(ui.painter(), tile, &path, &name);
        }
    }
}
