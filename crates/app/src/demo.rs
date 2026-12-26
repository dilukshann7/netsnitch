//! Generated data for `--demo` and for screenshots. Deterministic: the same
//! moment always produces the same numbers.

mod analyze;

use std::collections::HashMap;
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Arc, Mutex, PoisonError};

use netsnitch_protocol::{
    Access, ActiveNetwork, Allowance, AllowanceState, Analysis, AppGroup, AppGroupId, AppId,
    AppInfo, BUCKET_SECS, Block, Catalog, Connection, ConnectionState, Counted, LimiterState,
    MAX_APP_GROUPS, MAX_BLOCKS, MAX_NAME, MAX_RULES, MIN_LIMIT, NetworkId, NetworkInfo,
    NetworkKind, OnceUsed, Period, Protocol, ProxyInfo, RemoteUsage, Request, Response, Rule,
    RuleKey, Schedule, Scope, Scoped, Status, Subject, TICK_HISTORY, Target, Tick, Traffic,
    UnixTime,
};

use crate::data::Backend;
use crate::policy::{Members, Policy, Verdict, Way, applying};
use crate::schedule::{WEEKDAYS, moment};
use crate::time::{Clock, seconds};
use crate::timeframe::Calendar;
use crate::{allowance, destinations};

struct App {
    path: &'static str,
    name: &'static str,
    service: Option<&'static str>,
    /// Typical bytes per second while busy.
    down: f64,
    up: f64,
    /// How often the app is busy, 0..=1.
    busy: f64,
    route: Scope,
    /// Days since it was first seen.
    age: i64,
    hosts: &'static [(&'static str, [u8; 4])],
}

const MB: f64 = 1024.0 * 1024.0;
const KB: f64 = 1024.0;

const fn app(
    path: &'static str,
    name: &'static str,
    (down, up, busy): (f64, f64, f64),
    route: Scope,
    age: i64,
    hosts: &'static [(&'static str, [u8; 4])],
) -> App {
    App {
        path,
        name,
        service: None,
        down,
        up,
        busy,
        route,
        age,
        hosts,
    }
}

const V2RAY: AppId = 1;
const OPENVPN: AppId = 2;
const WIFI: u32 = 1;
const VPN: u32 = 2;
const OFFICE: u32 = 3;
const GAMES: AppGroupId = 1;
const UPDATES: AppGroupId = 2;

static APPS: [App; 16] = [
    app(
        r"C:\Program Files\v2rayN\bin\xray\v2ray.exe",
        "v2ray",
        (0.0, 0.0, 1.0),
        Scope::Internet,
        41,
        &[("", [203, 0, 113, 24])],
    ),
    app(
        r"C:\Program Files\OpenVPN\bin\openvpn.exe",
        "OpenVPN Daemon",
        (0.0, 0.0, 1.0),
        Scope::Internet,
        38,
        &[("vpn.example.net", [198, 51, 100, 7])],
    ),
    app(
        r"C:\Program Files\Google\Chrome\Application\chrome.exe",
        "Google Chrome",
        (1.9 * MB, 90.0 * KB, 0.62),
        Scope::Proxied,
        41,
        &[
            ("youtube.com", [142, 250, 183, 14]),
            ("github.com", [140, 82, 113, 3]),
            ("fonts.gstatic.com", [142, 250, 67, 3]),
            ("", [104, 18, 32, 47]),
        ],
    ),
    app(
        r"C:\Users\alex\AppData\Roaming\Spotify\Spotify.exe",
        "Spotify",
        (210.0 * KB, 6.0 * KB, 0.45),
        Scope::Internet,
        41,
        &[
            ("audio-fa.scdn.co", [151, 101, 2, 248]),
            ("spclient.wg.spotify.com", [35, 186, 224, 24]),
        ],
    ),
    app(
        r"C:\Program Files (x86)\Steam\steam.exe",
        "Steam",
        (2.4 * MB, 30.0 * KB, 0.22),
        Scope::Internet,
        40,
        &[
            ("cache1-sin1.steamcontent.com", [155, 133, 234, 5]),
            ("cm2-sgp1.cm.steampowered.com", [103, 28, 54, 162]),
        ],
    ),
    app(
        r"C:\Users\alex\AppData\Local\Programs\Microsoft VS Code\Code.exe",
        "Visual Studio Code",
        (60.0 * KB, 24.0 * KB, 0.5),
        Scope::Proxied,
        41,
        &[
            ("marketplace.visualstudio.com", [13, 107, 42, 18]),
            ("vscode.dev", [20, 42, 65, 92]),
        ],
    ),
    app(
        r"C:\Users\alex\AppData\Local\Microsoft\Teams\current\ms-teams.exe",
        "Microsoft Teams",
        (420.0 * KB, 380.0 * KB, 0.22),
        Scope::Vpn,
        38,
        &[
            ("teams.microsoft.com", [52, 113, 194, 132]),
            ("", [52, 114, 14, 87]),
        ],
    ),
    app(
        r"C:\Users\alex\AppData\Local\Discord\app-1.0.9180\Discord.exe",
        "Discord",
        (75.0 * KB, 55.0 * KB, 0.35),
        Scope::Internet,
        36,
        &[("gateway.discord.gg", [162, 159, 130, 234])],
    ),
    App {
        service: Some("wuauserv"),
        ..app(
            r"C:\Windows\System32\svchost.exe",
            "Windows Update",
            (2.8 * MB, 14.0 * KB, 0.05),
            Scope::Internet,
            41,
            &[("tlu.dl.delivery.mp.microsoft.com", [23, 32, 238, 19])],
        )
    },
    App {
        service: Some("DoSvc"),
        ..app(
            r"C:\Windows\System32\svchost.exe",
            "Delivery Optimization",
            (350.0 * KB, 160.0 * KB, 0.08),
            Scope::Internet,
            41,
            &[("geo.prod.do.dsp.mp.microsoft.com", [20, 54, 24, 79])],
        )
    },
    app(
        r"C:\Program Files\Microsoft OneDrive\OneDrive.exe",
        "Microsoft OneDrive",
        (40.0 * KB, 310.0 * KB, 0.18),
        Scope::Internet,
        41,
        &[("skydrive.wns.windows.com", [20, 198, 162, 78])],
    ),
    app(
        r"C:\Program Files\nodejs\node.exe",
        "Node.js JavaScript Runtime",
        (130.0 * KB, 9.0 * KB, 0.12),
        Scope::Proxied,
        33,
        &[("registry.npmjs.org", [104, 16, 24, 34])],
    ),
    app(
        r"C:\Program Files\Hewlett-Packard Development\Enterprise Print Experience\PrintExperienceUpdaterService.exe",
        "HP Enterprise Print Experience Updater Service for Windows (64-bit)",
        (22.0 * KB, 2.0 * KB, 0.06),
        Scope::Internet,
        0,
        &[("ftp.ext.hp.com", [15, 73, 116, 14])],
    ),
    app(
        r"C:\Users\alex\AppData\Local\Programs\signal-desktop\Signal.exe",
        "Signal",
        (18.0 * KB, 12.0 * KB, 0.2),
        Scope::Proxied,
        1,
        &[("chat.signal.org", [76, 223, 92, 165])],
    ),
    app(
        "System",
        "System",
        (9.0 * KB, 5.0 * KB, 0.3),
        Scope::Lan,
        41,
        &[("nas.local", [192, 168, 1, 20])],
    ),
    app(
        r"C:\Program Files\Git\mingw64\libexec\git-core\git-remote-https.exe",
        "Git",
        (900.0 * KB, 40.0 * KB, 0.02),
        Scope::Internet,
        30,
        &[("github.com", [140, 82, 113, 3])],
    ),
];

/// Uniform in 0..1 from two integers.
fn noise(a: u64, b: u64) -> f64 {
    let mut x = a.wrapping_mul(0x9e37_79b9_7f4a_7c15) ^ b.wrapping_mul(0xd1b5_4a32_d192_ed03);
    x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    (x ^ (x >> 31)) as f64 / u64::MAX as f64
}

#[derive(Default)]
struct Groups {
    list: Vec<AppGroup>,
    /// The highest id there ever was, so that a new group never gets an old one.
    last: AppGroupId,
}

/// The rules in effect at some moment, and who they are about.
struct Law {
    rules: Vec<(Target, Rule)>,
    members: Members,
}

#[derive(Clone)]
pub struct Demo {
    clock: Clock,
    zone: jiff::tz::TimeZone,
    pub rules: Vec<(RuleKey, Rule)>,
    /// Shared by all clones, as analyses have a connection of their own.
    groups: Arc<Mutex<Groups>>,
    pub blocks: Vec<Block>,
    pub vpn_only: bool,
    /// What the person said about apps being a VPN or proxy. This only changes
    /// how the window counts them, not what the demo makes up.
    carrier_choices: HashMap<AppId, bool>,
    pub allowances: Vec<(Option<NetworkId>, Allowance)>,
    /// Whether the VPN is connected and the proxy is running.
    pub vpn_up: bool,
    pub proxy_up: bool,
    revision: u64,
    started: UnixTime,
    limiter_error: Option<String>,
    lost: u64,
    /// Ports and connections are recorded from here on, as if the service had
    /// been updated then.
    detailed_since: UnixTime,
    /// Every quarter hour worked out so far, shared by all clones.
    memo: Arc<Mutex<HashMap<UnixTime, [Traffic; APPS.len()]>>>,
}

impl Demo {
    pub fn new(clock: Clock) -> Self {
        let now = clock.now();
        let (started, zone) = (seconds(&now), now.time_zone().clone());
        let limit = |down: u64, up: Option<u64>| Rule {
            down_limit: Some(down * 1024),
            up_limit: up.map(|v| v * 1024),
            access: Access::Unset,
        };
        let block = Rule {
            access: Access::Blocked,
            ..Rule::default()
        };
        let always = |target| RuleKey {
            target,
            schedule: None,
        };
        let app = |id| always(Target::app(id));
        let spotify_at_work = always(Target {
            network: Some(OFFICE),
            ..Target::app(4)
        });
        let group = |id, days, from: u16, to: u16| RuleKey {
            target: Target {
                subject: Subject::Group(id),
                network: None,
            },
            schedule: Some(Schedule {
                days,
                from: from * 60,
                to: to * 60,
            }),
        };
        let rules = vec![
            (app(5), limit(512, Some(128))),
            (app(13), block),
            (spotify_at_work, limit(256, None)),
            (group(GAMES, WEEKDAYS, 9, 17), block),
            (
                group(UPDATES, Schedule::EVERY_DAY, 18, 23),
                limit(1024, None),
            ),
        ];
        let address = |ip: [u8; 4]| destinations::single(IpAddr::from(ip));
        let blocks = vec![
            Block {
                destination: address([198, 51, 100, 77]),
                label: "ads.example.net".into(),
                added: started - 6 * 86_400,
            },
            Block {
                destination: netsnitch_protocol::Destination {
                    ip: None,
                    prefix: 0,
                    protocol: Some(Protocol::Tcp),
                    port: Some(25),
                },
                label: "Sending mail".into(),
                added: started - 2 * 86_400,
            },
        ];
        let monthly = Allowance {
            bytes: 600 << 30,
            counted: Counted::Total,
            period: Period::Month { day: 1 },
            once_used: OnceUsed::Slow {
                down_limit: Some(1 << 20),
                up_limit: Some(256 << 10),
            },
            already_used: 0,
        };
        let demo = Self {
            clock,
            zone,
            rules,
            groups: Arc::default(),
            blocks,
            vpn_only: false,
            carrier_choices: HashMap::new(),
            allowances: vec![(Some(WIFI), monthly)],
            vpn_up: true,
            proxy_up: true,
            revision: 1,
            started,
            limiter_error: None,
            lost: 0,
            detailed_since: started - 5 * 86_400,
            memo: Arc::default(),
        };
        let games = demo.add_group("Games", &[5, 8]);
        let updates = demo.add_group("Updates", &[9, 10, 13]);
        debug_assert_eq!((games, updates), (GAMES, UPDATES));
        demo
    }

    fn lock_groups(&self) -> std::sync::MutexGuard<'_, Groups> {
        self.groups.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn add_group(&self, name: &str, members: &[AppId]) -> AppGroupId {
        let mut groups = self.lock_groups();
        groups.last += 1;
        let id = groups.last;
        groups.list.push(AppGroup {
            id,
            name: name.into(),
            members: members.to_vec(),
        });
        groups.list.sort_by_key(|g| g.name.to_lowercase());
        id
    }

    /// Without any app groups and the rules for them.
    pub fn clear_groups(&mut self) {
        self.lock_groups().list.clear();
        let own = |key: &RuleKey| matches!(key.target.subject, Subject::Group(_));
        self.rules.retain(|(key, _)| !own(key));
    }

    fn law(&self, at: UnixTime) -> Law {
        Law {
            rules: applying(&self.rules, moment(&crate::time::local(at, &self.zone))),
            members: Members::of(&self.catalog()),
        }
    }

    /// The day an update brought ports and connections.
    pub fn just_updated(clock: Clock) -> Self {
        let demo = Self::new(clock);
        Self {
            detailed_since: (demo.started - 3 * 3600) / 60 * 60,
            ..demo
        }
    }

    /// The same data with something wrong, to see how the UI reports it.
    pub fn with_problems(clock: Clock) -> Self {
        Self {
            limiter_error: Some("the WinDivert driver could not be loaded".into()),
            lost: 1843,
            ..Self::new(clock)
        }
    }

    /// On a whole minute, like everything the service records.
    fn since(&self) -> UnixTime {
        (self.started - 41 * 86_400) / 60 * 60
    }

    /// How active the person at the PC is, by local hour.
    fn day_curve(&self, at: UnixTime) -> f64 {
        let local = crate::time::local(at, &self.zone);
        let hour = f64::from(local.hour()) + f64::from(local.minute()) / 60.0;
        let bump = |center: f64, width: f64| (-((hour - center) / width).powi(2)).exp();
        0.03 + 0.7 * bump(10.5, 2.6) + 0.5 * bump(15.0, 2.2) + bump(21.0, 2.0)
    }

    fn bucket(&self, index: usize, at: UnixTime) -> Traffic {
        let app = &APPS[index];
        if at < self.since().max(self.started - app.age * 86_400 - 3 * 3600) {
            return Traffic::ZERO;
        }
        let id = index as u64;
        let slot = (at / BUCKET_SECS) as u64;
        let day = (at / 86_400) as u64;
        let activity = self.day_curve(at) * (0.45 + 1.1 * noise(day, id + 900));
        if noise(slot / 2, id) > app.busy * activity.min(1.4) + 0.04 {
            return Traffic::ZERO;
        }
        let level = activity * (0.15 + 0.85 * noise(slot, id + 77)) * BUCKET_SECS as f64 * 0.35;
        Traffic {
            down: (app.down * level) as u64,
            up: (app.up * level * (0.5 + noise(slot, id + 31))) as u64,
        }
    }

    /// Every app's bytes in one quarter hour, carriers' share not included.
    fn quarter(&self, at: UnixTime) -> [Traffic; APPS.len()] {
        let mut memo = self.memo.lock().unwrap_or_else(PoisonError::into_inner);
        let work = || std::array::from_fn(|index| self.bucket(index, at));
        *memo.entry(at).or_insert_with(work)
    }

    /// The network that carried everything outside the VPN at that time: the
    /// office on some weekdays, home otherwise.
    fn main_network(&self, at: UnixTime) -> u32 {
        let local = crate::time::local(at, &self.zone);
        let office_day = matches!(local.weekday().to_monday_one_offset(), 2 | 4);
        let hours = (9..17).contains(&local.hour());
        let past = at < self.started - 86_400;
        if office_day && hours && past {
            OFFICE
        } else {
            WIFI
        }
    }

    /// Per-app traffic between two moments.
    fn totals(&self, from: UnixTime, to: UnixTime) -> Vec<(AppId, Scoped)> {
        let to = to.min(seconds(&self.clock.now()));
        let mut raw = vec![Traffic::ZERO; APPS.len()];
        let mut at = from.div_euclid(BUCKET_SECS) * BUCKET_SECS;
        while at < to {
            for (sum, bytes) in raw.iter_mut().zip(self.quarter(at)) {
                *sum += bytes;
            }
            at += BUCKET_SECS;
        }
        route(&raw, usual)
    }

    fn rate(&self, index: usize, at: UnixTime) -> Traffic {
        let app = &APPS[index];
        let id = index as u64;
        let (block, phase) = ((at / 14) as u64, at as f64 + index as f64 * 7.3);
        if noise(block, id + 5) > app.busy * 1.25 + 0.05 {
            return Traffic::ZERO;
        }
        let wave = 0.55 + 0.3 * (phase / 6.1).sin() + 0.15 * (phase / 2.3).cos();
        let level =
            wave * (0.75 + 0.5 * noise(at as u64, id + 400)) * (0.3 + noise(block, id + 60));
        Traffic {
            down: (app.down * level) as u64,
            up: (app.up * level) as u64,
        }
    }

    fn is_carrier(&self, app: AppId) -> bool {
        let choice = self.carrier_choices.get(&app).copied();
        choice.unwrap_or(matches!(app, V2RAY | OPENVPN))
    }

    /// How an app gets online with the VPN and the proxy as they are.
    fn way(&self, index: usize) -> Way {
        let app = index as AppId + 1;
        let (scope, network, proxy) = match APPS[index].route {
            Scope::Proxied if self.proxy_up => (Scope::Proxied, WIFI, Some(V2RAY)),
            Scope::Vpn if self.vpn_up => (Scope::Vpn, VPN, None),
            Scope::Lan => (Scope::Lan, WIFI, None),
            _ => (Scope::Internet, WIFI, None),
        };
        Way {
            app,
            carrier: self.is_carrier(app),
            network: Some(network),
            scope,
            proxy,
        }
    }

    /// The share of an app's destinations that is not blocked.
    fn reachable(&self, index: usize) -> f64 {
        let open = |places: &[(&str, [u8; 4])]| {
            let blocked = |ip: [u8; 4]| {
                let hits =
                    |b: &Block| destinations::covers(&b.destination, ip.into(), 443, Protocol::Tcp);
                self.blocks.iter().any(hits)
            };
            let open = places.iter().filter(|(_, ip)| !blocked(*ip)).count();
            open as f64 / places.len().max(1) as f64
        };
        match self.way(index).scope {
            Scope::Proxied => open(APPS[V2RAY as usize - 1].hosts),
            Scope::Vpn => open(APPS[OPENVPN as usize - 1].hosts) * open(APPS[index].hosts),
            _ => open(APPS[index].hosts),
        }
    }

    fn verdict(&self, index: usize, allowances: &[AllowanceState], law: &Law) -> Verdict {
        let policy = Policy {
            rules: &law.rules,
            members: &law.members,
            allowances,
            vpn_only: self.vpn_only,
        };
        let way = self.way(index);
        let own = policy.judge(way);
        if way.scope != Scope::Vpn || own.blocked.is_some() {
            return own;
        }
        // A VPN is only as open as its client.
        let client = policy.judge(self.way(OPENVPN as usize - 1));
        if client.blocked.is_some() {
            client
        } else {
            own
        }
    }

    /// Every app's bytes in one second, with all rules in effect.
    fn live(&self, at: UnixTime, allowances: &[AllowanceState]) -> Vec<(AppId, Scoped)> {
        let mut raw: Vec<_> = (0..APPS.len()).map(|i| self.rate(i, at)).collect();
        let law = self.law(at);
        let verdicts: Vec<_> = (0..APPS.len())
            .map(|i| self.verdict(i, allowances, &law))
            .collect();
        for (index, bytes) in raw.iter_mut().enumerate() {
            let open = match verdicts[index].blocked {
                Some(_) => 0.0,
                None => self.reachable(index),
            };
            *bytes = scale(*bytes, open, open);
        }
        // Each limit is shared by everything it covers.
        let mut causes: Vec<_> = verdicts.iter().flat_map(|v| &v.limits).collect();
        causes.sort_by_key(|l| format!("{:?}", l.cause));
        causes.dedup();
        for limit in causes {
            let mut together = Traffic::ZERO;
            for (index, (bytes, verdict)) in raw.iter().zip(&verdicts).enumerate() {
                if verdict.limits.contains(limit) {
                    // What counts is what leaves the PC, tunnel included.
                    let direct = carrier(self.way(index).scope).is_none();
                    together += if direct { *bytes } else { wrapped(*bytes) };
                }
            }
            let part = |used: u64, limit: Option<u64>| {
                limit.map_or(1.0, |l| (l as f64 / used.max(1) as f64).min(1.0))
            };
            let down = part(together.down, limit.down);
            let up = part(together.up, limit.up);
            for (bytes, verdict) in raw.iter_mut().zip(&verdicts) {
                if verdict.limits.contains(limit) {
                    *bytes = scale(*bytes, down, up);
                }
            }
        }
        let scopes: Vec<_> = (0..APPS.len()).map(|i| self.way(i).scope).collect();
        route(&raw, |index| scopes[index])
    }

    /// Allowances with what was used of them so far.
    fn allowance_states(&self) -> Vec<AllowanceState> {
        let now = self.clock.now();
        let cal = Calendar {
            now: now.clone(),
            first_weekday: jiff::civil::Weekday::Monday,
            since: self.since(),
        };
        let states = self.allowances.iter().map(|(network, allowance)| {
            let (period_start, period_end) = allowance::bounds(allowance.period, &cal);
            let rows = self.network_totals(period_start, seconds(&now));
            let rows = rows
                .iter()
                .filter(|(id, _)| network.is_none_or(|n| n == *id));
            let used: Traffic = rows
                .map(|(_, s)| {
                    if network.is_none() {
                        s.internet
                    } else {
                        s.internet + s.vpn
                    }
                })
                .sum();
            let used = match allowance.counted {
                Counted::Total => used.total(),
                Counted::Download => used.down,
                Counted::Upload => used.up,
            };
            AllowanceState {
                network: *network,
                allowance: *allowance,
                used: used + allowance.already_used,
                period_start,
                period_end,
            }
        });
        states.collect()
    }

    fn network_totals(&self, from: UnixTime, to: UnixTime) -> Vec<(NetworkId, Scoped)> {
        let now = seconds(&self.clock.now());
        let mut rows = [WIFI, VPN, OFFICE].map(|id| (id, Scoped::default()));
        let mut at = from.max(self.since()).div_euclid(BUCKET_SECS) * BUCKET_SECS;
        while at < to.min(now) {
            let main = self.main_network(at);
            for (_, bytes) in route(&self.quarter(at), usual) {
                rows[1].1.vpn += bytes.vpn;
                let row = &mut rows[main as usize - 1].1;
                row.internet += bytes.internet;
                row.lan += bytes.lan;
            }
            at += BUCKET_SECS;
        }
        rows.to_vec()
    }

    fn tick(&self, at: UnixTime, allowances: &[AllowanceState]) -> Tick {
        let apps: Vec<_> = self
            .live(at, allowances)
            .into_iter()
            .filter(|(_, s)| !s.is_zero())
            .collect();
        let mut total = Scoped::default();
        apps.iter().for_each(|(_, s)| total += *s);
        let seq = (at - self.started + TICK_HISTORY as i64) as u64;
        let networks = vec![(WIFI, total.internet + total.lan), (VPN, total.vpn)];
        Tick {
            seq,
            time: at,
            interval_ms: 1000,
            total,
            apps,
            networks,
        }
    }

    fn catalog(&self) -> Catalog {
        let apps = APPS
            .iter()
            .enumerate()
            .map(|(i, a)| AppInfo {
                id: i as AppId + 1,
                path: a.path.into(),
                name: a.name.into(),
                service: a.service.map(Into::into),
                first_seen: self.started - a.age * 86_400 - 2 * 3600 - i as i64 * 600,
                carrier: self.is_carrier(i as AppId + 1),
                carrier_choice: self.carrier_choices.get(&(i as AppId + 1)).copied(),
                can_block: a.service.is_none() && a.path.contains('\\'),
            })
            .collect();
        let network = |id, name: &str, adapter: &str, kind, days: i64| NetworkInfo {
            id,
            name: name.into(),
            adapter: adapter.into(),
            kind,
            first_seen: self.started - days * 86_400,
        };
        let v4 = |a, b, c, d| IpAddr::V4(Ipv4Addr::new(a, b, c, d));
        let active = vec![
            ActiveNetwork {
                id: WIFI,
                description: "Killer(R) Wi-Fi 6 AX1650i 160MHz Wireless Network Adapter (201NGW)"
                    .into(),
                addresses: vec![
                    v4(192, 168, 1, 34),
                    "fe80::1c2b:9af:fe21:77aa".parse().unwrap(),
                ],
                gateways: vec![v4(192, 168, 1, 1)],
                dns: vec![v4(1, 1, 1, 1), v4(8, 8, 8, 8)],
                link_bps: 1_201_000_000,
                default_route: true,
            },
            ActiveNetwork {
                id: VPN,
                description: "TAP-Windows Adapter V9".into(),
                addresses: vec![v4(10, 8, 0, 6)],
                gateways: vec![],
                dns: vec![v4(10, 8, 0, 1)],
                link_bps: 100_000_000,
                default_route: false,
            },
        ];
        let proxy = ProxyInfo {
            app: V2RAY,
            endpoints: vec![
                SocketAddr::from(([127, 0, 0, 1], 10808)),
                SocketAddr::from(([127, 0, 0, 1], 10809)),
            ],
            system_proxy: true,
        };
        Catalog {
            apps,
            networks: vec![
                network(WIFI, "Home-5G", "Wi-Fi", NetworkKind::Wifi, 41),
                network(VPN, "Office VPN", "Ethernet 2", NetworkKind::Vpn, 38),
                network(OFFICE, "Office", "Ethernet", NetworkKind::Ethernet, 35),
            ],
            active: active
                .into_iter()
                .filter(|a| a.id != VPN || self.vpn_up)
                .collect(),
            proxies: if self.proxy_up {
                vec![proxy]
            } else {
                Vec::new()
            },
            blocks: self.blocks.clone(),
            vpn_only: self.vpn_only,
            rules: self.rules.clone(),
            groups: self.lock_groups().list.clone(),
        }
    }

    fn connections(&self) -> Vec<Connection> {
        let now = seconds(&self.clock.now());
        let mut out = Vec::new();
        let allowances = self.allowance_states();
        let rates = self.live(now, &allowances);
        let totals = self.totals(now - 3600, now);
        let law = self.law(now);
        for (index, app) in APPS.iter().enumerate() {
            // A blocked app has no connections left.
            if self.verdict(index, &allowances, &law).blocked.is_some() {
                continue;
            }
            let rate = rates[index].1.any_route();
            let way = self.way(index);
            let proxied = way.scope == Scope::Proxied;
            for (n, (host, ip)) in app.hosts.iter().enumerate() {
                let port = 49_700 + (index * 37 + n * 5) as u16;
                let port_of = if proxied { 10808 } else { 443 };
                let to = if proxied { [127, 0, 0, 1] } else { *ip };
                let hits = |b: &Block| {
                    destinations::covers(&b.destination, to.into(), port_of, Protocol::Tcp)
                };
                if self.blocks.iter().any(hits) {
                    continue;
                }
                let local = match way.scope {
                    Scope::Proxied => SocketAddr::from(([127, 0, 0, 1], port)),
                    Scope::Vpn => SocketAddr::from(([10, 8, 0, 6], port)),
                    _ => SocketAddr::from(([192, 168, 1, 34], port)),
                };
                let first = n == 0;
                let total = totals[index].1.any_route();
                out.push(Connection {
                    app: index as AppId + 1,
                    pid: 1200 + index as u32 * 412,
                    protocol: if first && index % 5 == 2 {
                        Protocol::Udp
                    } else {
                        Protocol::Tcp
                    },
                    local,
                    remote: Some(if proxied {
                        SocketAddr::from(([127, 0, 0, 1], 10808))
                    } else {
                        SocketAddr::from((*ip, 443))
                    }),
                    host: (!host.is_empty() && !proxied).then(|| (*host).into()),
                    state: match (first, index % 6) {
                        (true, 2) => ConnectionState::Datagram,
                        (false, 4) => ConnectionState::Closing,
                        _ => ConnectionState::Established,
                    },
                    scope: way.scope,
                    network: match way.scope {
                        Scope::Proxied => None,
                        Scope::Vpn => Some(VPN),
                        _ => Some(WIFI),
                    },
                    bytes: if first {
                        total
                    } else {
                        Traffic {
                            down: 48_213,
                            up: 9_120,
                        }
                    },
                    rate: if first { rate } else { Traffic::ZERO },
                });
            }
        }
        for (app, port) in [(V2RAY, 10808), (V2RAY, 10809), (15, 445)] {
            out.push(Connection {
                app,
                pid: 1200,
                protocol: Protocol::Tcp,
                local: SocketAddr::from(([127, 0, 0, 1], port)),
                remote: None,
                host: None,
                state: ConnectionState::Listening,
                scope: Scope::Local,
                network: None,
                bytes: Traffic::ZERO,
                rate: Traffic::ZERO,
            });
        }
        out
    }

    fn remotes(&self, from: UnixTime, to: UnixTime, app: Option<AppId>) -> Vec<RemoteUsage> {
        let totals = self.totals(from, to);
        let mut out = Vec::new();
        for (id, bytes) in totals {
            if app.is_some_and(|a| a != id) {
                continue;
            }
            let proxied = APPS[id as usize - 1].route == Scope::Proxied;
            // All that is visible of proxied traffic is the way to the proxy.
            let hosts = if proxied {
                &[("", [127, 0, 0, 1])]
            } else {
                APPS[id as usize - 1].hosts
            };
            let sum = bytes.any_route() + bytes.lan;
            for (n, (host, ip)) in hosts.iter().enumerate() {
                let part = |v: u64| (v as f64 * 0.62 * 0.38f64.powi(n as i32)) as u64;
                out.push(RemoteUsage {
                    app: id,
                    ip: IpAddr::from(*ip),
                    host: (!host.is_empty()).then(|| (*host).into()),
                    scope: APPS[id as usize - 1].route,
                    traffic: Traffic {
                        down: part(sum.down),
                        up: part(sum.up),
                    },
                    last_seen: to.min(seconds(&self.clock.now())) - n as i64 * 4000,
                });
            }
        }
        out.sort_by_key(|r| std::cmp::Reverse(r.traffic.total()));
        out
    }
}

fn scale(bytes: Traffic, down: f64, up: f64) -> Traffic {
    Traffic {
        down: (bytes.down as f64 * down) as u64,
        up: (bytes.up as f64 * up) as u64,
    }
}

/// The route an app has always taken, for everything in the past.
fn usual(index: usize) -> Scope {
    APPS[index].route
}

/// Files each app's bytes under its route and gives the carriers their share.
fn route(raw: &[Traffic], scope: impl Fn(usize) -> Scope) -> Vec<(AppId, Scoped)> {
    let mut rows: Vec<_> = (0..raw.len())
        .map(|i| (i as AppId + 1, Scoped::default()))
        .collect();
    for (index, bytes) in raw.iter().enumerate() {
        *rows[index].1.get_mut(scope(index)) += *bytes;
        if let Some(carrier) = carrier(scope(index)) {
            rows[carrier as usize - 1].1.internet += wrapped(*bytes);
        }
    }
    rows
}

/// The app that takes traffic of this kind to the internet for others.
fn carrier(scope: Scope) -> Option<AppId> {
    match scope {
        Scope::Proxied => Some(V2RAY),
        Scope::Vpn => Some(OPENVPN),
        _ => None,
    }
}

/// Bytes as a VPN or proxy sends them on, with its own overhead.
fn wrapped(bytes: Traffic) -> Traffic {
    let overhead = |v: u64| v + v / 28;
    Traffic {
        down: overhead(bytes.down),
        up: overhead(bytes.up),
    }
}

impl Backend for Demo {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        let now = seconds(&self.clock.now());
        Ok(match request {
            Request::Hello { version } => Response::Hello { version: *version },
            Request::Live { after } => {
                let newest = (now - self.started) as u64 + TICK_HISTORY as u64;
                let first = (after + 1).max(newest.saturating_sub(TICK_HISTORY as u64 - 1));
                let allowances = self.allowance_states();
                let time = |seq: u64| self.started + seq as i64 - TICK_HISTORY as i64;
                let ticks = (first..=newest)
                    .map(|seq| self.tick(time(seq), &allowances))
                    .collect();
                let status = Status {
                    service_version: env!("CARGO_PKG_VERSION").into(),
                    recording_since: self.since(),
                    lost_events: self.lost,
                    limiter: self.limiter(&allowances),
                    block_error: None,
                    allowances,
                    capture_error: None,
                    catalog_revision: self.revision,
                };
                Response::Live { ticks, status }
            }
            Request::Catalog => Response::Catalog(self.catalog()),
            Request::Connections => Response::Connections(self.connections()),
            Request::Totals { from, to, .. } => {
                let mut rows = self.totals(*from, *to);
                rows.retain(|(_, s)| !s.is_zero());
                Response::Totals(rows)
            }
            Request::NetworkTotals { from, to } => {
                Response::NetworkTotals(self.network_totals(*from, *to))
            }
            Request::Series { edges, app, .. } => Response::Series(
                edges
                    .windows(2)
                    .map(|span| {
                        let mut sum = Scoped::default();
                        for (id, bytes) in self.totals(span[0], span[1]) {
                            if app.is_none_or(|a| a == id) {
                                sum += bytes;
                            }
                        }
                        sum
                    })
                    .collect(),
            ),
            Request::Remotes {
                from,
                to,
                app,
                limit,
            } => {
                let mut rows = self.remotes(*from, *to, *app);
                rows.truncate(*limit as usize);
                Response::Remotes(rows)
            }
            Request::Analyze {
                edges,
                filter,
                by,
                limit,
                series,
            } => {
                if let Some(id) = filter.group {
                    self.group(id)?;
                }
                Response::Analysis(self.analyze(edges, filter, *by, *limit, *series))
            }
            Request::SetRule {
                key,
                rule,
                replaces,
            } => {
                if !rule.is_empty() {
                    self.check(*key, *rule)?;
                }
                self.rules
                    .retain(|(own, _)| own != key && Some(*own) != *replaces);
                if !rule.is_empty() {
                    self.rules.push((*key, *rule));
                }
                self.changed()
            }
            Request::SaveGroup { id, name, members } => {
                let saved = self.save_group(*id, name, members)?;
                self.changed();
                Response::Group(saved)
            }
            Request::RemoveGroup(id) => {
                self.lock_groups().list.retain(|g| g.id != *id);
                let own = Subject::Group(*id);
                self.rules.retain(|(key, _)| key.target.subject != own);
                self.changed()
            }
            Request::AddBlock { destination, label } => {
                let old = self
                    .blocks
                    .iter_mut()
                    .find(|b| b.destination == *destination);
                if let Some(old) = old {
                    old.label.clone_from(label);
                } else if self.blocks.len() >= MAX_BLOCKS {
                    return Err(io::Error::other("there are too many blocks already"));
                } else {
                    self.blocks.push(Block {
                        destination: *destination,
                        label: label.clone(),
                        added: now,
                    });
                }
                self.changed()
            }
            Request::RemoveBlock { destination } => {
                self.blocks.retain(|b| b.destination != *destination);
                self.changed()
            }
            Request::SetVpnOnly(on) => {
                self.vpn_only = *on;
                self.changed()
            }
            Request::SetCarrier { app, carrier } => {
                if !(1..=APPS.len() as AppId).contains(app) {
                    return Err(refused("no such app"));
                }
                match carrier {
                    Some(carrier) => self.carrier_choices.insert(*app, *carrier),
                    None => self.carrier_choices.remove(app),
                };
                self.changed()
            }
            Request::SetAllowance { network, allowance } => {
                self.allowances.retain(|(own, _)| own != network);
                self.allowances.extend(allowance.map(|a| (*network, a)));
                self.changed()
            }
        })
    }
}

impl Demo {
    fn group(&self, id: AppGroupId) -> io::Result<AppGroup> {
        let groups = self.lock_groups();
        let group = groups.list.iter().find(|g| g.id == id);
        group.cloned().ok_or_else(|| refused("no such app group"))
    }

    fn members(&self, id: AppGroupId) -> Vec<AppId> {
        self.group(id).map_or_else(|_| Vec::new(), |g| g.members)
    }

    /// Whether the service would take this rule.
    fn check(&self, key: RuleKey, rule: Rule) -> io::Result<()> {
        if let Subject::Group(id) = key.target.subject {
            self.group(id)?;
        }
        if key.schedule.is_some_and(|s| !s.is_valid()) {
            return Err(refused("choose at least one day and times that exist"));
        }
        if key == RuleKey::default() && rule.access == Access::Allowed {
            let text = "there is nothing broader that this could be an exception to";
            return Err(refused(text));
        }
        let limits = [rule.down_limit, rule.up_limit];
        if limits.iter().flatten().any(|l| *l < MIN_LIMIT) {
            return Err(refused("that limit is too low"));
        }
        let known = self.rules.iter().any(|(own, _)| *own == key);
        if self.rules.len() >= MAX_RULES && !known {
            return Err(refused("there are too many rules already"));
        }
        Ok(())
    }

    fn save_group(
        &self,
        id: Option<AppGroupId>,
        name: &str,
        members: &[AppId],
    ) -> io::Result<AppGroupId> {
        if let Some(id) = id {
            self.group(id)?;
        }
        let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
        if name.is_empty() {
            return Err(refused("give the group a name"));
        }
        if name.chars().count() > MAX_NAME {
            return Err(refused("that name is too long"));
        }
        let mut members = members.to_vec();
        members.sort_unstable();
        members.dedup();
        if members
            .iter()
            .any(|app| !(1..=APPS.len() as AppId).contains(app))
        {
            return Err(refused("no such app"));
        }
        let mut groups = self.lock_groups();
        let others = groups.list.iter().filter(|g| Some(g.id) != id);
        if others
            .clone()
            .any(|g| g.name.to_lowercase() == name.to_lowercase())
        {
            return Err(refused(&format!("there already is a group called {name}")));
        }
        let Some(id) = id else {
            if groups.list.len() >= MAX_APP_GROUPS {
                return Err(refused("there are too many groups already"));
            }
            drop(groups);
            return Ok(self.add_group(&name, &members));
        };
        if let Some(group) = groups.list.iter_mut().find(|g| g.id == id) {
            (group.name, group.members) = (name, members);
        }
        groups.list.sort_by_key(|g| g.name.to_lowercase());
        Ok(id)
    }

    fn changed(&mut self) -> Response {
        self.revision += 1;
        Response::Done
    }

    /// The driver is only needed while something has a limit.
    fn limiter(&self, allowances: &[AllowanceState]) -> LimiterState {
        if let Some(error) = &self.limiter_error {
            return LimiterState::Failed(error.clone());
        }
        let slowed = |a: &AllowanceState| {
            a.is_used_up() && matches!(a.allowance.once_used, OnceUsed::Slow { .. })
        };
        let now = moment(&self.clock.now());
        let limited = applying(&self.rules, now)
            .iter()
            .any(|(_, r)| r.has_limit());
        if limited || allowances.iter().any(slowed) {
            LimiterState::Running
        } else {
            LimiterState::Idle
        }
    }
}

fn refused(why: &str) -> io::Error {
    io::Error::other(why.to_owned())
}

/// A service that was installed a moment ago and has seen nothing yet.
pub struct Empty(pub Clock);

impl Backend for Empty {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        let mut demo = Demo::new(self.0.clone());
        demo.rules.clear();
        demo.blocks.clear();
        demo.allowances.clear();
        Ok(match request {
            Request::Live { .. } => {
                let status = match demo.request(request)? {
                    Response::Live { status, .. } => status,
                    _ => unreachable!(),
                };
                let recording_since = seconds(&self.0.now());
                let status = Status {
                    recording_since,
                    limiter: LimiterState::Idle,
                    ..status
                };
                Response::Live {
                    ticks: Vec::new(),
                    status,
                }
            }
            Request::Catalog => Response::Catalog(Catalog::default()),
            Request::Connections => Response::Connections(Vec::new()),
            Request::Totals { .. } => Response::Totals(Vec::new()),
            Request::NetworkTotals { .. } => Response::NetworkTotals(Vec::new()),
            Request::Series { edges, .. } => {
                Response::Series(vec![Scoped::default(); edges.len() - 1])
            }
            Request::Remotes { .. } => Response::Remotes(Vec::new()),
            Request::Analyze { edges, .. } => Response::Analysis(Analysis {
                total: vec![Traffic::ZERO; edges.len() - 1],
                complete_from: edges[0].max(seconds(&self.0.now())),
                ..Analysis::default()
            }),
            _ => Response::Done,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netsnitch_protocol::attribute;

    #[test]
    fn demo_totals_are_not_double_counted() {
        let demo = Demo::new(Clock::Fixed(
            "2026-12-26T14:42[Asia/Colombo]".parse().unwrap(),
        ));
        let now = seconds(&demo.clock.now());
        let rows = demo.totals(now - 86_400, now);
        let machine: Traffic = rows.iter().map(|(_, s)| s.internet).sum();
        let input: Vec<_> = rows.iter().map(|(id, s)| (*s, *id <= OPENVPN)).collect();
        let split: Traffic = attribute(&input).into_iter().sum();
        assert!(machine.down > 100 * 1024 * 1024);
        assert!(machine.down.abs_diff(split.down) <= rows.len() as u64);
    }

    #[test]
    fn live_continues_where_it_left_off() {
        let mut demo = Demo::new(Clock::Fixed(
            "2026-12-26T14:42[Asia/Colombo]".parse().unwrap(),
        ));
        let ticks = |demo: &mut Demo, after| match demo.request(&Request::Live { after }).unwrap() {
            Response::Live { ticks, .. } => ticks,
            _ => unreachable!(),
        };
        let all = ticks(&mut demo, 0);
        assert_eq!(all.len(), TICK_HISTORY);
        assert!(all.windows(2).all(|w| w[1].seq == w[0].seq + 1));
        assert!(ticks(&mut demo, all.last().unwrap().seq).is_empty());
    }
    /// What an app moved in the last minute, tick by tick.
    fn minute(demo: &mut Demo, app: Option<AppId>) -> Vec<Scoped> {
        let Response::Live { ticks, .. } = demo.request(&Request::Live { after: 0 }).unwrap()
        else {
            unreachable!()
        };
        let own = |t: &Tick| match app {
            None => t.total,
            Some(app) => {
                let mut rows = t.apps.iter().filter(|(id, _)| *id == app);
                rows.next().map(|(_, s)| *s).unwrap_or_default()
            }
        };
        ticks.iter().map(own).collect()
    }

    fn online(demo: &mut Demo, app: Option<AppId>) -> bool {
        let rows = minute(demo, app);
        rows.iter()
            .any(|s| !(s.internet + s.vpn + s.proxied).is_zero())
    }

    #[test]
    fn rules_take_effect_in_the_demo() {
        const STEAM: AppId = 5;
        const CHROME: AppId = 3;
        const SPOTIFY: AppId = 4;
        let fresh = || {
            let now = "2026-12-26T14:42[Asia/Colombo]".parse().unwrap();
            Demo::new(Clock::Fixed(now))
        };
        let set = |demo: &mut Demo, target, rule| {
            let schedule = None;
            let request = crate::changes::set_rule(RuleKey { target, schedule }, rule);
            demo.request(&request).unwrap();
        };
        let access = |access| Rule {
            access,
            ..Rule::default()
        };
        let mut demo = fresh();
        for app in [None, Some(STEAM), Some(CHROME), Some(SPOTIFY)] {
            assert!(online(&mut demo, app), "{app:?} is quiet from the start");
        }
        let steam = minute(&mut demo, Some(STEAM));
        assert!(steam.iter().all(|s| s.internet.down <= 512 * 1024));

        set(&mut demo, Target::EVERYTHING, access(Access::Blocked));
        assert!(!online(&mut demo, None));
        set(&mut demo, Target::app(SPOTIFY), access(Access::Allowed));
        assert!(online(&mut demo, Some(SPOTIFY)));
        assert!(!online(&mut demo, Some(STEAM)));

        let limit = Rule {
            down_limit: Some(100 * 1024),
            ..Rule::default()
        };
        set(&mut demo, Target::EVERYTHING, limit);
        let all = minute(&mut demo, None);
        let most = all.iter().map(|s| s.internet.down).max().unwrap();
        assert!(most > 50 * 1024 && most <= 101 * 1024, "{most}");

        let mut demo = fresh();
        demo.request(&Request::SetVpnOnly(true)).unwrap();
        assert!(!online(&mut demo, Some(STEAM)));
        assert!(online(&mut demo, Some(CHROME)), "it goes through v2ray");
        demo.proxy_up = false;
        demo.vpn_up = false;
        assert!(!online(&mut demo, None));

        let mut demo = fresh();
        let remote = |demo: &Demo| {
            let mut all = demo.connections().into_iter();
            all.find_map(|c| c.remote.filter(|r| c.app == STEAM && !r.ip().is_loopback()))
        };
        let ip = remote(&demo).unwrap().ip();
        let block = Request::AddBlock {
            destination: crate::destinations::single(ip),
            label: String::new(),
        };
        demo.request(&block).unwrap();
        let open = demo.connections();
        assert!(open.iter().all(|c| c.remote.is_none_or(|r| r.ip() != ip)));

        let mut demo = fresh();
        let allowance = Allowance {
            bytes: 1 << 30,
            once_used: OnceUsed::Block,
            ..demo.allowances[0].1
        };
        demo.request(&Request::SetAllowance {
            network: Some(WIFI),
            allowance: Some(allowance),
        })
        .unwrap();
        assert!(!online(&mut demo, Some(STEAM)));
    }
}
