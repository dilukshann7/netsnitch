//! What groups are called, which icon they wear and which color they get.

use std::collections::HashMap;
use std::net::IpAddr;

use egui::{Color32, Painter, Rect};
use netsnitch_protocol::{
    AppId, Dimension, Filter, Key, NetworkId, NetworkKind, Reach, Scope, Service,
};

use crate::app::Cx;
use crate::icons::{self, Icon};
use crate::pages::remote_name;
use crate::{ports, theme};

/// Colors for groups in a chart. Chosen by search, not by eye: every pair
/// stays apart in normal and in color-blind vision, from the grey of "Other"
/// too, because any two of them can end up touching in a bar.
const PALETTE: [Color32; 7] = [
    Color32::from_rgb(0x00, 0x74, 0x9c),
    Color32::from_rgb(0xdc, 0x7d, 0x12),
    Color32::from_rgb(0x5f, 0x3d, 0x8e),
    Color32::from_rgb(0x56, 0xae, 0x6c),
    Color32::from_rgb(0x8c, 0x2b, 0x3b),
    Color32::from_rgb(0x85, 0x7f, 0xd7),
    Color32::from_rgb(0x61, 0x71, 0x22),
];
pub const OTHER: Color32 = Color32::from_rgb(0xa9, 0xb4, 0xb9);
/// Traffic nothing more is known about. Paler than "Other", to recede.
const UNRECORDED: Color32 = Color32::from_rgb(0xcf, 0xd7, 0xda);
/// Groups a chart tells apart. Fewer than there are colors, so that a group
/// that drops out and returns usually finds its own color still free.
pub const CHARTED: usize = 5;

/// Whether a group stands for something that was not recorded.
pub fn is_unrecorded(key: &Key) -> bool {
    matches!(key, Key::Network(None) | Key::Service(None))
}

/// Remembers which group has which color for as long as the window is open.
#[derive(Default)]
pub struct Colors(HashMap<Key, usize>);

impl Colors {
    pub fn assign(&mut self, groups: &[Key]) -> Vec<Color32> {
        let mut slots: Vec<Option<usize>> = vec![None; groups.len()];
        let mut taken = [false; PALETTE.len()];
        for (slot, key) in slots.iter_mut().zip(groups) {
            if let Some(own) = self.0.get(key).filter(|own| !taken[**own]) {
                taken[*own] = true;
                *slot = Some(*own);
            }
        }
        let mut colors = Vec::with_capacity(groups.len());
        for (slot, key) in slots.into_iter().zip(groups) {
            if is_unrecorded(key) {
                colors.push(UNRECORDED);
                continue;
            }
            let slot = slot.unwrap_or_else(|| {
                let owners = |slot: usize| self.0.values().filter(|s| **s == slot).count();
                let free = (0..PALETTE.len()).filter(|s| !taken[*s]);
                let slot = free.min_by_key(|s| owners(*s)).unwrap_or(0);
                taken[slot] = true;
                self.0.insert(key.clone(), slot);
                slot
            });
            colors.push(PALETTE[slot]);
        }
        colors
    }
}

pub enum Badge {
    App(AppId),
    Icon(Icon),
}

pub struct Name {
    pub title: String,
    pub sub: String,
    pub badge: Badge,
}

const UNKNOWN: &str = "Not recorded";

pub fn network_icon(kind: NetworkKind) -> Icon {
    match kind {
        NetworkKind::Wifi => Icon::Wifi,
        NetworkKind::Ethernet => Icon::Ethernet,
        NetworkKind::Cellular => Icon::Cellular,
        NetworkKind::Vpn => Icon::Vpn,
        NetworkKind::Virtual | NetworkKind::Loopback => Icon::Networks,
    }
}

/// An address as people know it. Traffic handed to a proxy only shows the
/// proxy, never where it went from there.
fn address(cx: &Cx<'_>, ip: IpAddr, port: Option<u16>, host: Option<&String>) -> (String, String) {
    let scope = if ip.is_loopback() {
        Scope::Proxied
    } else {
        Scope::Internet
    };
    match remote_name(cx, scope, ip, port, host) {
        Some(name) => (name, ip.to_string()),
        None => (ip.to_string(), String::new()),
    }
}

fn site(cx: &Cx<'_>, site: &str) -> (String, String) {
    match site.parse::<IpAddr>() {
        Ok(ip) if ip.is_loopback() => address(cx, ip, None, None),
        Ok(_) => (site.to_owned(), "No name known".into()),
        Err(_) => (site.to_owned(), String::new()),
    }
}

pub fn network(cx: &Cx<'_>, id: Option<NetworkId>) -> (String, String, Icon) {
    match id.map(|id| cx.data.network(id)) {
        Some(Some(n)) => (n.name.clone(), n.adapter.clone(), network_icon(n.kind)),
        Some(None) => ("Unknown network".into(), String::new(), Icon::Networks),
        None => (
            UNKNOWN.into(),
            "Proxy traffic from before the update".into(),
            Icon::Networks,
        ),
    }
}

pub fn service(cx: &Cx<'_>, service: Option<Service>) -> (String, String) {
    let Some(service) = service else {
        return (UNKNOWN.into(), "Traffic from before the update".into());
    };
    let direction = ports::direction(service);
    let detail = format!("{}, {direction}", ports::number(service));
    let mut proxies = cx.data.catalog.proxies.iter().filter(|_| !service.incoming);
    let proxy = proxies.find(|p| p.endpoints.iter().any(|e| e.port() == service.port));
    if let Some(proxy) = proxy {
        return (format!("{} proxy", cx.data.app_name(proxy.app)), detail);
    }
    if ports::usual_name(service).is_none() {
        let direction = if service.incoming {
            "Incoming"
        } else {
            "Outgoing"
        };
        return (ports::number(service), direction.into());
    }
    (ports::title(service), detail)
}

pub fn describe(cx: &Cx<'_>, key: &Key, host: Option<&String>) -> Name {
    let ((title, sub), badge) = match key {
        Key::App(id) => {
            let sub = cx.data.app(*id).map_or_else(String::new, |app| {
                crate::pages::apps::subtitle(app, cx.data.shares_name(app))
            });
            ((cx.data.app_name(*id).to_owned(), sub), Badge::App(*id))
        }
        Key::Site(name) => (site(cx, name), Badge::Icon(Icon::Networks)),
        Key::Address(ip) => (address(cx, *ip, None, host), Badge::Icon(Icon::Networks)),
        Key::Network(id) => {
            let (title, sub, icon) = network(cx, *id);
            ((title, sub), Badge::Icon(icon))
        }
        Key::Service(s) => (service(cx, *s), Badge::Icon(Icon::Connections)),
        Key::Connection {
            app, ip, service, ..
        } => {
            let port = service.map(|s| s.port);
            (address(cx, *ip, port, host), Badge::App(*app))
        }
    };
    Name { title, sub, badge }
}

pub fn paint_badge(cx: &mut Cx<'_>, painter: &Painter, rect: Rect, badge: &Badge) {
    match badge {
        Badge::App(id) => {
            let (path, name) = cx.data.app(*id).map_or_else(
                || (String::new(), "?".into()),
                |a| (a.path.clone(), a.name.clone()),
            );
            cx.icons.paint(painter, rect, &path, &name);
        }
        Badge::Icon(icon) => {
            let radius = (rect.width() * 0.28).round() as u8;
            painter.rect_filled(rect, radius, Color32::from_rgb(0xdf, 0xea, 0xee));
            icons::paint(painter, rect.shrink(rect.width() * 0.2), *icon, theme::TEAL);
        }
    }
}

/// Narrows a filter to one group, or takes that back if it already is.
/// Returns false for groups that stand for something not recorded.
pub fn toggle(filter: &mut Filter, key: &Key) -> bool {
    fn flip<T: PartialEq>(slot: &mut Option<T>, value: T) {
        *slot = (slot.as_ref() != Some(&value)).then_some(value);
    }
    match key {
        Key::App(id) => flip(&mut filter.app, *id),
        Key::Site(site) => flip(&mut filter.site, site.clone()),
        Key::Address(ip) => flip(&mut filter.ip, *ip),
        Key::Network(Some(id)) => flip(&mut filter.network, *id),
        Key::Service(Some(service)) => flip(&mut filter.service, *service),
        Key::Network(None) | Key::Service(None) => return false,
        Key::Connection {
            app,
            ip,
            service,
            network,
            ..
        } => {
            let narrowed = Filter {
                app: Some(*app),
                ip: Some(*ip),
                service: service.or(filter.service),
                network: network.or(filter.network),
                ..filter.clone()
            };
            if *filter == narrowed {
                (filter.app, filter.ip) = (None, None);
                (filter.service, filter.network) = (None, None);
            } else {
                *filter = narrowed;
            }
        }
    }
    true
}

/// Whether a group is what the filter already narrows to.
pub fn is_chosen(filter: &Filter, key: &Key) -> bool {
    match key {
        Key::App(id) => filter.app == Some(*id),
        Key::Site(site) => filter.site.as_ref() == Some(site),
        Key::Address(ip) => filter.ip == Some(*ip),
        Key::Network(id) => id.is_some() && filter.network == *id,
        Key::Service(service) => service.is_some() && filter.service == *service,
        Key::Connection { .. } => false,
    }
}

pub const REACHES: [(Reach, &str); 5] = [
    (Reach::Internet, "All internet"),
    (Reach::Direct, "Direct only"),
    (Reach::Vpn, "Through a VPN"),
    (Reach::Proxied, "Through a proxy"),
    (Reach::Lan, "Local network"),
];

/// What is being counted, as the start of a title.
pub fn subject(reach: Reach) -> &'static str {
    match reach {
        Reach::Internet => "Internet use",
        Reach::Direct => "Direct internet use",
        Reach::Vpn => "Use through a VPN",
        Reach::Proxied => "Use through a proxy",
        Reach::Lan => "Local network use",
    }
}

/// One group, as in "Internet use by app".
pub fn by(dimension: Dimension) -> &'static str {
    match dimension {
        Dimension::App | Dimension::Connection => "app",
        Dimension::Site => "website",
        Dimension::Address => "address",
        Dimension::Network => "network",
        Dimension::Service => "port",
    }
}

/// Takes one part out of a filter.
type Remove = fn(&mut Filter);

/// The active parts of a filter in words, each with how to remove it.
pub fn parts(cx: &Cx<'_>, filter: &Filter) -> Vec<(String, Remove)> {
    let mut out: Vec<(String, Remove)> = Vec::new();
    if filter.reach != Reach::Internet {
        let words = REACHES.iter().find(|(r, _)| *r == filter.reach);
        let words = words.map_or("", |(_, w)| w).to_owned();
        out.push((words, |f| f.reach = Reach::Internet));
    }
    if let Some(group) = filter.group {
        let name = format!("Group {}", cx.data.group_name(group));
        out.push((name, |f| f.group = None));
    }
    if let Some(app) = filter.app {
        out.push((cx.data.app_name(app).to_owned(), |f| f.app = None));
    }
    if let Some(name) = &filter.site {
        out.push((site(cx, name).0, |f| f.site = None));
    }
    if let Some(ip) = filter.ip {
        out.push((address(cx, ip, None, None).0, |f| f.ip = None));
    }
    if let Some(service) = filter.service {
        let name = match ports::usual_name(service) {
            Some(name) => format!("{name} ({})", ports::number(service)),
            None => ports::number(service),
        };
        let name = if service.incoming {
            format!("{name}, incoming")
        } else {
            name
        };
        out.push((name, |f| f.service = None));
    }
    if let Some(id) = filter.network {
        out.push((network(cx, Some(id)).0, |f| f.network = None));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn colors_belong_to_groups_not_to_ranks() {
        let app = Key::App;
        let mut colors = Colors::default();
        let first = colors.assign(&[app(1), app(2), app(3)]);
        let turned = colors.assign(&[app(3), app(1), app(2)]);
        assert_eq!(turned, [first[2], first[0], first[1]]);
        // Two drop out, two arrive, and one comes back.
        let mixed = colors.assign(&[app(4), app(2), app(5)]);
        assert_eq!(mixed[1], first[1]);
        let back = colors.assign(&[app(1), app(4), app(5), app(2)]);
        assert_eq!((back[0], back[3]), (first[0], first[1]));
        for shown in [first, mixed, back] {
            let distinct: std::collections::HashSet<_> = shown.iter().collect();
            assert_eq!(distinct.len(), shown.len());
        }
    }

    #[test]
    fn colors_never_repeat_on_screen() {
        let mut colors = Colors::default();
        for round in 0..50u32 {
            let keys: Vec<_> = (0..CHARTED as u32)
                .map(|i| Key::App(round * 3 % 17 + i))
                .collect();
            let shown = colors.assign(&keys);
            let distinct: std::collections::HashSet<_> = shown.iter().collect();
            assert_eq!(distinct.len(), CHARTED);
        }
    }

    #[test]
    fn choosing_twice_takes_it_back() {
        let mut filter = Filter::default();
        let site = Key::Site("example.com".into());
        assert!(toggle(&mut filter, &Key::App(3)) && toggle(&mut filter, &site));
        assert!(is_chosen(&filter, &Key::App(3)) && is_chosen(&filter, &site));
        assert!(toggle(&mut filter, &Key::App(3)));
        assert_eq!(
            (filter.app, filter.site.as_deref()),
            (None, Some("example.com"))
        );
        assert!(!toggle(&mut filter, &Key::Service(None)));
        assert!(!is_chosen(&filter, &Key::Network(None)));
    }
}
