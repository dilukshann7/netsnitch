//! Data allowances: when they start over, how far along they are, and how all
//! of that is said.

use jiff::civil::Date;
use jiff::{ToSpan, Zoned};
use netsnitch_protocol::{AllowanceState, Counted, OnceUsed, Period, UnixTime};

use crate::format;
use crate::time;
use crate::timeframe::Calendar;

/// The period `cal.now` falls in. Its end is the start of the next one.
pub fn bounds(period: Period, cal: &Calendar) -> (UnixTime, UnixTime) {
    let now = cal.seconds();
    match period {
        Period::Day => (cal.day_start(now), cal.day_after(now, 1)),
        Period::Week { starts } => {
            let today = cal.now.weekday().to_monday_zero_offset();
            let into = (i64::from(today) - i64::from(starts)).rem_euclid(7);
            (cal.day_after(now, -into), cal.day_after(now, 7 - into))
        }
        Period::Month { day } => {
            let this = month_start(&cal.now, 0, day);
            let edges = if cal.now.date() >= this {
                (this, month_start(&cal.now, 1, day))
            } else {
                (month_start(&cal.now, -1, day), this)
            };
            let midnight = |date: Date| {
                let zone = cal.now.time_zone().clone();
                date.to_zoned(zone).map_or(now, |z| time::seconds(&z))
            };
            (midnight(edges.0), midnight(edges.1))
        }
    }
}

/// The day a period starts in the month `months` from now. Months without a
/// 29th, 30th or 31st start on their last day instead.
fn month_start(now: &Zoned, months: i64, day: u8) -> Date {
    let first = now.date().first_of_month();
    let first = first.checked_add(months.months()).unwrap_or(first);
    let day = (day.max(1) as i8).min(first.days_in_month());
    first
        .checked_add(i64::from(day - 1).days())
        .unwrap_or(first)
}

/// Where a period stands.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outlook {
    /// 1.0 is used up.
    pub share: f64,
    pub left: u64,
    /// What this adds up to by the end if it goes on like this. Only once
    /// enough of the period is over for that to be a fair guess.
    pub projected: Option<u64>,
}

pub fn outlook(state: &AllowanceState, now: UnixTime) -> Outlook {
    const FAIR: f64 = 0.15;
    let bytes = state.allowance.bytes.max(1);
    let length = (state.period_end - state.period_start).max(1) as f64;
    let passed = (now - state.period_start) as f64 / length;
    let fair = (FAIR..1.0).contains(&passed) && !state.is_used_up();
    Outlook {
        share: state.used as f64 / bytes as f64,
        left: bytes.saturating_sub(state.used),
        projected: fair.then_some((state.used as f64 / passed) as u64),
    }
}

/// `at midnight` or `in 6 days, on Jan 1`.
pub fn starts_over(end: UnixTime, cal: &Calendar) -> String {
    let end = cal.at(end);
    let days = (end.date() - cal.now.date()).get_days();
    if days <= 1 {
        "at midnight".into()
    } else {
        format!("in {days} days, on {}", end.strftime("%b %-d"))
    }
}

pub const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// `per day`, `per week` or `per month`.
pub fn per(period: Period) -> &'static str {
    match period {
        Period::Day => "per day",
        Period::Week { .. } => "per week",
        Period::Month { .. } => "per month",
    }
}

/// ` of download` where not all traffic counts.
pub fn counted(counted: Counted) -> &'static str {
    match counted {
        Counted::Total => "",
        Counted::Download => " of download",
        Counted::Upload => " of upload",
    }
}

pub fn once_used(what: OnceUsed) -> String {
    match what {
        OnceUsed::Warn => "Warns when it is used up".into(),
        OnceUsed::Block => "Blocks the internet when it is used up".into(),
        OnceUsed::Slow {
            down_limit,
            up_limit,
        } => format!(
            "Slows down to {} when it is used up",
            limits(down_limit, up_limit)
        ),
    }
}

/// `↓ 1 MB/s ↑ 256 KB/s`.
pub fn limits(down: Option<u64>, up: Option<u64>) -> String {
    let parts = [("↓", down), ("↑", up)];
    let parts = parts
        .iter()
        .filter_map(|(arrow, limit)| limit.map(|v| format!("{arrow} {}", format::limit(v))));
    parts.collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::Weekday;
    use netsnitch_protocol::Allowance;

    fn cal(now: &str) -> Calendar {
        Calendar {
            now: now.parse().unwrap(),
            first_weekday: Weekday::Sunday,
            since: 0,
        }
    }

    /// Start and end as local dates, checked to be midnights.
    fn dates(period: Period, now: &str) -> (String, String) {
        let cal = cal(now);
        let (start, end) = bounds(period, &cal);
        let date = |at: UnixTime| {
            assert_eq!(cal.day_start(at), at, "{now}");
            cal.at(at).date().to_string()
        };
        assert!(start <= cal.seconds() && cal.seconds() < end, "{now}");
        (date(start), date(end))
    }

    fn is(actual: (String, String), start: &str, end: &str) {
        assert_eq!((actual.0.as_str(), actual.1.as_str()), (start, end));
    }

    #[test]
    fn days_and_weeks_turn_over_at_local_midnight() {
        let night = "2026-12-26T00:10[Asia/Colombo]"; // still the 25th in UTC
        is(dates(Period::Day, night), "2026-12-26", "2026-12-27");
        let from = |starts| Period::Week { starts };
        is(dates(from(5), night), "2026-12-26", "2027-01-02");
        is(dates(from(6), night), "2026-12-20", "2026-12-27");
        is(dates(from(0), night), "2026-12-21", "2026-12-28");
        let dst = "2026-10-25T12:00[Europe/Berlin]";
        is(dates(Period::Day, dst), "2026-10-25", "2026-10-26");
        let (start, end) = bounds(Period::Day, &cal(dst));
        assert_eq!(end - start, 25 * 3600);
    }

    #[test]
    fn months_can_start_on_any_day() {
        let day = |day| Period::Month { day };
        let now = "2026-12-26T14:42[Asia/Colombo]";
        is(dates(day(1), now), "2026-12-01", "2027-01-01");
        is(dates(day(26), now), "2026-12-26", "2027-01-26");
        is(dates(day(27), now), "2026-11-27", "2026-12-27");
        // Short months start on their last day, and the next one recovers.
        is(
            dates(day(31), "2026-02-10T09:00[Asia/Colombo]"),
            "2026-01-31",
            "2026-02-28",
        );
        is(
            dates(day(31), "2026-02-28T00:00[Asia/Colombo]"),
            "2026-02-28",
            "2026-03-31",
        );
        is(
            dates(day(31), "2026-04-30T09:00[Asia/Colombo]"),
            "2026-04-30",
            "2026-05-31",
        );
        is(
            dates(day(30), "2028-02-29T09:00[Asia/Colombo]"),
            "2028-02-29",
            "2028-03-30",
        );
        is(
            dates(day(31), "2027-01-01T00:00[Asia/Colombo]"),
            "2026-12-31",
            "2027-01-31",
        );
    }

    fn state(used: u64, passed: f64) -> (AllowanceState, UnixTime) {
        let state = AllowanceState {
            network: None,
            allowance: Allowance {
                bytes: 1000,
                counted: Counted::Total,
                period: Period::Day,
                once_used: OnceUsed::Warn,
                already_used: 0,
            },
            used,
            period_start: 0,
            period_end: 86_400,
        };
        (state, (86_400.0 * passed) as UnixTime)
    }

    #[test]
    fn projections_wait_until_they_are_fair() {
        let look = |used, passed| {
            let (state, now) = state(used, passed);
            outlook(&state, now)
        };
        assert_eq!(look(100, 0.05).projected, None);
        assert_eq!(look(250, 0.25).projected, Some(1000));
        assert_eq!(look(250, 0.25).left, 750);
        let over = look(1200, 0.5);
        assert_eq!((over.left, over.projected), (0, None));
        assert!(over.share > 1.0);
    }

    #[test]
    fn words_for_the_next_start() {
        let cal = cal("2026-12-26T14:42[Asia/Colombo]");
        let end = |period| starts_over(bounds(period, &cal).1, &cal);
        assert_eq!(end(Period::Day), "at midnight");
        assert_eq!(end(Period::Month { day: 1 }), "in 6 days, on Jan 1");
        assert_eq!(end(Period::Week { starts: 0 }), "in 2 days, on Dec 28");
    }
}
