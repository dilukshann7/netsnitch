//! Prints what the service reports, for development:
//! `inspect [--pipe <name>] <live|catalog|connections|today|remotes|rates <app id>>`
//! `inspect [--pipe <name>] analyze <app|site|address|network|port|connection> <minutes>`
//! `inspect [--pipe <name>] rule <app, g<group> or -> <network or -> <down B/s or -> <up B/s or -> [block|allow|-] [from to]`,
//! `group <name> <app>...`, `ungroup <id>`
//! `inspect [--pipe <name>] <block|unblock> <address or -> [port]`, `vpn-only <on|off>`,
//! `allowance <network or -> <bytes or -> <warn|slow|block>`

use std::io;
use std::time::SystemTime;

use netsnitch_protocol::*;

fn main() -> io::Result<()> {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut pipe = PIPE_NAME.to_owned();
    if args.first().is_some_and(|arg| arg == "--pipe") && args.len() > 1 {
        pipe = args.remove(1);
        args.remove(0);
    }
    let mut client = Client::connect_to(&pipe)?;
    let now = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64;
    let (from, to) = (now - 86_400, now + 1);

    let Response::Catalog(catalog) = client.request(&Request::Catalog)? else {
        unreachable!()
    };
    let name = |id: AppId| {
        catalog
            .apps
            .iter()
            .find(|a| a.id == id)
            .map_or("?", |a| &a.name)
    };

    match args.first().map_or("live", String::as_str) {
        "live" => {
            let Response::Live { ticks, status } = client.request(&Request::Live { after: 0 })?
            else {
                unreachable!()
            };
            println!("{status:#?}");
            for tick in ticks.iter().rev().take(5) {
                println!("#{} {} ms {:?}", tick.seq, tick.interval_ms, tick.total);
                for (app, bytes) in &tick.apps {
                    println!("    {:<30} {:?}", name(*app), bytes);
                }
            }
        }
        "rates" => {
            let app: AppId = args
                .get(1)
                .and_then(|text| text.parse().ok())
                .expect("an app id");
            let Response::Live { ticks, .. } = client.request(&Request::Live { after: 0 })? else {
                unreachable!()
            };
            for tick in ticks.iter().rev().take(45).rev() {
                let bytes = tick
                    .apps
                    .iter()
                    .find(|a| a.0 == app)
                    .map(|a| a.1)
                    .unwrap_or_default();
                let bytes = bytes.any_route();
                print!("{}/{} ", bytes.down / 1024, bytes.up / 1024);
            }
            println!("(KB per tick, down/up)");
        }
        "analyze" => {
            let by = match args.get(1).map(String::as_str) {
                Some("site") => Dimension::Site,
                Some("address") => Dimension::Address,
                Some("network") => Dimension::Network,
                Some("port") => Dimension::Service,
                Some("connection") => Dimension::Connection,
                _ => Dimension::App,
            };
            let minutes: i64 = args.get(2).and_then(|text| text.parse().ok()).unwrap_or(60);
            let request = Request::Analyze {
                edges: vec![now - minutes * 60, now + 60],
                filter: Filter::default(),
                by,
                limit: 15,
                series: 0,
            };
            let started = std::time::Instant::now();
            let Response::Analysis(found) = client.request(&request)? else {
                unreachable!()
            };
            println!(
                "{} groups, total {:?}, {:?}",
                found.group_count,
                found.total,
                started.elapsed()
            );
            for group in &found.groups {
                let who = match &group.key {
                    Key::App(app) | Key::Connection { app, .. } => name(*app),
                    _ => "",
                };
                println!(
                    "{:>11} {:>11}  x{:<4} {who} {:?} {}",
                    group.total.down,
                    group.total.up,
                    group.connections,
                    group.key,
                    group.host.as_deref().unwrap_or("")
                );
            }
        }
        "catalog" => println!("{catalog:#?}"),
        "connections" => {
            let Response::Connections(list) = client.request(&Request::Connections)? else {
                unreachable!()
            };
            for c in &list {
                let remote = c.remote.map(|r| r.to_string()).unwrap_or_default();
                println!(
                    "{:<28} {:>6} {:?} {} -> {} [{}] {:?} {:?} net {:?} {:?} {:?}",
                    name(c.app),
                    c.pid,
                    c.protocol,
                    c.local,
                    remote,
                    c.host.as_deref().unwrap_or("-"),
                    c.state,
                    c.scope,
                    c.network,
                    c.bytes,
                    c.rate,
                );
            }
            println!("{} connections", list.len());
        }
        "today" => {
            let Response::Totals(rows) = client.request(&Request::Totals {
                from,
                to,
                network: None,
            })?
            else {
                unreachable!()
            };
            let carrier = |id: AppId| catalog.apps.iter().any(|a| a.id == id && a.carrier);
            let split = attribute(&rows.iter().map(|r| (r.1, carrier(r.0))).collect::<Vec<_>>());
            let mut total = Scoped::default();
            for ((app, bytes), own) in rows.iter().zip(split) {
                total += *bytes;
                println!("{:<30} {:?}\n    {:?}", name(*app), own, bytes);
            }
            println!("TOTAL {total:?}");
        }
        "remotes" => {
            let request = Request::Remotes {
                from,
                to,
                app: None,
                limit: 40,
            };
            let Response::Remotes(rows) = client.request(&request)? else {
                unreachable!()
            };
            for r in rows {
                let host = r.host.as_deref().unwrap_or("-");
                println!(
                    "{:<28} {} [{host}] {:?} {:?}",
                    name(r.app),
                    r.ip,
                    r.scope,
                    r.traffic
                );
            }
        }
        "rule" => {
            let number = |at: usize| args.get(at).and_then(|text| text.parse().ok());
            let word = |at: usize| args.get(at).map(String::as_str);
            // `g3` is app group 3.
            let group = word(1).and_then(|text| text.strip_prefix('g')?.parse().ok());
            let subject = match (group, number(1)) {
                (Some(group), _) => Subject::Group(group),
                (None, Some(app)) => Subject::App(app as AppId),
                _ => Subject::Everything,
            };
            let target = Target {
                subject,
                network: number(2).map(|id: u64| id as NetworkId),
            };
            let access = match word(5) {
                Some("block") => Access::Blocked,
                Some("allow") => Access::Allowed,
                _ => Access::Unset,
            };
            let rule = Rule {
                down_limit: number(3),
                up_limit: number(4),
                access,
            };
            let time = |at: usize| word(at).and_then(|text| text.parse().ok());
            // Minutes after midnight, every day.
            let schedule = time(6).zip(time(7)).map(|(from, to)| Schedule {
                days: Schedule::EVERY_DAY,
                from,
                to,
            });
            let key = RuleKey { target, schedule };
            let request = Request::SetRule {
                key,
                rule,
                replaces: None,
            };
            println!("{:?}", client.request(&request)?);
        }
        "group" => {
            let members = args[2..]
                .iter()
                .filter_map(|text| text.parse().ok())
                .collect();
            let request = Request::SaveGroup {
                id: None,
                name: args[1].clone(),
                members,
            };
            println!("{:?}", client.request(&request)?);
        }
        "ungroup" => {
            let id = args[1].parse().expect("a group id");
            println!("{:?}", client.request(&Request::RemoveGroup(id))?);
        }
        "vpn-only" => {
            let on = args.get(1).is_some_and(|arg| arg == "on");
            println!("{:?}", client.request(&Request::SetVpnOnly(on))?);
        }
        "block" | "unblock" => {
            let ip = args
                .get(1)
                .and_then(|text| text.parse::<std::net::IpAddr>().ok());
            let destination = Destination {
                ip,
                prefix: if ip.is_some_and(|ip| ip.is_ipv6()) {
                    128
                } else {
                    32
                },
                protocol: None,
                port: args.get(2).and_then(|text| text.parse().ok()),
            };
            let request = match args[0].as_str() {
                "block" => Request::AddBlock {
                    destination,
                    label: "inspect".into(),
                },
                _ => Request::RemoveBlock { destination },
            };
            println!("{:?}", client.request(&request)?);
        }
        "allowance" => {
            // allowance <network id or -> <bytes or -> <warn|slow|block>
            let number = |at: usize| args.get(at).and_then(|text| text.parse::<u64>().ok());
            let limits = OnceUsed::Slow {
                down_limit: Some(61_440),
                up_limit: None,
            };
            let allowance = number(2).map(|bytes| Allowance {
                bytes,
                counted: Counted::Total,
                period: Period::Day,
                once_used: match args.get(3).map(String::as_str) {
                    Some("slow") => limits,
                    Some("block") => OnceUsed::Block,
                    _ => OnceUsed::Warn,
                },
                already_used: 0,
            });
            let network = number(1).map(|id| id as NetworkId);
            println!(
                "{:?}",
                client.request(&Request::SetAllowance { network, allowance })?
            );
        }
        other => eprintln!("unknown command {other}"),
    }
    Ok(())
}
