//! Which rule decides over some traffic. The service enforces this; the UI
//! needs the same answer to say why an app is blocked or slow.

use std::collections::{HashMap, HashSet};

use netsnitch_protocol::{
    Access, AllowanceState, AppGroupId, AppId, Catalog, NetworkId, OnceUsed, Rule, RuleKey, Scope,
    Subject, Target, active_rules,
};

use crate::schedule::Moment;

/// The rules that apply at a moment, always in the same order.
pub fn applying(rules: &[(RuleKey, Rule)], (weekday, minute): Moment) -> Vec<(Target, Rule)> {
    let rules = active_rules(rules.iter().map(|(key, rule)| (key, rule)), weekday, minute);
    let mut rules: Vec<_> = rules.into_iter().collect();
    rules.sort_by_key(|(target, _)| {
        let id = match target.subject {
            Subject::Everything => 0,
            Subject::Group(id) | Subject::App(id) => id,
        };
        (target.precision(), id, target.network)
    });
    rules
}

/// What rules need to know about apps.
#[derive(Clone, Debug, Default)]
pub struct Members {
    groups: HashMap<AppId, Vec<AppGroupId>>,
    /// Apps that access cannot be set for.
    fixed: HashSet<AppId>,
}

impl Members {
    pub fn of(catalog: &Catalog) -> Self {
        let mut groups: HashMap<_, Vec<_>> = HashMap::new();
        for group in &catalog.groups {
            for app in &group.members {
                groups.entry(*app).or_default().push(group.id);
            }
        }
        let fixed = catalog.apps.iter().filter(|a| !a.can_block);
        Self {
            groups,
            fixed: fixed.map(|a| a.id).collect(),
        }
    }

    pub fn groups(&self, app: AppId) -> &[AppGroupId] {
        self.groups.get(&app).map_or(&[], |g| g)
    }
}

/// Everything that can hold traffic back.
#[derive(Clone, Copy, Debug)]
pub struct Policy<'a> {
    /// Those that apply now, see [`applying`].
    pub rules: &'a [(Target, Rule)],
    pub members: &'a Members,
    pub allowances: &'a [AllowanceState],
    pub vpn_only: bool,
}

/// The traffic in question.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Way {
    pub app: AppId,
    /// A VPN client or proxy, which "only through a VPN" lets out.
    pub carrier: bool,
    pub network: Option<NetworkId>,
    pub scope: Scope,
    /// The local proxy it goes through, for [`Scope::Proxied`].
    pub proxy: Option<AppId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cause {
    Rule(Target),
    /// A used-up data allowance, of a network or of the whole PC.
    Allowance(Option<NetworkId>),
    VpnOnly,
}

impl Cause {
    /// See [`Target::precision`].
    pub fn precision(self) -> u8 {
        match self {
            Self::Rule(target) => target.precision(),
            Self::Allowance(network) => u8::from(network.is_some()),
            Self::VpnOnly => 0,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Slowdown {
    pub cause: Cause,
    pub down: Option<u64>,
    pub up: Option<u64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verdict {
    pub blocked: Option<Cause>,
    /// The proxy that `blocked` is really about, if the app itself may pass.
    pub through: Option<AppId>,
    /// What would block this if a more precise rule did not allow it.
    pub lifted: Option<Cause>,
    /// Every limit that applies; traffic keeps to all of them.
    pub limits: Vec<Slowdown>,
}

impl Policy<'_> {
    /// The most precise rule that says so decides on access, and a block wins
    /// over an exception that is just as precise. All limits add up.
    pub fn judge(&self, way: Way) -> Verdict {
        let Some(proxy) = way.proxy.filter(|_| way.scope == Scope::Proxied) else {
            return self.decide(way, true);
        };
        // To Windows this is an app talking to a program on the same PC. What
        // is said about networks or everything holds for the proxy instead.
        let own = self.decide(way, false);
        if own.blocked.is_some() {
            return own;
        }
        let beyond = self.decide(
            Way {
                app: proxy,
                carrier: true,
                network: way.network,
                scope: Scope::Internet,
                proxy: None,
            },
            true,
        );
        let mut limits = own.limits;
        limits.extend(beyond.limits);
        Verdict {
            blocked: beyond.blocked,
            through: beyond.blocked.map(|_| proxy),
            lifted: beyond.lifted,
            limits,
        }
    }

    /// `broad` is whether rules that name neither an app nor a group count.
    fn decide(&self, way: Way, broad: bool) -> Verdict {
        let internet = matches!(way.scope, Scope::Internet | Scope::Vpn | Scope::Proxied);
        let groups = self.members.groups(way.app);
        let covers = |target: Target| {
            let named = target.subject != Subject::Everything;
            target.covers(way.app, groups, way.network) && (named || (internet && broad))
        };
        let fixed = self.members.fixed.contains(&way.app);
        // Precision, whether it blocks, and what it is.
        let mut says: Vec<(u8, bool, Cause)> = Vec::new();
        let mut limits = Vec::new();
        for (target, rule) in self.rules.iter().filter(|(t, _)| covers(*t)) {
            let cause = Cause::Rule(*target);
            // A group's rule leaves out members that cannot be blocked.
            let left_out = fixed && matches!(target.subject, Subject::Group(_));
            match rule.access {
                _ if left_out => {}
                Access::Blocked => says.push((target.precision(), true, cause)),
                Access::Allowed if *target != Target::EVERYTHING => {
                    says.push((target.precision(), false, cause));
                }
                Access::Allowed | Access::Unset => {}
            }
            if rule.has_limit() && internet {
                limits.push(Slowdown {
                    cause,
                    down: rule.down_limit,
                    up: rule.up_limit,
                });
            }
        }
        for state in self.allowances.iter().filter(|a| a.is_used_up()) {
            let target = Target {
                subject: Subject::Everything,
                network: state.network,
            };
            if !covers(target) {
                continue;
            }
            let cause = Cause::Allowance(state.network);
            match state.allowance.once_used {
                OnceUsed::Warn => {}
                OnceUsed::Slow {
                    down_limit,
                    up_limit,
                } => limits.push(Slowdown {
                    cause,
                    down: down_limit,
                    up: up_limit,
                }),
                OnceUsed::Block => says.push((target.precision(), true, cause)),
            }
        }
        if self.vpn_only && broad && way.scope == Scope::Internet && !way.carrier {
            says.push((0, true, Cause::VpnOnly));
        }
        let decisive = says
            .iter()
            .max_by_key(|(precision, blocks, _)| (*precision, *blocks));
        let allowed = matches!(decisive, Some((_, false, _)));
        let blocks = says.iter().filter(|(_, blocks, _)| *blocks);
        let strongest = blocks.max_by_key(|(precision, ..)| *precision);
        let strongest = strongest.map(|(.., cause)| *cause);
        Verdict {
            blocked: strongest.filter(|_| !allowed),
            through: None,
            lifted: strongest.filter(|_| allowed),
            limits,
        }
    }
}

impl Verdict {
    /// The limit that is felt in one direction: the lowest of all.
    pub fn tightest(&self, of: impl Fn(&Slowdown) -> Option<u64>) -> Option<(u64, Cause)> {
        let limits = self.limits.iter();
        limits
            .filter_map(|l| of(l).map(|v| (v, l.cause)))
            .min_by_key(|(v, _)| *v)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use netsnitch_protocol::{Allowance, Counted, Period};

    const HOME: NetworkId = 1;
    const VPN: NetworkId = 2;
    const PROXY: AppId = 9;

    /// In group 1, or in 1 and 2. Nothing else is in a group.
    const GAME: AppId = 5;
    const BOTH: AppId = 6;
    /// Also in group 1, but cannot be blocked.
    const SERVICE: AppId = 7;

    fn target(app: Option<AppId>, network: Option<NetworkId>) -> Target {
        Target {
            subject: app.map_or(Subject::Everything, Subject::App),
            network,
        }
    }

    fn group(group: AppGroupId, network: Option<NetworkId>) -> Target {
        Target {
            subject: Subject::Group(group),
            network,
        }
    }

    fn members() -> &'static Members {
        static MEMBERS: std::sync::LazyLock<Members> = std::sync::LazyLock::new(|| Members {
            groups: [(GAME, vec![1]), (BOTH, vec![1, 2]), (SERVICE, vec![1])].into(),
            fixed: [SERVICE].into(),
        });
        &MEMBERS
    }

    fn access(access: Access) -> Rule {
        Rule {
            access,
            ..Rule::default()
        }
    }

    fn down(limit: u64) -> Rule {
        Rule {
            down_limit: Some(limit),
            ..Rule::default()
        }
    }

    fn direct(app: AppId) -> Way {
        Way {
            app,
            carrier: app == PROXY,
            network: Some(HOME),
            scope: Scope::Internet,
            proxy: None,
        }
    }

    fn proxied(app: AppId) -> Way {
        Way {
            scope: Scope::Proxied,
            proxy: Some(PROXY),
            ..direct(app)
        }
    }

    fn policy(rules: &[(Target, Rule)]) -> Policy<'_> {
        Policy {
            rules,
            members: members(),
            allowances: &[],
            vpn_only: false,
        }
    }

    fn used_up(network: Option<NetworkId>, once_used: OnceUsed) -> AllowanceState {
        AllowanceState {
            network,
            allowance: Allowance {
                bytes: 100,
                counted: Counted::Total,
                period: Period::Day,
                once_used,
                already_used: 0,
            },
            used: 100,
            period_start: 0,
            period_end: 86_400,
        }
    }

    #[test]
    fn the_most_precise_rule_decides() {
        let everything = (Target::EVERYTHING, access(Access::Blocked));
        let home = (target(None, Some(HOME)), access(Access::Allowed));
        let app = (target(Some(1), None), access(Access::Blocked));
        let app_home = (target(Some(1), Some(HOME)), access(Access::Allowed));
        let all = [everything, home, app, app_home];
        let cause = |rules: &[(Target, Rule)], app| policy(rules).judge(direct(app)).blocked;
        assert_eq!(cause(&all[..1], 1), Some(Cause::Rule(Target::EVERYTHING)));
        assert_eq!(cause(&all[..2], 1), None);
        assert_eq!(cause(&all[..3], 1), Some(Cause::Rule(app.0)));
        assert_eq!(
            cause(&all[..3], 2),
            None,
            "another app on the allowed network"
        );
        assert_eq!(cause(&all, 1), None);
        let lifted = policy(&all).judge(direct(1)).lifted;
        assert_eq!(lifted, Some(Cause::Rule(app.0)));
        // The order they are stored in makes no difference.
        let turned: Vec<_> = all.into_iter().rev().collect();
        assert_eq!(cause(&turned, 1), None);
    }

    #[test]
    fn broad_blocks_leave_the_local_network_alone() {
        let rules = [
            (Target::EVERYTHING, access(Access::Blocked)),
            (target(Some(2), None), access(Access::Blocked)),
        ];
        let lan = |app| Way {
            scope: Scope::Lan,
            ..direct(app)
        };
        assert_eq!(policy(&rules).judge(lan(1)).blocked, None);
        let own = policy(&rules).judge(lan(2)).blocked;
        assert_eq!(own, Some(Cause::Rule(target(Some(2), None))));
    }

    #[test]
    fn allowing_everything_means_nothing() {
        let rules = [(Target::EVERYTHING, access(Access::Allowed))];
        let policy = Policy {
            vpn_only: true,
            ..policy(&rules)
        };
        assert_eq!(policy.judge(direct(1)).blocked, Some(Cause::VpnOnly));
    }

    #[test]
    fn vpn_only_lets_vpns_and_proxies_out() {
        let policy = Policy {
            vpn_only: true,
            ..policy(&[])
        };
        assert_eq!(policy.judge(direct(1)).blocked, Some(Cause::VpnOnly));
        assert_eq!(policy.judge(direct(PROXY)).blocked, None);
        assert_eq!(policy.judge(proxied(1)).blocked, None);
        let vpn = Way {
            scope: Scope::Vpn,
            network: Some(VPN),
            ..direct(1)
        };
        assert_eq!(policy.judge(vpn).blocked, None);
        // An allowed app may go around it.
        let rules = [(target(Some(1), None), access(Access::Allowed))];
        let policy = Policy {
            rules: &rules,
            ..policy
        };
        let verdict = policy.judge(direct(1));
        assert_eq!(
            (verdict.blocked, verdict.lifted),
            (None, Some(Cause::VpnOnly))
        );
    }

    #[test]
    fn a_proxied_app_shares_the_fate_of_its_proxy() {
        let everything = (Target::EVERYTHING, access(Access::Blocked));
        let app = (target(Some(1), None), access(Access::Allowed));
        let proxy = (target(Some(PROXY), None), access(Access::Allowed));
        // Allowing only the app does not help: the proxy is still blocked.
        let verdict = policy(&[everything, app]).judge(proxied(1));
        assert_eq!(verdict.blocked, Some(Cause::Rule(Target::EVERYTHING)));
        assert_eq!(verdict.through, Some(PROXY));
        assert_eq!(policy(&[everything, proxy]).judge(proxied(1)).blocked, None);
        let own = (target(Some(1), None), access(Access::Blocked));
        let verdict = policy(&[own]).judge(proxied(1));
        assert_eq!(
            (verdict.blocked, verdict.through),
            (Some(Cause::Rule(own.0)), None)
        );
    }

    #[test]
    fn a_used_up_allowance_blocks_or_slows() {
        let judge = |allowances: &[AllowanceState], rules: &[(Target, Rule)]| {
            let policy = Policy {
                allowances,
                ..policy(rules)
            };
            policy.judge(direct(1))
        };
        let home = Cause::Allowance(Some(HOME));
        assert_eq!(
            judge(&[used_up(Some(HOME), OnceUsed::Block)], &[]).blocked,
            Some(home)
        );
        assert_eq!(
            judge(&[used_up(Some(VPN), OnceUsed::Block)], &[]).blocked,
            None
        );
        assert_eq!(
            judge(&[used_up(Some(HOME), OnceUsed::Warn)], &[]),
            Verdict::default()
        );
        let slow = OnceUsed::Slow {
            down_limit: Some(5000),
            up_limit: None,
        };
        let verdict = judge(&[used_up(None, slow)], &[]);
        let limit = verdict.tightest(|l| l.down);
        assert_eq!(limit, Some((5000, Cause::Allowance(None))));
        // An allowed app still works; an allowed network does not outrank its
        // own allowance.
        let app = [(target(Some(1), None), access(Access::Allowed))];
        assert_eq!(
            judge(&[used_up(Some(HOME), OnceUsed::Block)], &app).blocked,
            None
        );
        let network = [(target(None, Some(HOME)), access(Access::Allowed))];
        let verdict = judge(&[used_up(Some(HOME), OnceUsed::Block)], &network);
        assert_eq!(verdict.blocked, Some(home));
        // Not used up yet.
        let mut early = used_up(Some(HOME), OnceUsed::Block);
        early.used = 99;
        assert_eq!(judge(&[early], &[]).blocked, None);
    }

    #[test]
    fn all_limits_apply_and_the_lowest_is_felt() {
        let rules = [
            (Target::EVERYTHING, down(9000)),
            (target(None, Some(HOME)), down(4000)),
            (target(Some(1), None), down(6000)),
            (target(Some(2), None), down(10)),
        ];
        let verdict = policy(&rules).judge(direct(1));
        assert_eq!(verdict.limits.len(), 3);
        let expected = (4000, Cause::Rule(target(None, Some(HOME))));
        assert_eq!(verdict.tightest(|l| l.down), Some(expected));
        assert_eq!(verdict.tightest(|l| l.up), None);
        let lan = Way {
            scope: Scope::Lan,
            ..direct(1)
        };
        assert!(policy(&rules).judge(lan).limits.is_empty());
    }

    #[test]
    fn rules_for_a_network_that_is_away_do_nothing() {
        let rules = [(target(Some(1), Some(77)), access(Access::Blocked))];
        assert_eq!(policy(&rules).judge(direct(1)), Verdict::default());
        let nowhere = Way {
            network: None,
            ..direct(1)
        };
        assert_eq!(policy(&rules).judge(nowhere), Verdict::default());
    }
    #[test]
    fn groups_come_between_apps_and_networks() {
        let any = |rules: &[(Target, Rule)], app| policy(rules).judge(direct(app)).blocked;
        let blocked = access(Access::Blocked);
        let allowed = access(Access::Allowed);
        let games = group(1, None);
        let rules = [(games, blocked)];
        assert_eq!(any(&rules, GAME), Some(Cause::Rule(games)));
        assert_eq!(any(&rules, 1), None, "not a member");
        assert_eq!(any(&rules, SERVICE), None, "left out");
        let one_out = [(games, blocked), (target(Some(GAME), None), allowed)];
        assert_eq!(any(&one_out, GAME), None);
        assert_eq!(any(&one_out, BOTH), Some(Cause::Rule(games)));
        let only_games = [
            (Target::EVERYTHING, blocked),
            (target(None, Some(HOME)), blocked),
            (games, allowed),
        ];
        assert_eq!(any(&only_games, GAME), None);
        assert!(any(&only_games, 1).is_some());
        assert!(any(&only_games, SERVICE).is_some(), "no exception either");
        let at_home = [(games, allowed), (group(1, Some(HOME)), blocked)];
        assert!(any(&at_home, GAME).is_some());
    }

    #[test]
    fn of_two_groups_the_one_that_blocks_wins() {
        for (first, second) in [
            (Access::Blocked, Access::Allowed),
            (Access::Allowed, Access::Blocked),
        ] {
            let rules = [
                (group(1, None), access(first)),
                (group(2, None), access(second)),
            ];
            assert!(policy(&rules).judge(direct(BOTH)).blocked.is_some());
        }
        let rules = [(group(1, None), down(1000)), (group(2, None), down(500))];
        let verdict = policy(&rules).judge(direct(BOTH));
        assert_eq!(verdict.limits.len(), 2, "both limits hold");
        let least = verdict.tightest(|l| l.down);
        assert_eq!(least, Some((500, Cause::Rule(group(2, None)))));
        // A group's rule is about all traffic, on the way to a proxy as well.
        let rules = [(group(1, None), access(Access::Blocked))];
        assert!(policy(&rules).judge(proxied(GAME)).blocked.is_some());
        let shared = [(group(1, None), down(1000))];
        let service = policy(&shared).judge(direct(SERVICE));
        assert_eq!(service.limits.len(), 1, "limits work for every member");
    }

    #[test]
    fn what_applies_is_always_in_the_same_order() {
        let key = |target| RuleKey {
            target,
            schedule: None,
        };
        let targets = [
            target(Some(2), Some(1)),
            target(Some(1), None),
            target(Some(2), None),
            group(2, None),
            Target::EVERYTHING,
            group(1, None),
            target(None, Some(HOME)),
        ];
        let rules = targets.map(|t| (key(t), down(5000)));
        let first = applying(&rules, (0, 0));
        assert!(first.is_sorted_by_key(|(t, _)| t.precision()));
        for _ in 0..20 {
            assert_eq!(applying(&rules, (0, 0)), first);
        }
    }
}
