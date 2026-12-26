//! The demo's answer to [`Request::Analyze`](netsnitch_protocol::Request),
//! cut from the same quarter hours as every other demo answer.

use std::collections::HashMap;
use std::net::IpAddr;

use netsnitch_protocol::{
    Analysis, AppId, BUCKET_SECS, Dimension, Filter, Group, Key, NetworkId, Protocol, Reach, Scope,
    Service, Traffic, UnixTime,
};

use super::{APPS, Demo, OPENVPN, V2RAY, VPN, noise};
use crate::time::seconds;

/// One stretch of traffic with everything there is to know about it.
struct Atom {
    from: UnixTime,
    to: UnixTime,
    app: AppId,
    ip: IpAddr,
    host: &'static str,
    service: Option<Service>,
    network: Option<NetworkId>,
    scope: Scope,
    bytes: Traffic,
    connections: u32,
}

/// Where a part of an app's traffic goes.
struct Place {
    ip: [u8; 4],
    host: &'static str,
    service: Service,
    /// Out of a thousand.
    part: u64,
}

const fn service(protocol: Protocol, port: u16, incoming: bool) -> Service {
    Service {
        protocol,
        port,
        incoming,
    }
}

const HTTPS: Service = service(Protocol::Tcp, 443, false);
const QUIC: Service = service(Protocol::Udp, 443, false);

fn places(index: usize) -> Vec<Place> {
    let place = |ip, host, service, part| Place {
        ip,
        host,
        service,
        part,
    };
    let app = &APPS[index];
    if app.route == Scope::Proxied {
        let port = service(Protocol::Tcp, 10808, false);
        return vec![place([127, 0, 0, 1], "", port, 1000)];
    }
    match app.name {
        "OpenVPN Daemon" => {
            let port = service(Protocol::Udp, 1194, false);
            return vec![place(app.hosts[0].1, app.hosts[0].0, port, 1000)];
        }
        "Steam" => {
            let play = service(Protocol::Udp, 27017, false);
            let http = service(Protocol::Tcp, 80, false);
            return vec![
                place(app.hosts[0].1, app.hosts[0].0, HTTPS, 700),
                place(
                    [155, 133, 234, 9],
                    "cache4-sin1.steamcontent.com",
                    http,
                    260,
                ),
                place(app.hosts[1].1, app.hosts[1].0, play, 40),
            ];
        }
        "Microsoft Teams" => {
            let calls = service(Protocol::Udp, 3478, false);
            return vec![
                place(app.hosts[1].1, "", calls, 800),
                place(app.hosts[0].1, app.hosts[0].0, HTTPS, 200),
            ];
        }
        "Git" => {
            let ssh = service(Protocol::Tcp, 22, false);
            return vec![
                place(app.hosts[0].1, app.hosts[0].0, HTTPS, 600),
                place([140, 82, 113, 4], "github.com", ssh, 400),
            ];
        }
        "Delivery Optimization" => {
            let peers = service(Protocol::Tcp, 7680, true);
            return vec![
                place(app.hosts[0].1, app.hosts[0].0, HTTPS, 750),
                place([112, 134, 20, 77], "", peers, 250),
            ];
        }
        "System" => {
            let files = service(Protocol::Tcp, 445, false);
            let shared = service(Protocol::Tcp, 445, true);
            return vec![
                place(app.hosts[0].1, app.hosts[0].0, files, 700),
                place([192, 168, 1, 35], "", shared, 300),
            ];
        }
        _ => {}
    }
    let web = if index.is_multiple_of(3) { QUIC } else { HTTPS };
    let rest = 1000 / app.hosts.len() as u64;
    let hosts = app.hosts.iter();
    hosts
        .map(|(host, ip)| place(*ip, host, web, rest))
        .collect()
}

/// `example.com` for `cdn.example.com`, or the address if there is no name.
fn site(host: &str, ip: IpAddr) -> String {
    if host.is_empty() {
        return ip.to_string();
    }
    let labels: Vec<_> = host.split('.').collect();
    labels[labels.len().saturating_sub(2)..].join(".")
}

impl Atom {
    /// `members` are the apps of the filter's group, if it has one.
    fn matches(&self, filter: &Filter, members: Option<&[AppId]>) -> bool {
        let reach = match filter.reach {
            Reach::Internet => matches!(self.scope, Scope::Internet | Scope::Vpn | Scope::Proxied),
            Reach::Direct => self.scope == Scope::Internet,
            Reach::Vpn => self.scope == Scope::Vpn,
            Reach::Proxied => self.scope == Scope::Proxied,
            Reach::Lan => self.scope == Scope::Lan,
        };
        let site = filter.site.as_ref();
        reach
            && filter.app.is_none_or(|a| a == self.app)
            && members.is_none_or(|m| m.contains(&self.app))
            && filter.network.is_none_or(|n| Some(n) == self.network)
            && filter.ip.is_none_or(|ip| ip == self.ip)
            && filter.service.is_none_or(|s| Some(s) == self.service)
            && site.is_none_or(|s| *s == self::site(self.host, self.ip))
    }

    fn key(&self, by: Dimension) -> Key {
        match by {
            Dimension::App => Key::App(self.app),
            Dimension::Site => Key::Site(site(self.host, self.ip)),
            Dimension::Address => Key::Address(self.ip),
            Dimension::Network => Key::Network(self.network),
            Dimension::Service => Key::Service(self.service),
            Dimension::Connection => Key::Connection {
                app: self.app,
                ip: self.ip,
                service: self.service,
                network: self.network,
                scope: self.scope,
            },
        }
    }
}

/// Cuts `whole` into parts by weight. The last part takes what is left over,
/// so nothing gets lost.
fn cut(whole: Traffic, weights: &[u64]) -> Vec<Traffic> {
    let sum = weights.iter().sum::<u64>().max(1);
    let mut left = whole;
    let last = weights.len() - 1;
    let part = |v: u64, weight: u64| (u128::from(v) * u128::from(weight) / u128::from(sum)) as u64;
    weights
        .iter()
        .enumerate()
        .map(|(i, weight)| {
            if i == last {
                return left;
            }
            let piece = Traffic {
                down: part(whole.down, *weight),
                up: part(whole.up, *weight),
            };
            left.down -= piece.down;
            left.up -= piece.up;
            piece
        })
        .collect()
}

impl Demo {
    /// Everything between two moments, by the minute or by the quarter hour.
    fn atoms(&self, from: UnixTime, to: UnixTime, minutes: bool) -> Vec<Atom> {
        let now = seconds(&self.clock.now());
        let mut out = Vec::new();
        let mut start = from.max(self.since()).div_euclid(BUCKET_SECS) * BUCKET_SECS;
        while start < to.min(now) {
            let main = self.main_network(start);
            for (index, bytes) in self.quarter(start).into_iter().enumerate() {
                if bytes.is_zero() {
                    continue;
                }
                let scope = APPS[index].route;
                let detailed = start >= self.detailed_since;
                let network = match scope {
                    Scope::Vpn => Some(VPN),
                    Scope::Proxied => detailed.then_some(main),
                    _ => Some(main),
                };
                self.spread(&mut out, index, (start, minutes), scope, network, bytes);
                let carrier = match scope {
                    Scope::Proxied => V2RAY,
                    Scope::Vpn => OPENVPN,
                    _ => continue,
                };
                // A carrier is left with only what it added.
                let own = Traffic {
                    down: bytes.down / 28,
                    up: bytes.up / 28,
                };
                let carrier = carrier as usize - 1;
                let route = Scope::Internet;
                self.spread(&mut out, carrier, (start, minutes), route, Some(main), own);
            }
            start += BUCKET_SECS;
        }
        out.retain(|a| a.from >= from && a.from < to);
        out
    }

    /// Files one app's quarter hour under the places it went to.
    fn spread(
        &self,
        out: &mut Vec<Atom>,
        index: usize,
        (start, minutes): (UnixTime, bool),
        scope: Scope,
        network: Option<NetworkId>,
        bytes: Traffic,
    ) {
        let now = seconds(&self.clock.now());
        // What the newest quarter hour holds has happened in its first minutes.
        let over = ((now - start) / 60 + 1).clamp(1, BUCKET_SECS / 60);
        let pieces = if minutes { over } else { 1 };
        let length = if minutes { 60 } else { over * 60 };
        let places = places(index);
        let parts: Vec<_> = places.iter().map(|p| p.part).collect();
        for (n, (place, bytes)) in places.iter().zip(cut(bytes, &parts)).enumerate() {
            let seed = (start as u64).wrapping_mul(31) + (index * 8 + n) as u64;
            let weight = |i: i64| 1 + (noise(seed, i as u64) * 100.0) as u64;
            let weights: Vec<_> = (0..pieces).map(weight).collect();
            for (i, bytes) in cut(bytes, &weights).into_iter().enumerate() {
                let from = start + i as i64 * 60;
                let detailed = from >= self.detailed_since;
                let opened = 1 + (noise(seed, 999) * 6.0) as u32;
                out.push(Atom {
                    from,
                    to: (from + length).min(now),
                    app: index as AppId + 1,
                    ip: IpAddr::from(place.ip),
                    host: place.host,
                    service: detailed.then_some(place.service),
                    network,
                    scope,
                    bytes,
                    connections: if detailed && i == 0 { opened } else { 0 },
                });
            }
        }
    }

    pub(super) fn analyze(
        &self,
        edges: &[UnixTime],
        filter: &Filter,
        by: Dimension,
        limit: u32,
        series: u32,
    ) -> Analysis {
        let (from, to) = (edges[0], edges[edges.len() - 1]);
        let minutes = edges.iter().any(|e| e % BUCKET_SECS != 0);
        let mut atoms = self.atoms(from, to, minutes);
        let members = filter.group.map(|id| self.members(id));
        atoms.retain(|a| a.matches(filter, members.as_deref()));

        let interval = |at: UnixTime| edges.partition_point(|e| *e <= at) - 1;
        let mut total = vec![Traffic::ZERO; edges.len() - 1];
        let mut groups: HashMap<Key, Group> = HashMap::new();
        for atom in &atoms {
            total[interval(atom.from)] += atom.bytes;
            let key = atom.key(by);
            let named = matches!(by, Dimension::Address | Dimension::Connection);
            let group = groups.entry(key.clone()).or_insert_with(|| Group {
                key,
                host: (named && !atom.host.is_empty()).then(|| atom.host.into()),
                total: Traffic::ZERO,
                series: Vec::new(),
                connections: 0,
                first_seen: atom.from,
                last_seen: atom.to,
            });
            group.total += atom.bytes;
            group.connections += atom.connections;
            group.first_seen = group.first_seen.min(atom.from);
            group.last_seen = group.last_seen.max(atom.to);
        }
        let group_count = groups.len() as u32;
        let mut groups: Vec<_> = groups.into_values().collect();
        groups.sort_by_cached_key(|g| (std::cmp::Reverse(g.total.total()), format!("{:?}", g.key)));
        groups.truncate(limit as usize);
        let charted: HashMap<Key, usize> = groups
            .iter()
            .take(series as usize)
            .enumerate()
            .map(|(i, g)| (g.key.clone(), i))
            .collect();
        for group in groups.iter_mut().take(series as usize) {
            group.series = vec![Traffic::ZERO; edges.len() - 1];
        }
        for atom in &atoms {
            if let Some(i) = charted.get(&atom.key(by)) {
                groups[*i].series[interval(atom.from)] += atom.bytes;
            }
        }
        Analysis {
            groups,
            group_count,
            total,
            complete_from: from.max(self.since()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::time::Clock;

    const ALL: [Dimension; 6] = [
        Dimension::App,
        Dimension::Site,
        Dimension::Address,
        Dimension::Network,
        Dimension::Service,
        Dimension::Connection,
    ];

    fn demo() -> Demo {
        let now = "2026-12-26T14:42:10[Asia/Colombo]".parse().unwrap();
        Demo::new(Clock::Fixed(now))
    }

    fn sum(traffic: &[Traffic]) -> Traffic {
        traffic.iter().copied().sum()
    }

    #[test]
    fn every_split_adds_up_to_the_same_total() {
        let demo = demo();
        let end = demo.started;
        let from = (end - 3 * 86_400) / 900 * 900;
        let edges: Vec<_> = (0..=72).map(|h| from + h * 3600).collect();
        let whole = sum(&demo
            .analyze(&edges, &Filter::default(), Dimension::App, 1000, 0)
            .total);
        assert!(whole.down > 1 << 30);
        for by in ALL {
            let answer = demo.analyze(&edges, &Filter::default(), by, 1000, 5);
            let groups: Traffic = answer.groups.iter().map(|g| g.total).sum();
            assert_eq!((sum(&answer.total), groups), (whole, whole), "{by:?}");
            for group in &answer.groups[..5.min(answer.groups.len())] {
                assert_eq!(sum(&group.series), group.total, "{by:?}");
            }
        }
    }

    #[test]
    fn minutes_add_up_to_quarter_hours() {
        let demo = demo();
        let end = (demo.started / 60 + 1) * 60;
        let minutes: Vec<_> = (0..=60).map(|m| end - 3600 + m * 60).collect();
        let whole = |edges: &[UnixTime]| {
            let answer = demo.analyze(edges, &Filter::default(), Dimension::App, 1000, 0);
            sum(&answer.total)
        };
        let quarter = minutes.iter().position(|m| m % 900 == 0).unwrap();
        let start = minutes[quarter];
        let fine: Vec<_> = (0..=15).map(|m| start + m * 60).collect();
        let odd = [start, start + 60, start + 900];
        assert_eq!(whole(&fine), whole(&[start, start + 900]));
        assert_eq!(whole(&odd), whole(&[start, start + 900]));
    }

    #[test]
    fn the_three_routes_add_up_to_the_internet() {
        let demo = demo();
        let edges = [(demo.started - 86_400) / 900 * 900, demo.started];
        let reach = |reach| {
            let filter = Filter {
                reach,
                ..Filter::default()
            };
            demo.analyze(&edges, &filter, Dimension::App, 1000, 0).total[0]
        };
        let parts = reach(Reach::Direct) + reach(Reach::Vpn) + reach(Reach::Proxied);
        assert_eq!(parts, reach(Reach::Internet));
        assert!(!reach(Reach::Lan).is_zero());
    }

    #[test]
    fn it_agrees_with_the_other_demo_answers() {
        let demo = demo();
        let from = (demo.started - 86_400) / 900 * 900;
        let edges = [from, demo.started];
        let analysis = demo.analyze(&edges, &Filter::default(), Dimension::App, 1000, 0);
        let machine: Traffic = demo
            .totals(from, demo.started)
            .iter()
            .map(|(_, s)| s.internet)
            .sum();
        // Each quarter hour rounds a carrier's share down by a byte or so.
        assert!(machine.down.abs_diff(analysis.total[0].down) < 10_000);
    }
}
