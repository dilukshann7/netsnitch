use std::collections::HashMap;

use crate::{Access, Rule, RuleKey, Schedule, Target};

const DAY: u16 = 24 * 60;

impl Schedule {
    pub const EVERY_DAY: u8 = 0b111_1111;

    /// At least one day, and times that exist.
    pub fn is_valid(&self) -> bool {
        self.days != 0 && self.days <= Self::EVERY_DAY && self.from < DAY && self.to < DAY
    }

    /// Whether it applies at `minute` after midnight on `weekday`, where 0 is
    /// Monday.
    pub fn is_active(&self, weekday: u8, minute: u16) -> bool {
        let begins = |weekday: u8| self.days & 1 << (weekday % 7) != 0;
        if self.from < self.to {
            return begins(weekday) && (self.from..self.to).contains(&minute);
        }
        // Runs into the next day, so this may be the end of yesterday's.
        begins(weekday) && minute >= self.from || begins(weekday + 6) && minute < self.to
    }
}

/// The rules that apply at a given time, one per target.
///
/// While a scheduled rule applies, what it sets takes the place of what the
/// target's rule for all the time says. Where several scheduled rules for one
/// target overlap, the lowest limits apply, and a block beats an exception.
pub fn active_rules<'a>(
    rules: impl IntoIterator<Item = (&'a RuleKey, &'a Rule)>,
    weekday: u8,
    minute: u16,
) -> HashMap<Target, Rule> {
    let mut always: HashMap<Target, Rule> = HashMap::new();
    let mut scheduled: HashMap<Target, Rule> = HashMap::new();
    for (key, rule) in rules {
        match key.schedule {
            None => _ = always.insert(key.target, *rule),
            Some(schedule) if schedule.is_active(weekday, minute) => {
                let sum = scheduled.entry(key.target).or_default();
                sum.down_limit = lower(sum.down_limit, rule.down_limit);
                sum.up_limit = lower(sum.up_limit, rule.up_limit);
                sum.access = match (sum.access, rule.access) {
                    (Access::Blocked, _) | (_, Access::Blocked) => Access::Blocked,
                    (Access::Unset, access) | (access, _) => access,
                };
            }
            Some(_) => {}
        }
    }
    for (target, now) in scheduled {
        let rule = always.entry(target).or_default();
        rule.down_limit = now.down_limit.or(rule.down_limit);
        rule.up_limit = now.up_limit.or(rule.up_limit);
        if now.access != Access::Unset {
            rule.access = now.access;
        }
    }
    always
}

fn lower(a: Option<u64>, b: Option<u64>) -> Option<u64> {
    a.into_iter().chain(b).min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Subject;

    const MONDAY: u8 = 0;
    const FRIDAY: u8 = 4;
    const SATURDAY: u8 = 5;
    const SUNDAY: u8 = 6;
    const WEEKDAYS: u8 = 0b001_1111;

    fn at(hour: u16, minute: u16) -> u16 {
        hour * 60 + minute
    }

    fn schedule(days: u8, from: u16, to: u16) -> Schedule {
        Schedule { days, from, to }
    }

    #[test]
    fn office_hours() {
        let office = schedule(WEEKDAYS, at(9, 0), at(17, 0));
        assert!(!office.is_active(MONDAY, at(8, 59)));
        assert!(office.is_active(MONDAY, at(9, 0)));
        assert!(office.is_active(FRIDAY, at(16, 59)));
        assert!(!office.is_active(FRIDAY, at(17, 0)));
        assert!(!office.is_active(SATURDAY, at(12, 0)));
    }

    #[test]
    fn a_night_belongs_to_the_day_it_begins_on() {
        let nights = schedule(1 << SUNDAY, at(22, 0), at(6, 0));
        assert!(nights.is_active(SUNDAY, at(23, 0)));
        assert!(
            nights.is_active(MONDAY, at(5, 59)),
            "across the end of the week"
        );
        assert!(!nights.is_active(MONDAY, at(6, 0)));
        assert!(!nights.is_active(MONDAY, at(23, 0)));
        assert!(!nights.is_active(SUNDAY, at(5, 0)));
    }

    #[test]
    fn whole_days() {
        let weekend = schedule(1 << SATURDAY | 1 << SUNDAY, 0, 0);
        for minute in [0, at(12, 0), at(23, 59)] {
            assert!(weekend.is_active(SATURDAY, minute) && weekend.is_active(SUNDAY, minute));
            assert!(!weekend.is_active(FRIDAY, minute) && !weekend.is_active(MONDAY, minute));
        }
        let from_noon = schedule(1 << FRIDAY, at(12, 0), at(12, 0));
        assert!(
            from_noon.is_active(FRIDAY, at(12, 0)) && from_noon.is_active(SATURDAY, at(11, 59))
        );
        assert!(!from_noon.is_active(FRIDAY, at(11, 59)));
        assert!(!from_noon.is_active(SATURDAY, at(12, 0)));
    }

    #[test]
    fn only_real_schedules_are_valid() {
        assert!(schedule(1, 0, 0).is_valid() && schedule(127, 1439, 1439).is_valid());
        for wrong in [
            schedule(0, 0, 60),
            schedule(128, 0, 60),
            schedule(1, 1440, 0),
        ] {
            assert!(!wrong.is_valid());
        }
    }

    #[test]
    fn a_scheduled_rule_takes_over_what_it_sets() {
        let target = Target::app(1);
        let key = |schedule| RuleKey { target, schedule };
        let rule = |down, up, access| Rule {
            down_limit: down,
            up_limit: up,
            access,
        };
        let night = Some(schedule(Schedule::EVERY_DAY, at(22, 0), at(6, 0)));
        let late = Some(schedule(Schedule::EVERY_DAY, at(23, 0), at(1, 0)));
        let rules = [
            (key(None), rule(Some(1000), Some(100), Access::Blocked)),
            (key(night), rule(Some(5000), None, Access::Allowed)),
            (key(late), rule(Some(3000), None, Access::Blocked)),
        ];
        let now = |hour| {
            let active = active_rules(rules.iter().map(|(k, r)| (k, r)), MONDAY, at(hour, 30));
            assert_eq!(active.len(), 1);
            active[&target]
        };
        assert_eq!(now(12), rule(Some(1000), Some(100), Access::Blocked));
        assert_eq!(now(22), rule(Some(5000), Some(100), Access::Allowed));
        assert_eq!(now(23), rule(Some(3000), Some(100), Access::Blocked));
        let only_night = [(key(night), rule(Some(5000), None, Access::Unset))];
        let at_noon = active_rules(only_night.iter().map(|(k, r)| (k, r)), MONDAY, at(12, 0));
        assert!(at_noon.is_empty());
    }

    #[test]
    fn precise_targets_win() {
        let target = |subject, network| Target { subject, network };
        let covering = [
            target(Subject::Everything, None),
            target(Subject::Everything, Some(2)),
            target(Subject::Group(7), None),
            target(Subject::Group(7), Some(2)),
            target(Subject::App(1), None),
            target(Subject::App(1), Some(2)),
        ];
        assert!(covering.is_sorted_by(|a, b| a.precision() < b.precision()));
        assert!(covering.iter().all(|t| t.covers(1, &[7], Some(2))));
        assert!(!target(Subject::Everything, Some(2)).covers(1, &[7], None));
        assert!(!target(Subject::App(1), Some(2)).covers(1, &[], Some(3)));
        assert!(!target(Subject::App(1), None).covers(4, &[7], Some(2)));
        assert!(!target(Subject::Group(7), None).covers(1, &[8], Some(2)));
    }
}
