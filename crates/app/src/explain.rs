//! Rules, blocks and allowances in words, the same ones everywhere.
//! "Block" is a hard stop, "limit" is about speed, "allowance" about amounts.

use netsnitch_protocol::{
    Access, AppGroupId, NetworkId, Request, Rule, RuleKey, Schedule, Subject, Target,
};

use crate::changes::Change;
use crate::data::Data;
use crate::policy::{Cause, Verdict};
use crate::timeframe::Calendar;
use crate::{allowance, destinations, format, schedule};

/// What a rule is about: `Steam on Home-5G`, or `The whole PC`.
pub fn target(data: &Data, target: Target) -> String {
    let name = match target.subject {
        Subject::Everything => {
            return holder(data, target.network);
        }
        Subject::Group(group) => data.group_name(group),
        Subject::App(app) => data.app_name(app),
    };
    match target.network {
        Some(network) => format!("{name} on {}", data.network_name(network)),
        None => name.into(),
    }
}

/// The same with its times, to tell rules for one target apart:
/// `Steam on Home-5G, weekdays 09:00–17:00`.
pub fn key(data: &Data, key: &RuleKey, cal: &Calendar) -> String {
    let name = target(data, key.target);
    match key.schedule {
        Some(times) => {
            let times = schedule::short(times, cal.first_weekday);
            format!("{name}, {}", schedule::lower(&times))
        }
        None => name,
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
            subject: Subject::Everything,
            network: Some(network),
        }) => format!("the internet is blocked on {}", data.network_name(network)),
        Cause::Rule(own) if matches!(own.subject, Subject::Group(_)) => {
            format!("the group {} is blocked", target(data, own))
        }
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
            subject: Subject::Everything,
            network: Some(network),
        }) => format!("a limit shared by {}", data.network_name(network)),
        Cause::Rule(own) if matches!(own.subject, Subject::Group(_)) => {
            format!("a limit shared by the group {}", target(data, own))
        }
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

/// ` until 17:00`, if a schedule then changes the `part` of a rule that
/// matters here.
fn until<T: PartialEq>(
    data: &Data,
    cal: &Calendar,
    cause: Cause,
    part: impl Fn(Rule) -> T,
) -> String {
    let Cause::Rule(target) = cause else {
        return String::new();
    };
    let current = part(data.current(target));
    let end = data.next_time(target, &cal.now, |rule| part(rule) != current);
    end.map_or_else(String::new, |end| {
        format!(" until {}", schedule::point(&end, &cal.now))
    })
}

/// One line on what a rule the reader is not looking at does to an app.
/// `shown` is the target whose own rule is in view.
pub fn verdict(
    data: &Data,
    cal: &Calendar,
    verdict: &Verdict,
    shown: Target,
) -> Option<(Tone, String)> {
    if let Some(blocked) = verdict.blocked.filter(|c| *c != Cause::Rule(shown)) {
        let why = match blocked {
            // Shorter, and it says where to look.
            Cause::Rule(own)
                if verdict.through.is_none() && matches!(own.subject, Subject::Group(_)) =>
            {
                format!("rule for the group {}", target(data, own))
            }
            other => cause(data, other),
        };
        let until = until(data, cal, blocked, |rule| rule.access);
        let text = match verdict.through {
            Some(proxy) => {
                let proxy = data.app_name(proxy);
                format!("Blocked{until}: it goes online through {proxy}, and {why}.")
            }
            None => format!("Blocked{until}: {why}."),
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
    let until = until(data, cal, from, |rule| (rule.down_limit, rule.up_limit));
    let text = format!("Limited to {limits}{until}: {}.", source(data, from));
    Some((Tone::Slowed, text))
}

/// What a rule does, as a list: `blocked`, or `always allowed, ↓ 1 MB/s`.
pub fn effects(rule: Rule, everything: bool) -> String {
    let access = match rule.access {
        Access::Blocked if everything => return "all internet is blocked".into(),
        Access::Blocked => return "blocked".into(),
        Access::Allowed if everything => "the internet is allowed",
        Access::Allowed => "always allowed",
        Access::Unset => "",
    };
    let limits = allowance::limits(rule.down_limit, rule.up_limit);
    match (access.is_empty(), limits.is_empty()) {
        (false, false) => format!("{access}, {limits}"),
        (true, false) => format!("limited to {limits}"),
        (true, true) => "no limit".into(),
        (false, true) => access.into(),
    }
}

/// Whether a schedule is on, and until or from when.
pub fn times(times: Schedule, now: &jiff::Zoned) -> (bool, String) {
    match schedule::state(times, now) {
        schedule::State::Always => (true, "Always active".into()),
        schedule::State::Until(end) => {
            (true, format!("Active until {}", schedule::point(&end, now)))
        }
        schedule::State::From(start) => (false, format!("Starts {}", schedule::point(&start, now))),
    }
}

/// Which scheduled rule stands in for a target's usual one right now.
pub fn takeover(data: &Data, target: Target, cal: &Calendar) -> Option<(Tone, String)> {
    let active = data.taking_over(target);
    let which = match &active[..] {
        [] => return None,
        [(times, _)] => {
            let times = schedule::short(*times, cal.first_weekday);
            format!("the rule for {}", schedule::lower(&times))
        }
        several => format!("{} scheduled rules", several.len()),
    };
    let current = data.current(target);
    let end = data.next_time(target, &cal.now, |rule| rule != current);
    let when = end.map_or_else(
        || "At all times".into(),
        |end| format!("Until {}", schedule::point(&end, &cal.now)),
    );
    let verb = match (data.rule(target).is_empty(), active.len()) {
        (true, 1) => "applies",
        (true, _) => "apply",
        (false, 1) => "takes over",
        (false, _) => "take over",
    };
    let effects = effects(current, target == Target::EVERYTHING);
    let tone = match current.access {
        Access::Blocked => Tone::Blocked,
        _ if current.has_limit() => Tone::Slowed,
        _ => Tone::Allowed,
    };
    Some((tone, format!("{when}, {which} {verb}: {effects}.")))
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

/// `3 apps`.
pub fn apps(count: usize) -> String {
    format::count(count, "app", "apps")
}

/// Every rule there is for a group, those for all the time first.
pub fn group_rules(data: &Data, group: AppGroupId) -> Vec<(RuleKey, Rule)> {
    let rules = data.catalog.rules.iter();
    let own = rules.filter(|(key, _)| key.target.subject == Subject::Group(group));
    let mut own: Vec<_> = own.copied().collect();
    own.sort_by_key(|(key, _)| (key.target.network, key.schedule));
    own
}

/// What a change did, for the message that confirms it. `undo` holds how
/// things were before.
pub fn done(data: &Data, change: &Change, undo: Option<&Change>, cal: &Calendar) -> String {
    let before = undo.and_then(|u| u.requests.first());
    let Some(request) = change.requests.first() else {
        return "Saved".into();
    };
    match request {
        Request::SetRule { key, .. }
            if change.requests.len() > 1 && key.target == Target::EVERYTHING =>
        {
            let blocks = |r: &Request| matches!(r, Request::SetRule { rule, .. } if rule.access == Access::Blocked);
            if change.requests.iter().any(blocks) {
                "All internet is blocked".into()
            } else {
                "The internet works again".into()
            }
        }
        Request::SetRule { key, rule, .. } => {
            let before = match before {
                Some(Request::SetRule { rule, .. }) => *rule,
                _ => Rule::default(),
            };
            // While another rule takes over, this one changes nothing yet.
            if key.schedule.is_some() || !data.taking_over(key.target).is_empty() {
                let name = lower(&self::key(data, key, cal));
                let what = if rule.is_empty() { "removed" } else { "saved" };
                return format!("Rule for {name} {what}");
            }
            rule_done(data, key.target, *rule, before)
        }
        Request::SaveGroup { id, name, members } => {
            let (old_name, old) = match before {
                Some(Request::SaveGroup { name, members, .. }) => (name, &members[..]),
                _ => return group_made(name, change.rules.len(), id.is_none()),
            };
            let app = |a: &[_], b: &[_]| {
                let mut only = a.iter().filter(|app| !b.contains(*app));
                let first = only.next().map(|app| data.app_name(*app).to_owned());
                first.filter(|_| only.next().is_none())
            };
            let (added, removed) = (app(members, old), app(old, members));
            match (old_name == name, members.len().cmp(&old.len())) {
                (true, std::cmp::Ordering::Greater) if added.is_some() && removed.is_none() => {
                    format!("{} is now in {name}", added.unwrap_or_default())
                }
                (true, std::cmp::Ordering::Less) if removed.is_some() && added.is_none() => {
                    format!("{} is no longer in {name}", removed.unwrap_or_default())
                }
                _ => format!("Group {name} saved"),
            }
        }
        Request::RemoveGroup(_) => {
            let (name, rules) = match (before, undo) {
                (Some(Request::SaveGroup { name, .. }), Some(undo)) => (name, undo.rules.len()),
                _ => return "Group deleted".into(),
            };
            match rules {
                0 => format!("Group {name} deleted"),
                n => {
                    let rules = format::count(n, "rule", "rules");
                    format!("Group {name} and its {rules} deleted")
                }
            }
        }
        Request::AddBlock { destination, label } => {
            format!("{} is blocked", place(destination, label))
        }
        Request::RemoveBlock { destination } => {
            let label = match before {
                Some(Request::AddBlock { label, .. }) => label.as_str(),
                _ => "",
            };
            format!("{} is no longer blocked", place(destination, label))
        }
        Request::SetVpnOnly(true) => "Only VPN and proxy traffic may pass now".into(),
        Request::SetVpnOnly(false) => "Traffic may pass without a VPN again".into(),
        Request::SetCarrier { app, carrier } => {
            let name = data.app_name(*app);
            match carrier {
                Some(true) => format!("{name} counts as a VPN or proxy now"),
                Some(false) => format!("{name} no longer counts as a VPN or proxy"),
                None => format!("NetSnitch finds out by itself what {name} is again"),
            }
        }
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

fn group_made(name: &str, rules: usize, new: bool) -> String {
    match rules {
        _ if !new => format!("Group {name} saved"),
        0 => format!("Group {name} created"),
        // Only a deleted one comes with rules.
        n => format!(
            "Group {name} is back with its {}",
            format::count(n, "rule", "rules")
        ),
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
pub fn lower(name: &str) -> String {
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
    #[test]
    fn effects_are_listed() {
        let rule = |down_limit, access| Rule {
            down_limit,
            up_limit: None,
            access,
        };
        let limit = Some(1 << 20);
        assert_eq!(effects(rule(limit, Access::Blocked), false), "blocked");
        assert_eq!(
            effects(rule(limit, Access::Unset), false),
            "limited to ↓ 1 MB/s"
        );
        assert_eq!(
            effects(rule(limit, Access::Allowed), false),
            "always allowed, ↓ 1 MB/s"
        );
        assert_eq!(
            effects(rule(None, Access::Allowed), true),
            "the internet is allowed"
        );
    }
}
