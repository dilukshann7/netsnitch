//! Rules, blocks and allowances in words, the same ones everywhere.
//! "Block" is a hard stop, "limit" is about speed, "allowance" about amounts.

use netsnitch_protocol::{Access, NetworkId, Request, Rule, Target};

use crate::data::Data;
use crate::policy::{Cause, Verdict};
use crate::{allowance, destinations};

/// What a rule is about: `Steam on Home-5G`, or `The whole PC`.
pub fn target(data: &Data, target: Target) -> String {
    match (target.app, target.network) {
        (None, None) => "The whole PC".into(),
        (Some(app), None) => data.app_name(app).into(),
        (None, Some(network)) => data.network_name(network).into(),
        (Some(app), Some(network)) => {
            format!("{} on {}", data.app_name(app), data.network_name(network))
        }
    }
}

/// Whose allowance it is.
pub fn holder(data: &Data, network: Option<NetworkId>) -> String {
    network.map_or_else(|| "The whole PC".into(), |n| data.network_name(n).into())
}

/// Why something is blocked, as the second half of a sentence.
fn cause(data: &Data, cause: Cause) -> String {
    match cause {
        Cause::Rule(Target::EVERYTHING) => "all internet is blocked on this PC".into(),
        Cause::Rule(Target {
            app: None,
            network: Some(network),
        }) => format!("the internet is blocked on {}", data.network_name(network)),
        Cause::Rule(own) => format!("{} is blocked", target(data, own)),
        Cause::Allowance(None) => "the data allowance of this PC is used up".into(),
        Cause::Allowance(Some(network)) => {
            let network = data.network_name(network);
            format!("the data allowance of {network} is used up")
        }
        Cause::VpnOnly => "only VPN and proxy traffic may pass".into(),
    }
}

/// Where a limit comes from.
fn source(data: &Data, from: Cause) -> String {
    match from {
        Cause::Rule(Target::EVERYTHING) => "a limit shared by the whole PC".into(),
        Cause::Rule(Target {
            app: None,
            network: Some(network),
        }) => format!("a limit shared by {}", data.network_name(network)),
        Cause::Rule(own) => format!("the limit for {}", target(data, own)),
        used_up => cause(data, used_up),
    }
}

/// How bad the news of a [`verdict`] is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tone {
    Blocked,
    Slowed,
    Allowed,
}

/// One line on what a rule the reader is not looking at does to an app.
/// `shown` is the target whose own rule is in view.
pub fn verdict(data: &Data, verdict: &Verdict, shown: Target) -> Option<(Tone, String)> {
    if let Some(blocked) = verdict.blocked.filter(|c| *c != Cause::Rule(shown)) {
        let why = cause(data, blocked);
        let text = match verdict.through {
            Some(proxy) => {
                let proxy = data.app_name(proxy);
                format!("Blocked: it goes online through {proxy}, and {why}.")
            }
            None => format!("Blocked: {why}."),
        };
        return Some((Tone::Blocked, text));
    }
    if verdict.blocked.is_some() {
        return None;
    }
    if let Some(lifted) = verdict.lifted {
        let text = format!("Still gets through, although {}.", cause(data, lifted));
        return Some((Tone::Allowed, text));
    }
    let broader = Verdict {
        limits: verdict
            .limits
            .iter()
            .filter(|l| l.cause != Cause::Rule(shown))
            .copied()
            .collect(),
        ..Verdict::default()
    };
    let down = broader.tightest(|l| l.down);
    let up = broader.tightest(|l| l.up);
    let from = down.or(up)?.1;
    // One line has room for one source; the download is what people notice.
    let same = |limit: Option<(u64, Cause)>| limit.filter(|(_, c)| *c == from).map(|(v, _)| v);
    let limits = allowance::limits(same(down), same(up));
    let text = format!("Limited to {limits}: {}.", source(data, from));
    Some((Tone::Slowed, text))
}

/// One short line per part of a rule.
pub fn rule_lines(rule: Rule) -> Vec<String> {
    match rule.access {
        Access::Blocked => return vec!["Blocked".into()],
        Access::Allowed if !rule.has_limit() => return vec!["Allowed".into()],
        _ => {}
    }
    [
        allowance::limits(rule.down_limit, None),
        allowance::limits(None, rule.up_limit),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect()
}

/// What a change did, for the message that confirms it.
pub fn done(data: &Data, request: &Request, undo: Option<&Request>) -> String {
    match request {
        Request::SetRule { target: own, rule } => {
            let before = match undo {
                Some(Request::SetRule { rule, .. }) => *rule,
                _ => Rule::default(),
            };
            rule_done(data, *own, *rule, before)
        }
        Request::AddBlock { destination, label } => {
            format!("{} is blocked", place(destination, label))
        }
        Request::RemoveBlock { destination } => {
            let label = match undo {
                Some(Request::AddBlock { label, .. }) => label.as_str(),
                _ => "",
            };
            format!("{} is no longer blocked", place(destination, label))
        }
        Request::SetVpnOnly(true) => "Only VPN and proxy traffic may pass now".into(),
        Request::SetVpnOnly(false) => "Traffic may pass without a VPN again".into(),
        Request::SetAllowance { network, allowance } => {
            let what = if allowance.is_some() {
                "saved"
            } else {
                "removed"
            };
            let holder = lower(&holder(data, *network));
            format!("Data allowance for {holder} {what}")
        }
        _ => "Saved".into(),
    }
}

fn rule_done(data: &Data, own: Target, rule: Rule, before: Rule) -> String {
    let everything = own == Target::EVERYTHING;
    let name = target(data, own);
    if rule.access != before.access {
        return match (rule.access, everything) {
            (Access::Blocked, true) => "All internet is blocked".into(),
            (_, true) => "The internet works again".into(),
            (Access::Blocked, false) => format!("{name} is blocked"),
            (Access::Allowed, false) => format!("{name} always gets through"),
            (Access::Unset, false) if before.access == Access::Blocked => {
                format!("{name} is no longer blocked")
            }
            (Access::Unset, false) => format!("{name} follows the other rules again"),
        };
    }
    let what = if rule.has_limit() { "saved" } else { "removed" };
    format!("Limit for {} {what}", lower(&name))
}

/// "The whole PC" in the middle of a sentence. Names keep their capital.
fn lower(name: &str) -> String {
    match name.strip_prefix("The whole PC") {
        Some(rest) => format!("the whole PC{rest}"),
        None => name.to_owned(),
    }
}

/// A blocked destination, by the name it was blocked under if it has one.
fn place(destination: &netsnitch_protocol::Destination, label: &str) -> String {
    let address = match (destination.ip, destination.port) {
        (None, _) => destinations::port(destination),
        (Some(_), None) => destinations::address(destination),
        (Some(_), Some(port)) => format!("{} port {port}", destinations::address(destination)),
    };
    if label.trim().is_empty() || label == address {
        address
    } else {
        format!("{label} ({address})")
    }
}

/// The request that takes a change back, judging by how things are now.
pub fn inverse(data: &Data, request: &Request) -> Option<Request> {
    Some(match request {
        Request::SetRule { target, .. } => Request::SetRule {
            target: *target,
            rule: data.rule(*target),
        },
        Request::AddBlock { destination, .. } | Request::RemoveBlock { destination } => {
            let mut blocks = data.catalog.blocks.iter();
            match blocks.find(|b| b.destination == *destination) {
                Some(block) => Request::AddBlock {
                    destination: *destination,
                    label: block.label.clone(),
                },
                None => Request::RemoveBlock {
                    destination: *destination,
                },
            }
        }
        Request::SetVpnOnly(_) => Request::SetVpnOnly(data.catalog.vpn_only),
        Request::SetAllowance { network, .. } => Request::SetAllowance {
            network: *network,
            allowance: data.allowance(*network).map(|a| a.allowance),
        },
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rules_read_naturally() {
        let rule = |down_limit, up_limit, access| Rule {
            down_limit,
            up_limit,
            access,
        };
        let limited = rule(Some(1536 * 1024), Some(2048), Access::Unset);
        assert_eq!(rule_lines(limited), ["↓ 1.5 MB/s", "↑ 2 KB/s"]);
        let blocked = rule(Some(2048), None, Access::Blocked);
        assert_eq!(rule_lines(blocked), ["Blocked"]);
        let allowed = rule(None, None, Access::Allowed);
        assert_eq!(rule_lines(allowed), ["Allowed"]);
        let both = rule(Some(2048), None, Access::Allowed);
        assert_eq!(rule_lines(both), ["↓ 2 KB/s"]);
    }

    #[test]
    fn blocked_places_keep_the_name_they_had() {
        let single = destinations::single([203, 0, 113, 7].into());
        assert_eq!(place(&single, "example.com"), "example.com (203.0.113.7)");
        assert_eq!(place(&single, ""), "203.0.113.7");
        assert_eq!(place(&single, "203.0.113.7"), "203.0.113.7");
        let mail = destinations::parse("", "25", None).unwrap();
        assert_eq!(place(&mail, "Mail"), "Mail (Port 25)");
    }
}
