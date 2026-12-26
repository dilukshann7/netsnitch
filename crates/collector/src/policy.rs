//! Works out what the rules mean, without touching the system.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use jiff::civil::Weekday;
use jiff::{ToSpan, Zoned};
use netsnitch_protocol::*;

/// The program name Windows gives to traffic of its own kernel.
pub const KERNEL: &str = "System";

/// One entry for the filtering platform. All parts that are set have to match,
/// and of all matching gates the one with the highest weight decides.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Gate {
    pub weight: u8,
    pub open: bool,
    /// Path of the program.
    pub app: Option<String>,
    /// LUID of the adapter it goes through.
    pub adapter: Option<u64>,
    pub remote: Option<(IpAddr, u8)>,
    pub protocol: Option<Protocol>,
    pub port: Option<u16>,
    /// Only traffic that stays on this PC.
    pub loopback: bool,
}

impl Gate {
    fn new(weight: u8, open: bool) -> Self {
        Self {
            weight,
            open,
            app: None,
            adapter: None,
            remote: None,
            protocol: None,
            port: None,
            loopback: false,
        }
    }
}

/// A connected adapter, as far as rules care.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Interface {
    pub index: u32,
    pub luid: u64,
    pub network: Option<NetworkId>,
    pub vpn: bool,
}

/// An app that access can be set for.
pub struct Program<'a> {
    pub id: AppId,
    pub path: &'a str,
    pub carrier: bool,
}

// Highest first. Rules for apps and groups cover all of their traffic and so
// sit above the exceptions for the local network; the broad ones sit below.
// An app can be in two groups that disagree. Then the block wins.
const DESTINATION: u8 = 15;
const APP_ON_NETWORK: u8 = 14;
const APP: u8 = 13;
const GROUP_BLOCKED_ON_NETWORK: u8 = 12;
const GROUP_ALLOWED_ON_NETWORK: u8 = 11;
const GROUP_BLOCKED: u8 = 10;
const GROUP_ALLOWED: u8 = 9;
const THIS_PC: u8 = 8;
const LOCAL_NETWORK: u8 = 7;
const NETWORK: u8 = 6;
const THROUGH_VPN: u8 = 5;
const EVERYTHING: u8 = 4;

/// What counts as the local network, and with it broadcast and multicast.
/// The same ranges as [`crate::net::is_private`].
const LOCAL_RANGES: [(IpAddr, u8); 10] = [
    (IpAddr::V4(Ipv4Addr::new(10, 0, 0, 0)), 8),
    (IpAddr::V4(Ipv4Addr::new(172, 16, 0, 0)), 12),
    (IpAddr::V4(Ipv4Addr::new(192, 168, 0, 0)), 16),
    (IpAddr::V4(Ipv4Addr::new(169, 254, 0, 0)), 16),
    (IpAddr::V4(Ipv4Addr::new(100, 64, 0, 0)), 10),
    (IpAddr::V4(Ipv4Addr::new(224, 0, 0, 0)), 4),
    (IpAddr::V4(Ipv4Addr::BROADCAST), 32),
    (IpAddr::V6(Ipv6Addr::new(0xfe80, 0, 0, 0, 0, 0, 0, 0)), 10),
    (IpAddr::V6(Ipv6Addr::new(0xfc00, 0, 0, 0, 0, 0, 0, 0)), 7),
    (IpAddr::V6(Ipv6Addr::new(0xff00, 0, 0, 0, 0, 0, 0, 0)), 8),
];

/// Turns access rules, blocked destinations and VPN-only into gates. Empty if
/// nothing is blocked.
pub fn gates(
    rules: &HashMap<Target, Rule>,
    groups: &[AppGroup],
    vpn_only: bool,
    blocks: &[Destination],
    programs: &[Program],
    interfaces: &[Interface],
) -> Vec<Gate> {
    let mut gates = Vec::new();
    for block in blocks {
        gates.push(Gate {
            remote: block.ip.map(|ip| (ip, block.prefix)),
            protocol: block.protocol,
            port: block.port,
            ..Gate::new(DESTINATION, false)
        });
    }
    for (target, rule) in rules {
        let open = match rule.access {
            Access::Unset => continue,
            Access::Allowed => true,
            Access::Blocked => false,
        };
        let here = target.network.is_some();
        let weight = match target.subject {
            Subject::App(_) if here => APP_ON_NETWORK,
            Subject::App(_) => APP,
            Subject::Group(_) => match (here, open) {
                (true, false) => GROUP_BLOCKED_ON_NETWORK,
                (true, true) => GROUP_ALLOWED_ON_NETWORK,
                (false, false) => GROUP_BLOCKED,
                (false, true) => GROUP_ALLOWED,
            },
            Subject::Everything if here => NETWORK,
            // Opening everything is what happens without a rule.
            Subject::Everything if open => continue,
            Subject::Everything => EVERYTHING,
        };
        let path = |id: &AppId| {
            let program = programs.iter().find(|program| program.id == *id)?;
            Some(Some(program.path.to_owned()))
        };
        // `None` is any program.
        let apps: Vec<Option<String>> = match target.subject {
            Subject::Everything => vec![None],
            Subject::App(id) => path(&id).into_iter().collect(),
            Subject::Group(id) => {
                let group = groups.iter().find(|group| group.id == id);
                let members = group.map(|group| group.members.as_slice());
                members
                    .unwrap_or_default()
                    .iter()
                    .filter_map(path)
                    .collect()
            }
        };
        for app in apps {
            let gate = Gate {
                app,
                ..Gate::new(weight, open)
            };
            let Some(network) = target.network else {
                gates.push(gate);
                continue;
            };
            for interface in interfaces.iter().filter(|i| i.network == Some(network)) {
                gates.push(Gate {
                    adapter: Some(interface.luid),
                    ..gate.clone()
                });
            }
        }
    }

    let blocked = |gate: &Gate| gate.weight == EVERYTHING;
    if vpn_only && !gates.iter().any(blocked) {
        for interface in interfaces.iter().filter(|i| i.vpn) {
            gates.push(Gate {
                adapter: Some(interface.luid),
                ..Gate::new(THROUGH_VPN, true)
            });
        }
        // Some VPNs, WireGuard for one, send from inside the kernel.
        let carriers = programs.iter().filter(|p| p.carrier).map(|p| p.path);
        for path in carriers.chain([KERNEL]) {
            gates.push(Gate {
                app: Some(path.to_owned()),
                ..Gate::new(THROUGH_VPN, true)
            });
        }
        gates.push(Gate::new(EVERYTHING, false));
    }
    if gates.iter().all(|gate| gate.open) {
        return Vec::new();
    }
    gates.push(Gate {
        loopback: true,
        ..Gate::new(THIS_PC, true)
    });
    for range in LOCAL_RANGES {
        gates.push(Gate {
            remote: Some(range),
            ..Gate::new(LOCAL_NETWORK, true)
        });
    }
    gates.sort_by(|a, b| {
        let key = |gate: &Gate| {
            (
                std::cmp::Reverse(gate.weight),
                gate.app.clone(),
                gate.adapter,
            )
        };
        key(a)
            .cmp(&key(b))
            .then_with(|| (a.remote, a.port).cmp(&(b.remote, b.port)))
    });
    gates
}

/// The rules with every used-up allowance worked in.
pub fn effective(
    rules: &HashMap<Target, Rule>,
    allowances: &[AllowanceState],
) -> HashMap<Target, Rule> {
    let mut rules = rules.clone();
    for state in allowances.iter().filter(|state| state.is_used_up()) {
        let target = Target {
            subject: Subject::Everything,
            network: state.network,
        };
        match state.allowance.once_used {
            OnceUsed::Warn => {}
            OnceUsed::Block => rules.entry(target).or_default().access = Access::Blocked,
            OnceUsed::Slow {
                down_limit,
                up_limit,
            } => {
                let rule = rules.entry(target).or_default();
                rule.down_limit = lower(rule.down_limit, down_limit);
                rule.up_limit = lower(rule.up_limit, up_limit);
            }
        }
    }
    rules
}

fn lower(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a.into_iter().chain(b).min()
}

/// Start and end of the period `now` is in.
pub fn period_around(period: Period, now: &Zoned) -> Result<(UnixTime, UnixTime), jiff::Error> {
    let today = now.date();
    let (start, end) = match period {
        Period::Day => (today, today.tomorrow()?),
        Period::Week { starts } => {
            let first = Weekday::from_monday_zero_offset(starts.min(6) as i8)?;
            let back = today.weekday().since(first);
            let start = today.checked_sub(i64::from(back).days())?;
            (start, start.checked_add(1.week())?)
        }
        Period::Month { day } => {
            // Day 31 is the 28th in February, but the 31st again in March.
            let in_month = |first: jiff::civil::Date| {
                let day = (day.clamp(1, 31) as i8).min(first.days_in_month());
                first.with().day(day).build()
            };
            let first = today.first_of_month();
            let this = in_month(first)?;
            if today >= this {
                (this, in_month(first.checked_add(1.month())?)?)
            } else {
                (in_month(first.checked_sub(1.month())?)?, this)
            }
        }
    };
    // Where clocks change at midnight this is the first moment of the day.
    let midnight = |date: jiff::civil::Date| {
        date.to_zoned(now.time_zone().clone())
            .map(|zoned| zoned.timestamp().as_second())
    };
    Ok((midnight(start)?, midnight(end)?))
}

/// Checks a destination and brings it into the one form it is stored in.
pub fn clean_destination(destination: Destination) -> Result<Destination, String> {
    if destination.ip.is_none() && destination.port.is_none() {
        return Err("name an address or a port to block".into());
    }
    if destination.port == Some(0) {
        return Err("ports go from 1 to 65535".into());
    }
    let Some(ip) = destination.ip else {
        return Ok(Destination {
            prefix: 0,
            ..destination
        });
    };
    let mapped = ip.is_ipv6() && ip.to_canonical().is_ipv4();
    let bits = if ip.is_ipv4() { 32 } else { 128 };
    if destination.prefix > bits {
        return Err(format!(
            "a range for this kind of address has at most /{bits}"
        ));
    }
    let prefix = if mapped {
        destination.prefix.saturating_sub(96)
    } else {
        destination.prefix
    };
    let ip = first_of_range(ip.to_canonical(), prefix);
    if prefix == 0 {
        return Err("that is every address, use the switch that blocks all internet".into());
    }
    if ip.is_loopback() || ip.is_unspecified() {
        return Err("that is this PC itself, blocking it would break programs".into());
    }
    Ok(Destination {
        ip: Some(ip),
        prefix,
        ..destination
    })
}

fn first_of_range(ip: IpAddr, prefix: u8) -> IpAddr {
    match ip {
        IpAddr::V4(ip) => {
            let mask = u32::MAX
                .checked_shl(32 - u32::from(prefix.min(32)))
                .unwrap_or(0);
            Ipv4Addr::from_bits(ip.to_bits() & mask).into()
        }
        IpAddr::V6(ip) => {
            let mask = u128::MAX
                .checked_shl(128 - u32::from(prefix.min(128)))
                .unwrap_or(0);
            Ipv6Addr::from_bits(ip.to_bits() & mask).into()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIFI: NetworkId = 1;
    const VPN: NetworkId = 2;
    const CHROME: AppId = 10;
    const STEAM: AppId = 11;
    const V2RAY: AppId = 12;

    const PROGRAMS: [Program; 3] = [
        Program {
            id: CHROME,
            path: r"C:\chrome.exe",
            carrier: false,
        },
        Program {
            id: STEAM,
            path: r"C:\steam.exe",
            carrier: false,
        },
        Program {
            id: V2RAY,
            path: r"C:\v2ray.exe",
            carrier: true,
        },
    ];
    const INTERFACES: [Interface; 2] = [
        Interface {
            index: 5,
            luid: 500,
            network: Some(WIFI),
            vpn: false,
        },
        Interface {
            index: 6,
            luid: 600,
            network: Some(VPN),
            vpn: true,
        },
    ];

    fn rule(access: Access) -> Rule {
        Rule {
            access,
            ..Default::default()
        }
    }

    fn target(app: impl Into<Option<AppId>>, network: impl Into<Option<NetworkId>>) -> Target {
        Target {
            subject: app.into().map_or(Subject::Everything, Subject::App),
            network: network.into(),
        }
    }

    const GAMES: AppGroupId = 1;
    const WORK: AppGroupId = 2;

    fn groups() -> Vec<AppGroup> {
        let group = |id, members| AppGroup {
            id,
            name: String::new(),
            members,
        };
        // Steam is in both.
        vec![group(GAMES, vec![STEAM]), group(WORK, vec![CHROME, STEAM])]
    }

    fn group(id: AppGroupId, network: impl Into<Option<NetworkId>>) -> Target {
        Target {
            subject: Subject::Group(id),
            network: network.into(),
        }
    }

    /// Decides like the filtering platform does.
    fn passes(gates: &[Gate], app: AppId, luid: u64, remote: &str, port: u16) -> bool {
        let path = PROGRAMS.iter().find(|p| p.id == app).unwrap().path;
        let remote: IpAddr = remote.parse().unwrap();
        gates
            .iter()
            .filter(|gate| {
                gate.app.as_deref().is_none_or(|own| own == path)
                    && gate.adapter.is_none_or(|own| own == luid)
                    && gate.port.is_none_or(|own| own == port)
                    && (!gate.loopback || remote.is_loopback())
                    && gate.remote.is_none_or(|(range, prefix)| {
                        range.is_ipv4() == remote.is_ipv4()
                            && first_of_range(remote, prefix) == range
                    })
            })
            .max_by_key(|gate| gate.weight)
            .is_none_or(|gate| gate.open)
    }

    fn web(gates: &[Gate], app: AppId, luid: u64) -> bool {
        passes(gates, app, luid, "93.184.216.34", 443)
    }

    #[test]
    fn the_most_precise_access_wins_in_every_combination() {
        const CHOICES: [Access; 3] = [Access::Unset, Access::Blocked, Access::Allowed];
        let targets = [
            target(None, WIFI),
            target(STEAM, None),
            target(STEAM, WIFI),
            group(GAMES, None),
            group(GAMES, WIFI),
            group(WORK, None),
            group(WORK, WIFI),
        ];
        let groups = groups();
        for everything in [Access::Unset, Access::Blocked] {
            for choice in 0..3usize.pow(targets.len() as u32) {
                let mut rules: HashMap<_, _> = [(Target::EVERYTHING, rule(everything))].into();
                for (place, target) in targets.iter().enumerate() {
                    let access = CHOICES[choice / 3usize.pow(place as u32) % 3];
                    rules.insert(*target, rule(access));
                }
                let expected = |app: AppId, network: NetworkId| {
                    let of: Vec<AppGroupId> = groups
                        .iter()
                        .filter(|group| group.members.contains(&app))
                        .map(|group| group.id)
                        .collect();
                    rules
                        .iter()
                        .filter(|(target, rule)| {
                            target.covers(app, &of, Some(network)) && rule.access != Access::Unset
                        })
                        .max_by_key(|(target, rule)| {
                            (target.precision(), rule.access == Access::Blocked)
                        })
                        .is_none_or(|(_, rule)| rule.access == Access::Allowed)
                };
                let gates = gates(&rules, &groups, false, &[], &PROGRAMS, &INTERFACES);
                for app in [CHROME, STEAM, V2RAY] {
                    for (network, luid) in [(WIFI, 500), (VPN, 600)] {
                        let got = web(&gates, app, luid);
                        assert_eq!(got, expected(app, network), "{app} {network} {rules:?}");
                    }
                }
            }
        }
    }

    #[test]
    fn members_that_cannot_be_blocked_are_left_out() {
        let mut groups = groups();
        groups[0].members.push(999);
        let rules = [(group(GAMES, None), rule(Access::Blocked))].into();
        let gates = gates(&rules, &groups, false, &[], &PROGRAMS, &INTERFACES);
        assert!(!web(&gates, STEAM, 500) && web(&gates, CHROME, 500));
        let apps: Vec<_> = gates
            .iter()
            .filter_map(|gate| gate.app.as_deref())
            .collect();
        assert_eq!(apps, [r"C:\steam.exe"]);
    }

    #[test]
    fn broad_blocks_leave_the_local_network_alone() {
        let rules = [(Target::EVERYTHING, rule(Access::Blocked))].into();
        let gates = gates(&rules, &groups(), false, &[], &PROGRAMS, &INTERFACES);
        assert!(!web(&gates, CHROME, 500));
        assert!(!passes(&gates, CHROME, 500, "2606:4700::1", 443));
        for local in [
            "192.168.1.1",
            "127.0.0.1",
            "239.255.255.250",
            "255.255.255.255",
            "fe80::1",
        ] {
            assert!(passes(&gates, CHROME, 500, local, 53), "{local}");
        }
    }

    #[test]
    fn an_app_block_covers_everything_it_does() {
        let rules = [(target(CHROME, None), rule(Access::Blocked))].into();
        let gates = gates(&rules, &groups(), false, &[], &PROGRAMS, &INTERFACES);
        assert!(!passes(&gates, CHROME, 500, "192.168.1.1", 80));
        assert!(!passes(&gates, CHROME, 500, "127.0.0.1", 10808));
        assert!(web(&gates, STEAM, 500));
    }

    #[test]
    fn vpn_only_lets_the_vpn_out_and_nothing_else() {
        let none = HashMap::new();
        let gates = gates(&none, &groups(), true, &[], &PROGRAMS, &INTERFACES);
        assert!(!web(&gates, CHROME, 500), "straight out");
        assert!(web(&gates, CHROME, 600), "through the VPN");
        assert!(
            passes(&gates, CHROME, 500, "127.0.0.1", 10808),
            "to the proxy"
        );
        assert!(web(&gates, V2RAY, 500), "the proxy itself");
        // Blocking everything is stronger.
        let rules = [(Target::EVERYTHING, rule(Access::Blocked))].into();
        let gates = super::gates(&rules, &groups(), true, &[], &PROGRAMS, &INTERFACES);
        assert!(!web(&gates, V2RAY, 500) && !web(&gates, CHROME, 600));
    }

    #[test]
    fn blocked_destinations_beat_every_exception() {
        let rules = [(target(CHROME, None), rule(Access::Allowed))].into();
        let range = Destination {
            ip: Some("93.184.0.0".parse().unwrap()),
            prefix: 16,
            protocol: None,
            port: None,
        };
        let port = Destination {
            ip: None,
            prefix: 0,
            protocol: None,
            port: Some(25),
        };
        let gates = gates(
            &rules,
            &groups(),
            false,
            &[range, port],
            &PROGRAMS,
            &INTERFACES,
        );
        assert!(!web(&gates, CHROME, 500));
        assert!(!passes(&gates, STEAM, 500, "1.1.1.1", 25));
        assert!(passes(&gates, STEAM, 500, "1.1.1.1", 443));
    }

    #[test]
    fn no_gates_without_a_block() {
        let rules = [
            (target(CHROME, None), rule(Access::Allowed)),
            (
                target(None, WIFI),
                Rule {
                    down_limit: Some(5000),
                    ..Default::default()
                },
            ),
        ]
        .into();
        assert!(gates(&rules, &groups(), false, &[], &PROGRAMS, &INTERFACES).is_empty());
    }

    #[test]
    fn local_ranges_match_what_the_recorder_calls_local() {
        for (ip, prefix) in LOCAL_RANGES {
            assert!(crate::net::is_private(ip), "{ip}");
            let last = match ip {
                IpAddr::V4(ip) => {
                    let host = u32::MAX.checked_shr(prefix.into()).unwrap_or(0);
                    IpAddr::V4(Ipv4Addr::from_bits(ip.to_bits() | host))
                }
                IpAddr::V6(ip) => {
                    let host = u128::MAX.checked_shr(prefix.into()).unwrap_or(0);
                    IpAddr::V6(Ipv6Addr::from_bits(ip.to_bits() | host))
                }
            };
            assert!(crate::net::is_private(last), "{last}");
        }
    }

    #[test]
    fn used_up_allowances_become_rules() {
        let state = |network, once_used, used| AllowanceState {
            network,
            allowance: Allowance {
                bytes: 100,
                counted: Counted::Total,
                period: Period::Day,
                once_used,
                already_used: 0,
            },
            used,
            period_start: 0,
            period_end: 1,
        };
        let slow = OnceUsed::Slow {
            down_limit: Some(5000),
            up_limit: Some(9000),
        };
        let own = Rule {
            down_limit: Some(3000),
            ..Default::default()
        };
        let rules = [(target(None, WIFI), own)].into();
        let after = effective(
            &rules,
            &[
                state(Some(WIFI), slow, 100),
                state(None, OnceUsed::Block, 99),
            ],
        );
        assert_eq!(after.len(), 1);
        let wifi = after[&target(None, WIFI)];
        assert_eq!((wifi.down_limit, wifi.up_limit), (Some(3000), Some(9000)));
        let after = effective(&rules, &[state(None, OnceUsed::Block, 100)]);
        assert_eq!(after[&Target::EVERYTHING].access, Access::Blocked);
    }

    fn around(period: Period, now: &str) -> (String, String) {
        let now: Zoned = now.parse().unwrap();
        let (start, end) = period_around(period, &now).unwrap();
        let text = |at| {
            let at = jiff::Timestamp::from_second(at)
                .unwrap()
                .to_zoned(now.time_zone().clone());
            at.strftime("%Y-%m-%d %H:%M").to_string()
        };
        (text(start), text(end))
    }

    #[test]
    fn periods_start_over_at_local_midnight() {
        let colombo = |time: &str| format!("{time}[Asia/Colombo]");
        let pair = |a: &str, b: &str| (format!("{a} 00:00"), format!("{b} 00:00"));
        let now = colombo("2026-12-26T12:00");
        assert_eq!(around(Period::Day, &now), pair("2026-12-26", "2026-12-27"));
        // The 26th is a Saturday.
        assert_eq!(
            around(Period::Week { starts: 0 }, &now),
            pair("2026-12-21", "2026-12-28")
        );
        assert_eq!(
            around(Period::Week { starts: 5 }, &now),
            pair("2026-12-26", "2027-01-02")
        );
        assert_eq!(
            around(Period::Month { day: 1 }, &now),
            pair("2026-12-01", "2027-01-01")
        );
        assert_eq!(
            around(Period::Month { day: 27 }, &now),
            pair("2026-11-27", "2026-12-27")
        );
    }

    #[test]
    fn day_31_waits_for_the_end_of_short_months() {
        let month = Period::Month { day: 31 };
        let pair = |a: &str, b: &str| (format!("{a} 00:00"), format!("{b} 00:00"));
        let at = |date: &str| around(month, &format!("{date}T10:00[Asia/Colombo]"));
        assert_eq!(at("2027-02-27"), pair("2027-01-31", "2027-02-28"));
        assert_eq!(at("2027-02-28"), pair("2027-02-28", "2027-03-31"));
        assert_eq!(at("2027-03-30"), pair("2027-02-28", "2027-03-31"));
        assert_eq!(at("2027-04-30"), pair("2027-04-30", "2027-05-31"));
    }

    #[test]
    fn destinations_are_checked() {
        let clean = |ip: &str, prefix| {
            let ip = Some(ip.parse().unwrap());
            let found = Destination {
                ip,
                prefix,
                protocol: None,
                port: None,
            };
            clean_destination(found).map(|d| format!("{}/{}", d.ip.unwrap(), d.prefix))
        };
        assert_eq!(clean("93.184.216.34", 32).unwrap(), "93.184.216.34/32");
        assert_eq!(clean("93.184.216.34", 16).unwrap(), "93.184.0.0/16");
        assert_eq!(
            clean("::ffff:93.184.216.34", 128).unwrap(),
            "93.184.216.34/32"
        );
        assert_eq!(clean("2606:4700:1::9", 32).unwrap(), "2606:4700::/32");
        assert!(clean("1.2.3.4", 0).is_err() && clean("1.2.3.4", 33).is_err());
        assert!(clean("127.0.0.1", 32).is_err() && clean("0.0.0.0", 8).is_err());
        let port = |port| Destination {
            ip: None,
            prefix: 7,
            protocol: None,
            port,
        };
        assert!(
            clean_destination(port(None)).is_err() && clean_destination(port(Some(0))).is_err()
        );
        assert_eq!(clean_destination(port(Some(25))).unwrap().prefix, 0);
    }
}
