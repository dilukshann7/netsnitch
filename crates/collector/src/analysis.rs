//! Answers [`Request::Analyze`](netsnitch_protocol::Request::Analyze).

use std::collections::{HashMap, HashSet};
use std::net::IpAddr;

use netsnitch_protocol::*;
use rusqlite::types::Value;
use rusqlite::{Connection, OptionalExtension, Result, params_from_iter};

use crate::store::{
    bucket_of, ip_bytes, ip_from, scope_code, scope_from, service_code, service_from, traffic,
};

pub struct Query<'a> {
    pub edges: &'a [UnixTime],
    pub filter: &'a Filter,
    pub by: Dimension,
    pub limit: usize,
    pub series: usize,
    /// Members of the group that the filter asks for.
    pub members: Option<&'a [AppId]>,
    pub carriers: &'a HashSet<AppId>,
    pub recording_since: UnixTime,
    pub now: UnixTime,
}

/// [`Key`] without anything on the heap, since one is made for every row.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum RawKey {
    App(AppId),
    /// Index into [`Sites::names`].
    Site(usize),
    Address(IpAddr),
    Network(NetworkId),
    Service(u32),
    Connection(AppId, IpAddr, u32, NetworkId, Scope),
}

struct Tally {
    total: Traffic,
    /// Interval and bytes, ascending, only where there are any.
    series: Vec<(usize, Traffic)>,
    connections: u32,
    first_seen: UnixTime,
    last_seen: UnixTime,
}

pub fn analyze(db: &Connection, query: &Query) -> Result<Analysis> {
    let Query {
        filter,
        by,
        now,
        recording_since,
        ..
    } = *query;
    let start = query.edges.first().copied().unwrap_or(now);
    let recent = start >= now - MINUTE_RETENTION_SECS;
    let detail = recent || by.needs_detail() || filter.needs_detail();
    let step = if recent { 60 } else { BUCKET_SECS };
    let mut edges: Vec<UnixTime> = query
        .edges
        .iter()
        .map(|edge| edge - edge.rem_euclid(step))
        .collect();
    // The end goes up, or "until now" would leave out the latest traffic.
    if let (Some(last), Some(asked)) = (edges.last_mut(), query.edges.last()) {
        *last = asked + (-asked).rem_euclid(step);
    }
    let intervals = edges.len().saturating_sub(1);
    let interval_of = |bucket: UnixTime| edges.partition_point(|&edge| edge <= bucket) - 1;

    let carriage = carriage(db, query, &edges, interval_of)?;
    let mut sites = Sites::default();
    let mut tallies: HashMap<RawKey, Tally> = HashMap::new();
    let mut total = vec![Traffic::ZERO; intervals];

    let (sql, values) = rows_query(&edges, filter, query.members, detail);
    let mut rows = db.prepare_cached(&sql)?;
    let mut rows = rows.query(params_from_iter(values))?;
    while let Some(row) = rows.next()? {
        let bucket: UnixTime = row.get(0)?;
        let app: AppId = row.get(1)?;
        let network: NetworkId = row.get(2)?;
        let scope = scope_from(row.get(3)?);
        let mut bytes = traffic(row, 4)?;
        let interval = interval_of(bucket);
        if scope != Scope::Lan && query.carriers.contains(&app) {
            // Handed from one carrier to the next, which has it as its own.
            if scope == Scope::Proxied {
                continue;
            }
            bytes = carriage[interval].own(bytes);
        }
        let mut connections = 0;
        let (mut first_seen, mut last_seen) = (bucket, (bucket + BUCKET_SECS).min(now));
        let key = if detail {
            let ip = ip_from(row.get_ref(6)?.as_blob()?);
            let service: u32 = row.get(7)?;
            connections = row.get(8)?;
            (first_seen, last_seen) = (row.get(9)?, row.get(10)?);
            if let Some(wanted) = &filter.site
                && sites.name(db, ip)? != wanted
            {
                continue;
            }
            match by {
                Dimension::App => RawKey::App(app),
                Dimension::Network => RawKey::Network(network),
                Dimension::Site => RawKey::Site(sites.index(db, ip)?),
                Dimension::Address => RawKey::Address(ip),
                Dimension::Service => RawKey::Service(service),
                Dimension::Connection => RawKey::Connection(app, ip, service, network, scope),
            }
        } else if by == Dimension::Network {
            RawKey::Network(network)
        } else {
            RawKey::App(app)
        };

        total[interval] += bytes;
        let tally = tallies.entry(key).or_insert_with(|| Tally {
            total: Traffic::ZERO,
            series: Vec::new(),
            connections: 0,
            first_seen,
            last_seen,
        });
        tally.total += bytes;
        tally.connections += connections;
        tally.first_seen = tally.first_seen.min(first_seen);
        tally.last_seen = tally.last_seen.max(last_seen);
        // Rows come in order of time.
        match tally.series.last_mut() {
            Some((last, sum)) if *last == interval => *sum += bytes,
            _ => tally.series.push((interval, bytes)),
        }
    }

    let group_count = tallies.len() as u32;
    let mut tallies: Vec<_> = tallies.into_iter().collect();
    // The later one first among equals, which puts live ones above old ones.
    tallies.sort_unstable_by_key(|(_, tally)| {
        std::cmp::Reverse((tally.total.total(), tally.last_seen, tally.first_seen))
    });
    tallies.truncate(query.limit);
    let mut groups = Vec::with_capacity(tallies.len());
    for (place, (key, tally)) in tallies.into_iter().enumerate() {
        let mut series = Vec::new();
        if place < query.series {
            series = vec![Traffic::ZERO; intervals];
            for (interval, bytes) in tally.series {
                series[interval] = bytes;
            }
        }
        let network = |id: NetworkId| (id != 0).then_some(id);
        let (key, address) = match key {
            RawKey::App(app) => (Key::App(app), None),
            RawKey::Site(index) => (Key::Site(sites.names[index].clone()), None),
            RawKey::Address(ip) => (Key::Address(ip), Some(ip)),
            RawKey::Network(id) => (Key::Network(network(id)), None),
            RawKey::Service(code) => (Key::Service(service_from(code)), None),
            RawKey::Connection(app, ip, code, id, scope) => {
                let (service, network) = (service_from(code), network(id));
                (
                    Key::Connection {
                        app,
                        ip,
                        service,
                        network,
                        scope,
                    },
                    Some(ip),
                )
            }
        };
        groups.push(Group {
            key,
            host: address.map(|ip| host_of(db, ip)).transpose()?.flatten(),
            total: tally.total,
            series,
            connections: tally.connections,
            first_seen: tally.first_seen,
            last_seen: tally.last_seen,
        });
    }
    let kept_since = if detail {
        now - DETAIL_RETENTION_SECS
    } else {
        recording_since
    };
    Ok(Analysis {
        groups,
        group_count,
        total,
        complete_from: kept_since.max(recording_since),
    })
}

/// What carriers moved for others in each interval, whatever the filter: a
/// proxy's own share does not depend on what someone is looking at.
fn carriage(
    db: &Connection,
    query: &Query,
    edges: &[UnixTime],
    interval_of: impl Fn(UnixTime) -> usize,
) -> Result<Vec<Carriage>> {
    let mut carriage = vec![Carriage::default(); edges.len().saturating_sub(1)];
    let (Some(first), Some(last)) = (edges.first(), edges.last()) else {
        return Ok(carriage);
    };
    if query.carriers.is_empty() {
        return Ok(carriage);
    }
    // The small table will do if no interval cuts through its buckets.
    let whole = edges.iter().all(|&edge| edge == bucket_of(edge));
    let table = if whole { "usage" } else { "detail" };
    // Sorted, so that the same carriers find the same prepared statement.
    let mut carriers: Vec<_> = query.carriers.iter().copied().collect();
    carriers.sort_unstable();
    let carriers: Vec<String> = carriers.iter().map(AppId::to_string).collect();
    let [internet, vpn, proxied] = [Scope::Internet, Scope::Vpn, Scope::Proxied].map(scope_code);
    // Only what `Carriage::add` looks at, which leaves out most rows. It sums
    // them itself: grouping here would make SQLite sort the whole timeframe.
    let mut rows = db.prepare_cached(&format!(
        "SELECT bucket, app, scope, down, up FROM {table}
         WHERE bucket >= ?1 AND bucket < ?2 AND scope IN ({vpn},
             CASE WHEN app IN ({}) THEN {internet} ELSE {proxied} END)",
        carriers.join(", ")
    ))?;
    let mut rows = rows.query([first, last])?;
    while let Some(row) = rows.next()? {
        let mut bytes = Scoped::default();
        *bytes.get_mut(scope_from(row.get(2)?)) = traffic(row, 3)?;
        let carrier = query.carriers.contains(&row.get(1)?);
        carriage[interval_of(row.get(0)?)].add(&bytes, carrier);
    }
    Ok(carriage)
}

fn rows_query(
    edges: &[UnixTime],
    filter: &Filter,
    members: Option<&[AppId]>,
    detail: bool,
) -> (String, Vec<Value>) {
    let mut values: Vec<Value> = vec![
        edges.first().copied().unwrap_or(0).into(),
        edges.last().copied().unwrap_or(0).into(),
    ];
    let mut sql = String::from("SELECT bucket, app, network, scope, down, up");
    if detail {
        sql += ", ip, service, connections, first_seen, last_seen FROM detail";
    } else {
        sql += " FROM usage";
    }
    sql += " WHERE bucket >= ?1 AND bucket < ?2";
    let scopes: &[Scope] = match filter.reach {
        Reach::Internet => &[Scope::Internet, Scope::Vpn, Scope::Proxied],
        Reach::Direct => &[Scope::Internet],
        Reach::Vpn => &[Scope::Vpn],
        Reach::Proxied => &[Scope::Proxied],
        Reach::Lan => &[Scope::Lan],
    };
    let codes: Vec<String> = scopes
        .iter()
        .map(|&scope| scope_code(scope).to_string())
        .collect();
    sql += &format!(" AND scope IN ({})", codes.join(", "));
    let mut only = |column: &str, value: Value| {
        values.push(value);
        sql += &format!(" AND {column} = ?{}", values.len());
    };
    if let Some(app) = filter.app {
        only("app", app.into());
    }
    if let Some(network) = filter.network {
        only("network", network.into());
    }
    if let Some(ip) = filter.ip {
        only("ip", ip_bytes(ip).into());
    }
    if let Some(service) = filter.service {
        only("service", service_code(Some(service)).into());
    }
    if let Some(members) = members {
        let ids: Vec<String> = members.iter().map(AppId::to_string).collect();
        sql += &format!(" AND app IN ({})", ids.join(", "));
    }
    sql += " ORDER BY bucket";
    (sql, values)
}

fn host_of(db: &Connection, ip: IpAddr) -> Result<Option<String>> {
    db.prepare_cached("SELECT name FROM hosts WHERE ip = ?1")?
        .query_row([ip_bytes(ip)], |row| row.get(0))
        .optional()
}

/// Remembers which site each address belongs to while a query runs.
#[derive(Default)]
struct Sites {
    names: Vec<String>,
    by_name: HashMap<String, usize>,
    by_address: HashMap<IpAddr, usize>,
}

impl Sites {
    fn index(&mut self, db: &Connection, ip: IpAddr) -> Result<usize> {
        if let Some(&index) = self.by_address.get(&ip) {
            return Ok(index);
        }
        let name = match host_of(db, ip)? {
            Some(host) => site_of(&host).to_owned(),
            None => ip.to_string(),
        };
        let next = self.names.len();
        let index = *self.by_name.entry(name.clone()).or_insert(next);
        if index == next {
            self.names.push(name);
        }
        self.by_address.insert(ip, index);
        Ok(index)
    }

    fn name(&mut self, db: &Connection, ip: IpAddr) -> Result<&str> {
        let index = self.index(db, ip)?;
        Ok(&self.names[index])
    }
}

/// The part of a host name that someone registered. Countries that register
/// below a second level (`example.co.uk`) are told by its usual names, which
/// is close enough without shipping the full public list.
fn site_of(host: &str) -> &str {
    const SECOND_LEVEL: [&str; 11] = [
        "co", "com", "org", "net", "gov", "edu", "ac", "or", "ne", "go", "mil",
    ];
    let dots: Vec<usize> = host.rmatch_indices('.').map(|(at, _)| at).collect();
    let &[last, before, ..] = dots.as_slice() else {
        return host;
    };
    let country = host.len() - last - 1 == 2;
    let below = country && SECOND_LEVEL.contains(&&host[before + 1..last]);
    match (below, dots.get(2)) {
        (false, _) => &host[before + 1..],
        (true, Some(at)) => &host[at + 1..],
        (true, None) => host,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Detail, DetailKey, Pending, Store};

    const NOW: UnixTime = 10_000_000 * 900;
    const BROWSER: AppId = 1;
    const PROXY: AppId = 2;
    const GAME: AppId = 3;
    const HTTPS: Service = Service {
        protocol: Protocol::Tcp,
        port: 443,
        incoming: false,
    };
    const SOCKS: Service = Service {
        protocol: Protocol::Tcp,
        port: 10808,
        incoming: false,
    };

    struct Fixture {
        store: Store,
        carriers: HashSet<AppId>,
    }

    impl Fixture {
        /// The browser goes through the proxy, the game does not. Two bursts,
        /// `ago` seconds back and ten minutes later.
        fn new(ago: i64) -> Self {
            let mut store = Store::in_memory(0);
            let mut pending = Pending::default();
            let mut add = |at, app, network, scope, ip: &str, service, down, up| {
                let bytes = Traffic { down, up };
                let usage = (bucket_of(at), app, network, scope);
                *pending.usage.entry(usage).or_default() += bytes;
                let ip = ip.parse().unwrap();
                let key = DetailKey {
                    minute: at,
                    app,
                    network,
                    scope,
                    ip,
                    service,
                };
                let entry = Detail {
                    bytes,
                    connections: 1,
                    first_seen: at,
                    last_seen: at + 30,
                };
                pending.detail.insert(key, entry);
            };
            for at in [NOW - ago, NOW - ago + 600] {
                add(
                    at,
                    BROWSER,
                    0,
                    Scope::Proxied,
                    "127.0.0.1",
                    SOCKS,
                    1000,
                    100,
                );
                add(
                    at,
                    PROXY,
                    7,
                    Scope::Internet,
                    "203.0.113.9",
                    HTTPS,
                    1050,
                    120,
                );
                add(
                    at,
                    GAME,
                    7,
                    Scope::Internet,
                    "93.184.216.34",
                    HTTPS,
                    500,
                    50,
                );
                add(at, GAME, 8, Scope::Internet, "93.184.216.35", HTTPS, 40, 4);
                add(at, GAME, 7, Scope::Lan, "192.168.1.5", HTTPS, 9000, 9000);
            }
            for (ip, name) in [
                ("93.184.216.34", "cdn.example.com"),
                ("93.184.216.35", "example.com"),
            ] {
                pending
                    .hosts
                    .insert(ip.parse().unwrap(), (name.into(), NOW));
            }
            store.flush(&mut pending).unwrap();
            Self {
                store,
                carriers: [PROXY].into(),
            }
        }

        fn ask(&self, edges: &[UnixTime], filter: Filter, by: Dimension) -> Analysis {
            self.ask_group(edges, filter, None, by)
        }

        fn ask_group(
            &self,
            edges: &[UnixTime],
            filter: Filter,
            members: Option<&[AppId]>,
            by: Dimension,
        ) -> Analysis {
            let query = Query {
                edges,
                filter: &filter,
                by,
                limit: 100,
                series: 100,
                members,
                carriers: &self.carriers,
                recording_since: 0,
                now: NOW,
            };
            let found = analyze(self.store.connection(), &query).unwrap();
            // Whatever is asked, the groups account for all of the total.
            for (at, total) in found.total.iter().enumerate() {
                let sum: Traffic = found.groups.iter().map(|group| group.series[at]).sum();
                assert_eq!(sum, *total);
            }
            for group in &found.groups {
                assert_eq!(group.series.iter().copied().sum::<Traffic>(), group.total);
            }
            found
        }
    }

    fn down(found: &Analysis) -> Vec<(Key, u64)> {
        found
            .groups
            .iter()
            .map(|g| (g.key.clone(), g.total.down))
            .collect()
    }

    const ALL: [UnixTime; 2] = [NOW - 7200, NOW];

    #[test]
    fn proxied_bytes_count_once_in_every_dimension() {
        let fixture = Fixture::new(3600);
        // What left through real adapters: the proxy's and the game's.
        let real = Traffic {
            down: 2 * (1050 + 540),
            up: 2 * (120 + 54),
        };
        for by in [
            Dimension::App,
            Dimension::Site,
            Dimension::Address,
            Dimension::Network,
            Dimension::Service,
            Dimension::Connection,
        ] {
            assert_eq!(
                fixture.ask(&ALL, Filter::default(), by).total,
                [real],
                "{by:?}"
            );
        }
        let apps = fixture.ask(&ALL, Filter::default(), Dimension::App);
        let expected = [
            (Key::App(BROWSER), 2000),
            (Key::App(GAME), 1080),
            (Key::App(PROXY), 100),
        ];
        assert_eq!(down(&apps), expected);
    }

    /// A game's traffic goes into a VPN adapter, from there through tun2socks
    /// to a local proxy, and out through that.
    #[test]
    fn a_vpn_in_front_of_a_proxy_counts_once() {
        const TUNNEL: AppId = 4;
        let mut store = Store::in_memory(0);
        let mut pending = Pending::default();
        let at = NOW - 3600;
        for (app, network, scope, ip, service, down, up) in [
            (GAME, 9, Scope::Vpn, "93.184.216.34", HTTPS, 1000, 100),
            (TUNNEL, 9, Scope::Proxied, "127.0.0.1", SOCKS, 1010, 110),
            (PROXY, 7, Scope::Internet, "203.0.113.9", HTTPS, 1050, 120),
        ] {
            let bytes = Traffic { down, up };
            let usage = (bucket_of(at), app, network, scope);
            pending.usage.insert(usage, bytes);
            let key = DetailKey {
                minute: at,
                app,
                network,
                scope,
                ip: ip.parse().unwrap(),
                service,
            };
            let entry = Detail {
                bytes,
                connections: 1,
                first_seen: at,
                last_seen: at,
            };
            pending.detail.insert(key, entry);
        }
        store.flush(&mut pending).unwrap();
        let fixture = Fixture {
            store,
            carriers: [PROXY, TUNNEL].into(),
        };
        let real = Traffic {
            down: 1050,
            up: 120,
        };
        for by in [Dimension::App, Dimension::Network, Dimension::Connection] {
            let found = fixture.ask(&ALL, Filter::default(), by);
            assert_eq!(found.total, [real], "{by:?}");
        }
        let apps = fixture.ask(&ALL, Filter::default(), Dimension::App);
        let expected = [(Key::App(GAME), 1000), (Key::App(PROXY), 50)];
        assert_eq!(down(&apps), expected);
    }

    #[test]
    fn a_proxy_keeps_its_share_when_filtered() {
        let fixture = Fixture::new(3600);
        let filter = Filter {
            app: Some(PROXY),
            ..Default::default()
        };
        let found = fixture.ask(&ALL, filter, Dimension::Address);
        assert_eq!(
            down(&found),
            [(Key::Address("203.0.113.9".parse().unwrap()), 100)]
        );
    }

    #[test]
    fn a_group_is_the_sum_of_its_members() {
        let fixture = Fixture::new(3600);
        let ask = |members: &[AppId]| {
            let members = Some(members);
            down(&fixture.ask_group(&ALL, Filter::default(), members, Dimension::App))
        };
        let both = [(Key::App(GAME), 1080), (Key::App(PROXY), 100)];
        assert_eq!(ask(&[PROXY, GAME]), both);
        assert!(ask(&[]).is_empty());
    }

    #[test]
    fn the_routes_add_up_to_all_internet_use() {
        let fixture = Fixture::new(3600);
        let total = |reach| {
            let filter = Filter {
                reach,
                ..Default::default()
            };
            fixture.ask(&ALL, filter, Dimension::App).total[0]
        };
        let parts = total(Reach::Direct) + total(Reach::Vpn) + total(Reach::Proxied);
        assert_eq!(parts, total(Reach::Internet));
        assert_eq!(
            total(Reach::Lan),
            Traffic {
                down: 18_000,
                up: 18_000
            }
        );
    }

    #[test]
    fn filters_combine() {
        let fixture = Fixture::new(3600);
        let ask = |filter, by| down(&fixture.ask(&ALL, filter, by));
        let site = Filter {
            site: Some("example.com".into()),
            ..Default::default()
        };
        assert_eq!(ask(site.clone(), Dimension::App), [(Key::App(GAME), 1080)]);
        let both = Filter {
            network: Some(8),
            ..site
        };
        assert_eq!(
            ask(both, Dimension::Site),
            [(Key::Site("example.com".into()), 80)]
        );
        let socks = Filter {
            service: Some(SOCKS),
            ..Default::default()
        };
        assert_eq!(ask(socks, Dimension::App), [(Key::App(BROWSER), 2000)]);
        let none = Filter {
            app: Some(BROWSER),
            network: Some(8),
            ..Default::default()
        };
        assert!(ask(none, Dimension::App).is_empty());
    }

    #[test]
    fn recent_minutes_can_be_told_apart() {
        let fixture = Fixture::new(3600);
        let at = NOW - 3600;
        let edges = [at, at + 60, at + 600, at + 660];
        let found = fixture.ask(&edges, Filter::default(), Dimension::App);
        let totals: Vec<u64> = found.total.iter().map(|t| t.down).collect();
        assert_eq!(totals, [1590, 0, 1590]);
        let browser = &found.groups[0];
        assert_eq!((browser.first_seen, browser.last_seen), (at, at + 630));
        assert_eq!(browser.connections, 2);
    }

    #[test]
    fn a_timeframe_that_ends_inside_a_step_covers_it() {
        let fixture = Fixture::new(3600);
        let at = NOW - 3600;
        for (from, to) in [(at + 20, at + 40), (at - MINUTE_RETENTION_SECS, at + 40)] {
            let found = fixture.ask(&[from, to], Filter::default(), Dimension::App);
            assert!(found.total[0].down >= 1590);
        }
    }

    #[test]
    fn old_totals_come_from_the_long_term_table() {
        let fixture = Fixture::new(DETAIL_RETENTION_SECS + 9000);
        fixture.store.prune(NOW).unwrap();
        let from = NOW - DETAIL_RETENTION_SECS - 9000;
        let edges = [from, from + 900, NOW];
        let apps = fixture.ask(&edges, Filter::default(), Dimension::App);
        assert_eq!((apps.groups.len(), apps.complete_from), (3, 0));
        let sites = fixture.ask(&edges, Filter::default(), Dimension::Site);
        assert!(sites.groups.is_empty());
        assert_eq!(sites.complete_from, NOW - DETAIL_RETENTION_SECS);
    }

    #[test]
    fn sites() {
        assert_eq!(site_of("rr4---sn-x.googlevideo.com"), "googlevideo.com");
        assert_eq!(site_of("example.com"), "example.com");
        assert_eq!(site_of("www.bbc.co.uk"), "bbc.co.uk");
        assert_eq!(site_of("bbc.co.uk"), "bbc.co.uk");
        assert_eq!(site_of("www.example.lk"), "example.lk");
        assert_eq!(site_of("a.b.example.io"), "example.io");
        assert_eq!(site_of("localhost"), "localhost");
    }

    /// A heavy quarter: `cargo test --release -- --ignored --nocapture speed`.
    #[test]
    #[ignore = "measures"]
    fn speed() {
        let store = Store::in_memory(0);
        let db = store.connection();
        db.execute_batch(
            "WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 1499999)
             INSERT OR IGNORE INTO detail SELECT 8992224000 + (i / 174) * 900, i % 37, 1 + i % 2, 0,
                 CAST(printf('%04d', i % 5000) AS BLOB), 262144 + 443, 1000, 100, 1, 0, 0 FROM n;
             INSERT INTO hosts SELECT DISTINCT ip, 'h' || rowid || '.example' || (rowid % 700)
                 || '.com', 0 FROM (SELECT ip, row_number() OVER () AS rowid FROM
                 (SELECT DISTINCT ip FROM detail));",
        )
        .unwrap();
        let rows: i64 = db
            .query_row("SELECT COUNT(*) FROM detail", [], |r| r.get(0))
            .unwrap();
        let start = NOW - DETAIL_RETENTION_SECS;
        let edges: Vec<_> = (0..=90).map(|day| start + day * 86_400).collect();
        for by in [
            Dimension::App,
            Dimension::Site,
            Dimension::Address,
            Dimension::Connection,
        ] {
            for app in [None, Some(5)] {
                let filter = Filter {
                    app,
                    service: Some(HTTPS),
                    ..Default::default()
                };
                let query = Query {
                    edges: &edges,
                    filter: &filter,
                    by,
                    limit: 500,
                    series: 6,
                    members: None,
                    carriers: &[4].into(),
                    recording_since: 0,
                    now: NOW,
                };
                let started = std::time::Instant::now();
                let found = analyze(db, &query).unwrap();
                let (groups, time) = (found.group_count, started.elapsed());
                println!("{rows} rows, {by:?}, app {app:?}: {groups} groups in {time:?}");
            }
        }
    }
}
