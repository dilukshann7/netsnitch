//! Local calendar arithmetic. Every range the UI asks for starts here, so days
//! that are 23 or 25 hours long come out right.

use jiff::civil::Weekday;
use jiff::tz::TimeZone;
use jiff::{Timestamp, ToSpan, Zoned};
use netsnitch_protocol::{BUCKET_SECS, UnixTime};

/// The current moment, or a frozen one for screenshots and tests.
#[derive(Clone, Debug)]
pub enum Clock {
    System,
    Fixed(Zoned),
    /// Moved by hand, to see time pass in tests.
    #[cfg(test)]
    Hand(std::sync::Arc<std::sync::Mutex<Zoned>>),
}

impl Clock {
    pub fn now(&self) -> Zoned {
        match self {
            Self::System => Zoned::now(),
            Self::Fixed(at) => at.clone(),
            #[cfg(test)]
            Self::Hand(at) => at.lock().unwrap().clone(),
        }
    }
}

fn day_start(at: &Zoned) -> Zoned {
    at.start_of_day().unwrap_or_else(|_| at.clone())
}

/// Midnight `days` before today. Negative values look ahead.
fn midnight(now: &Zoned, days: i64) -> Zoned {
    let day = now.checked_sub(days.days()).unwrap_or_else(|_| now.clone());
    day_start(&day)
}

pub fn today(now: &Zoned) -> (UnixTime, UnixTime) {
    (seconds(&midnight(now, 0)), seconds(&midnight(now, -1)))
}

/// `days + 1` midnights ending with the one after today.
pub fn day_edges(now: &Zoned, days: i64) -> Vec<UnixTime> {
    (-1..days)
        .rev()
        .map(|ago| seconds(&midnight(now, ago)))
        .collect()
}

/// Edges every `step` seconds through one local day.
pub fn slots(from: UnixTime, to: UnixTime, step: i64) -> Vec<UnixTime> {
    let mut edges: Vec<_> = (0..)
        .map(|i| from + i * step)
        .take_while(|t| *t < to)
        .collect();
    edges.push(to);
    edges
}

/// Week edges, oldest first, ending with the start of next week.
pub fn week_edges(now: &Zoned, weeks: i64, first: Weekday) -> Vec<UnixTime> {
    let into_week = i64::from(now.weekday().since(first));
    (-1..weeks)
        .rev()
        .map(|ago| seconds(&midnight(now, into_week + ago * 7)))
        .collect()
}

/// Month edges, oldest first, ending with the start of next month.
pub fn month_edges(now: &Zoned, months: i64) -> Vec<UnixTime> {
    let first = now.first_of_month().unwrap_or_else(|_| now.clone());
    (-1..months)
        .rev()
        .map(|ago| {
            let month = first
                .checked_sub(ago.months())
                .unwrap_or_else(|_| first.clone());
            seconds(&day_start(&month))
        })
        .collect()
}

/// Edges `[yesterday, same time yesterday, today, now]`, both cut-offs rounded
/// down to a recorded bucket so the two spans are equally long. `None` in the
/// first quarter hour of a day, when there is nothing to compare.
pub fn versus_yesterday(now: &Zoned) -> Option<[UnixTime; 4]> {
    let today = midnight(now, 0);
    let yesterday = midnight(now, 1);
    let elapsed = (seconds(now) - seconds(&today)) / BUCKET_SECS * BUCKET_SECS;
    let cut = seconds(&yesterday) + elapsed;
    (elapsed > 0 && cut < seconds(&today)).then(|| {
        [
            seconds(&yesterday),
            cut,
            seconds(&today),
            seconds(&today) + elapsed,
        ]
    })
}

pub fn seconds(at: &Zoned) -> UnixTime {
    at.timestamp().as_second()
}

pub fn local(at: UnixTime, zone: &TimeZone) -> Zoned {
    Timestamp::from_second(at)
        .unwrap_or(Timestamp::UNIX_EPOCH)
        .to_zoned(zone.clone())
}

pub fn clock(at: UnixTime, zone: &TimeZone) -> String {
    local(at, zone).strftime("%H:%M").to_string()
}

/// `Today, 14:05`, `Yesterday, 09:30`, `Dec 3` or `Dec 3, 2025`.
pub fn friendly(at: UnixTime, now: &Zoned) -> String {
    let then = local(at, now.time_zone());
    let ago = seconds(now) - at;
    if (0..60).contains(&ago) {
        "Just now".into()
    } else if then.date() == now.date() {
        then.strftime("Today, %H:%M").to_string()
    } else if at >= seconds(&midnight(now, 1)) && at < seconds(&midnight(now, 0)) {
        then.strftime("Yesterday, %H:%M").to_string()
    } else if then.year() == now.year() {
        then.strftime("%b %-d").to_string()
    } else {
        then.strftime("%b %-d, %Y").to_string()
    }
}

pub fn greeting(now: &Zoned) -> &'static str {
    match now.hour() {
        5..12 => "Good morning",
        12..17 => "Good afternoon",
        _ => "Good evening",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> Zoned {
        text.parse().unwrap()
    }

    #[test]
    fn colombo_days_start_at_half_past_six_utc() {
        let now = at("2026-12-26T00:10[Asia/Colombo]");
        let (from, to) = today(&now);
        assert_eq!(from, at("2026-12-25T18:30[UTC]").timestamp().as_second());
        assert_eq!(to - from, 86_400);
        assert_eq!(from % BUCKET_SECS, 0);
    }

    #[test]
    fn days_change_length_with_daylight_saving() {
        let spring = day_edges(&at("2026-03-30T12:00[Europe/Berlin]"), 3);
        let hours: Vec<_> = spring.windows(2).map(|w| (w[1] - w[0]) / 3600).collect();
        assert_eq!(hours, [24, 23, 24]);
        let autumn = day_edges(&at("2026-10-25T12:00[Europe/Berlin]"), 1);
        assert_eq!(slots(autumn[0], autumn[1], 3600).len(), 26);
    }

    #[test]
    fn day_edges_cover_today_last() {
        let now = at("2026-12-26T10:00[Asia/Colombo]");
        let edges = day_edges(&now, 7);
        assert_eq!(edges.len(), 8);
        assert_eq!((edges[6], edges[7]), today(&now));
        assert!(edges.is_sorted());
    }

    #[test]
    fn weeks_and_months_end_in_the_future() {
        let now = at("2026-12-26T10:00[Asia/Colombo]"); // a Saturday
        let weeks = week_edges(&now, 4, Weekday::Monday);
        assert_eq!(weeks.len(), 5);
        assert_eq!(weeks[3], seconds(&at("2026-12-21T00:00[Asia/Colombo]")));
        assert_eq!(weeks[4], seconds(&at("2026-12-28T00:00[Asia/Colombo]")));
        let months = month_edges(&now, 12);
        assert_eq!(months.len(), 13);
        assert_eq!(months[0], seconds(&at("2026-01-01T00:00[Asia/Colombo]")));
        assert_eq!(months[12], seconds(&at("2027-01-01T00:00[Asia/Colombo]")));
    }

    #[test]
    fn a_month_end_does_not_skip_short_months() {
        let months = month_edges(&at("2026-03-31T10:00[Asia/Colombo]"), 2);
        assert_eq!(months[0], seconds(&at("2026-02-01T00:00[Asia/Colombo]")));
    }

    #[test]
    fn yesterday_is_compared_over_an_equal_span() {
        let edges = versus_yesterday(&at("2026-12-26T10:44[Asia/Colombo]")).unwrap();
        assert_eq!(edges[1] - edges[0], edges[3] - edges[2]);
        assert_eq!(edges[3] - edges[2], 10 * 3600 + 30 * 60);
        assert!(versus_yesterday(&at("2026-12-26T00:14[Asia/Colombo]")).is_none());
    }

    #[test]
    fn friendly_dates() {
        let now = at("2026-12-26T10:00[Asia/Colombo]");
        let text = |t: &str| friendly(seconds(&at(t)), &now);
        assert_eq!(text("2026-12-26T09:59:30[Asia/Colombo]"), "Just now");
        assert_eq!(text("2026-12-26T00:05[Asia/Colombo]"), "Today, 00:05");
        assert_eq!(text("2026-12-25T23:05[Asia/Colombo]"), "Yesterday, 23:05");
        assert_eq!(text("2026-12-03T09:00[Asia/Colombo]"), "Dec 3");
        assert_eq!(text("2025-12-03T09:00[Asia/Colombo]"), "Dec 3, 2025");
    }
}
