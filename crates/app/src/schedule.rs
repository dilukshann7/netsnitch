//! When scheduled rules apply, when that changes next, and both in words.

use jiff::civil::{Time, Weekday};
use jiff::{ToSpan, Zoned};
use netsnitch_protocol::Schedule;

pub const WEEKDAYS: u8 = 0b001_1111;
pub const WEEKEND: u8 = 0b110_0000;

/// Weekday, 0 being Monday, and minutes after midnight.
pub type Moment = (u8, u16);

pub fn moment(at: &Zoned) -> Moment {
    let weekday = at.weekday().to_monday_zero_offset() as u8;
    (weekday, at.hour() as u16 * 60 + at.minute() as u16)
}

/// The first moment after `now` that is `wanted`, if that ever comes. Only
/// the starts and ends of `schedules` are looked at, as nothing changes in
/// between.
pub fn next(
    schedules: impl IntoIterator<Item = Schedule>,
    now: &Zoned,
    wanted: impl Fn(Moment) -> bool,
) -> Option<Zoned> {
    // A week later everything repeats.
    const DAYS: i64 = 8;
    let mut minutes: Vec<_> = schedules.into_iter().flat_map(|s| [s.from, s.to]).collect();
    minutes.sort_unstable();
    minutes.dedup();
    if minutes.is_empty() {
        return None;
    }
    let zone = now.time_zone();
    let end = now.checked_add(DAYS.days()).ok()?;
    let mut turns = Vec::new();
    for day in 0..=DAYS {
        let Ok(date) = now.date().checked_add(day.days()) else {
            break;
        };
        for minute in &minutes {
            let time = Time::constant((minute / 60) as i8, (minute % 60) as i8, 0, 0);
            // The night the clocks go back has some times twice.
            let at = zone.to_ambiguous_zoned(date.to_datetime(time));
            turns.extend(at.clone().earlier().ok().into_iter().chain(at.later().ok()));
        }
    }
    // Times skipped by a clock change begin when the clock jumps past them.
    let jumps = zone.following(now.timestamp()).map(|t| t.timestamp());
    let jumps = jumps.take_while(|at| *at < end.timestamp());
    turns.extend(jumps.map(|at| at.to_zoned(zone.clone())));
    turns.retain(|at| at > now);
    turns.sort();
    turns.into_iter().find(|at| wanted(moment(at)))
}

/// Where a schedule stands.
#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// It covers the whole week.
    Always,
    Until(Zoned),
    From(Zoned),
}

pub fn state(schedule: Schedule, now: &Zoned) -> State {
    let (weekday, minute) = moment(now);
    let active = schedule.is_active(weekday, minute);
    match next([schedule], now, |(w, m)| schedule.is_active(w, m) != active) {
        Some(at) if active => State::Until(at),
        Some(at) => State::From(at),
        None => State::Always,
    }
}

/// `17:00`, `midnight`, `Mon 09:00` or `next Mon 09:00`, always ahead of now.
pub fn point(at: &Zoned, now: &Zoned) -> String {
    let days = (at.date() - now.date()).get_days();
    let midnight = at.hour() == 0 && at.minute() == 0;
    let text = match days {
        1 if midnight => return "midnight".into(),
        0 => at.strftime("%H:%M"),
        7.. => at.strftime("next %a %H:%M"),
        _ => at.strftime("%a %H:%M"),
    };
    text.to_string()
}

/// Weekdays as numbers from 0 for Monday, in the order they are used here.
pub fn week(first: Weekday) -> impl Iterator<Item = u8> {
    let first = first.to_monday_zero_offset() as u8;
    (0..7).map(move |i| (first + i) % 7)
}

/// `Weekdays`, `Every day`, `Mondays`, `Mon to Thu` or `Mon, Wed and Fri`.
pub fn days(days: u8, first: Weekday) -> String {
    match days {
        Schedule::EVERY_DAY => return "Every day".into(),
        WEEKDAYS => return "Weekdays".into(),
        WEEKEND => return "Weekends".into(),
        _ => {}
    }
    let on = |day: u8| days & 1 << day != 0;
    let chosen: Vec<_> = week(first).filter(|d| on(*d)).collect();
    let short = |day: &u8| &crate::allowance::WEEKDAYS[usize::from(*day)][..3];
    let in_a_row = chosen.windows(2).all(|w| (w[0] + 1) % 7 == w[1]);
    match &chosen[..] {
        [] => "Never".into(),
        [day] => format!("{}s", crate::allowance::WEEKDAYS[usize::from(*day)]),
        [from, .., to] if in_a_row && chosen.len() > 2 => {
            format!("{} to {}", short(from), short(to))
        }
        [rest @ .., last] => {
            let rest: Vec<_> = rest.iter().map(short).collect();
            format!("{} and {}", rest.join(", "), short(last))
        }
    }
}

pub fn clock(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

/// `Weekdays 09:00–17:00`, for lists.
pub fn short(schedule: Schedule, first: Weekday) -> String {
    let days = days(schedule.days, first);
    match (schedule.from, schedule.to) {
        (0, 0) => format!("{days}, all day"),
        (from, to) => format!("{days} {}–{}", clock(from), clock(to)),
    }
}

/// `Every day from 22:00 to 06:00 the next day`.
pub fn sentence(schedule: Schedule, first: Weekday) -> String {
    let days = days(schedule.days, first);
    let (from, to) = (clock(schedule.from), clock(schedule.to));
    match (schedule.from, schedule.to) {
        (0, 0) => format!("{days}, all day"),
        (_, 0) => format!("{days} from {from} to midnight"),
        (a, b) if a < b => format!("{days} from {from} to {to}"),
        _ => format!("{days} from {from} to {to} the next day"),
    }
}

/// The same in the middle of a sentence. Names of days keep their capital.
pub fn lower(text: &str) -> String {
    for word in ["Weekdays", "Weekends", "Every"] {
        if let Some(rest) = text.strip_prefix(word) {
            return word.to_lowercase() + rest;
        }
    }
    text.to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Zoned {
        text.parse().unwrap()
    }

    fn schedule(days: u8, from: u16, to: u16) -> Schedule {
        Schedule {
            days,
            from: from / 100 * 60 + from % 100,
            to: to / 100 * 60 + to % 100,
        }
    }

    fn told(schedule: Schedule, now: &str) -> String {
        let now = at(now);
        match state(schedule, &now) {
            State::Always => "always".into(),
            State::Until(end) => format!("until {}", point(&end, &now)),
            State::From(start) => format!("from {}", point(&start, &now)),
        }
    }

    #[test]
    fn office_hours_come_and_go() {
        // December 26, 2026 is a Saturday.
        let office = schedule(WEEKDAYS, 900, 1700);
        let told = |now: &str| told(office, &format!("2026-12-{now}[Asia/Colombo]"));
        assert_eq!(told("25T08:59:59"), "from 09:00");
        assert_eq!(told("25T09:00"), "until 17:00");
        assert_eq!(told("25T16:59:59"), "until 17:00");
        assert_eq!(told("25T17:00"), "from Mon 09:00");
        assert_eq!(told("26T14:42"), "from Mon 09:00");
        assert_eq!(told("28T17:00"), "from Tue 09:00");
    }

    #[test]
    fn nights_run_into_the_next_week() {
        let sunday = schedule(1 << 6, 2200, 600);
        let told = |now: &str| told(sunday, &format!("2026-12-{now}[Asia/Colombo]"));
        assert_eq!(told("27T21:00"), "from 22:00");
        assert_eq!(told("27T23:00"), "until Mon 06:00");
        assert_eq!(told("28T05:00"), "until 06:00");
        assert_eq!(told("28T06:00"), "from Sun 22:00");
        let mondays = schedule(1, 900, 1000);
        let monday = "2026-12-28T12:00[Asia/Colombo]";
        assert_eq!(self::told(mondays, monday), "from next Mon 09:00");
    }

    #[test]
    fn whole_days_join_up() {
        let weekend = schedule(WEEKEND, 0, 0);
        assert_eq!(told(weekend, "2026-12-26T14:42[UTC]"), "until Mon 00:00");
        assert_eq!(told(weekend, "2026-12-27T14:42[UTC]"), "until midnight");
        let all = schedule(Schedule::EVERY_DAY, 0, 0);
        assert_eq!(told(all, "2026-12-26T14:42[UTC]"), "always");
        let from_noon = schedule(Schedule::EVERY_DAY, 1200, 1200);
        assert_eq!(told(from_noon, "2026-12-26T14:42[UTC]"), "always");
    }

    #[test]
    fn clock_changes_are_seen_through() {
        // In Berlin 02:00 to 03:00 is skipped on March 28, 2027 ...
        let early = schedule(Schedule::EVERY_DAY, 230, 500);
        let now = at("2027-03-28T01:30[Europe/Berlin]");
        let State::From(start) = state(early, &now) else {
            panic!("it has not begun");
        };
        assert_eq!(start, at("2027-03-28T03:00[Europe/Berlin]"));
        // ... and happens twice on October 31.
        let hour = schedule(Schedule::EVERY_DAY, 200, 230);
        let now = at("2027-10-31T02:10+02:00[Europe/Berlin]");
        let State::Until(end) = state(hour, &now) else {
            panic!("it is on");
        };
        assert_eq!(end, at("2027-10-31T02:30+02:00[Europe/Berlin]"));
        let State::From(again) = state(hour, &end) else {
            panic!("it is over");
        };
        assert_eq!(again, at("2027-10-31T02:00+01:00[Europe/Berlin]"));
    }

    #[test]
    fn schedules_read_naturally() {
        let monday = |s| sentence(s, Weekday::Monday);
        let weekdays = schedule(WEEKDAYS, 900, 1700);
        assert_eq!(monday(weekdays), "Weekdays from 09:00 to 17:00");
        let nights = schedule(Schedule::EVERY_DAY, 2200, 600);
        assert_eq!(monday(nights), "Every day from 22:00 to 06:00 the next day");
        assert_eq!(
            monday(schedule(WEEKEND, 1800, 0)),
            "Weekends from 18:00 to midnight"
        );
        assert_eq!(monday(schedule(1 << 4, 0, 0)), "Fridays, all day");
        assert_eq!(
            monday(schedule(1 << 4, 1200, 1200)),
            "Fridays from 12:00 to 12:00 the next day"
        );
        assert_eq!(short(weekdays, Weekday::Monday), "Weekdays 09:00–17:00");
        assert_eq!(lower("Weekdays 09:00–17:00"), "weekdays 09:00–17:00");
        assert_eq!(lower("Mon and Tue"), "Mon and Tue");
    }

    #[test]
    fn days_follow_the_first_day_of_the_week() {
        assert_eq!(days(0b001_0101, Weekday::Monday), "Mon, Wed and Fri");
        assert_eq!(days(0b100_0001, Weekday::Monday), "Mon and Sun");
        assert_eq!(days(0b100_0001, Weekday::Sunday), "Sun and Mon");
        assert_eq!(days(0b100_0011, Weekday::Sunday), "Sun to Tue");
        assert_eq!(days(0b000_1111, Weekday::Monday), "Mon to Thu");
        let order: Vec<_> = week(Weekday::Sunday).collect();
        assert_eq!(order, [6, 0, 1, 2, 3, 4, 5]);
    }
}
