//! The spans of time an analysis can cover: naming them, moving through them,
//! cutting them into bars and finding what to compare them with.

use jiff::civil::Weekday;
use jiff::{ToSpan, Zoned};
use netsnitch_protocol::{BUCKET_SECS, MINUTE_RETENTION_SECS, UnixTime};

use crate::time;

const MINUTE: i64 = 60;
const HOUR: i64 = 3600;
const DAY: i64 = 86_400;

/// The moment and the local customs all of this depends on.
#[derive(Clone, Debug)]
pub struct Calendar {
    pub now: Zoned,
    pub first_weekday: Weekday,
    /// When recording began.
    pub since: UnixTime,
}

impl Calendar {
    pub fn seconds(&self) -> UnixTime {
        time::seconds(&self.now)
    }

    pub fn at(&self, at: UnixTime) -> Zoned {
        time::local(at, self.now.time_zone())
    }

    pub fn day_start(&self, at: UnixTime) -> UnixTime {
        let local = self.at(at);
        local.start_of_day().map_or(at, |z| time::seconds(&z))
    }

    /// Midnight `days` after the day `at` falls on.
    pub fn day_after(&self, at: UnixTime, days: i64) -> UnixTime {
        let day = self.at(at).checked_add(days.days());
        day.map_or(at, |z| self.day_start(time::seconds(&z)))
    }

    fn is_midnight(&self, at: UnixTime) -> bool {
        self.day_start(at) == at
    }

    /// The finest time that can still be told apart at `at`: a minute for the
    /// last two days, a quarter of an hour before that.
    pub fn finest(&self, at: UnixTime) -> i64 {
        // A little early, because the service checks against its own clock.
        if at >= self.seconds() - MINUTE_RETENTION_SECS + 5 * MINUTE {
            MINUTE
        } else {
            BUCKET_SECS
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Timeframe {
    LastHour,
    SixHours,
    #[default]
    Today,
    Yesterday,
    Week,
    Month,
    ThisMonth,
    Weeks,
    Year,
    Ever,
    Fixed {
        from: UnixTime,
        to: UnixTime,
    },
}

impl Timeframe {
    pub const PRESETS: [(Self, &'static str); 10] = [
        (Self::LastHour, "Last hour"),
        (Self::SixHours, "Last 6 hours"),
        (Self::Today, "Today"),
        (Self::Yesterday, "Yesterday"),
        (Self::Week, "Last 7 days"),
        (Self::Month, "Last 30 days"),
        (Self::ThisMonth, "This month"),
        (Self::Weeks, "Last 12 weeks"),
        (Self::Year, "Last 12 months"),
        (Self::Ever, "All time"),
    ];

    /// Start and end. The end lies ahead of now while the timeframe still runs.
    pub fn range(self, cal: &Calendar) -> (UnixTime, UnixTime) {
        let now = &cal.now;
        let ends = |edges: Vec<UnixTime>| (edges[0], edges[edges.len() - 1]);
        let sliding = |span: i64, step: i64| {
            let to = cal.seconds().div_euclid(step) * step + step;
            (to - span, to)
        };
        match self {
            Self::LastHour => sliding(HOUR, MINUTE),
            Self::SixHours => sliding(6 * HOUR, 5 * MINUTE),
            Self::Today => time::today(now),
            Self::Yesterday => {
                let edges = time::day_edges(now, 2);
                (edges[0], edges[1])
            }
            Self::Week => ends(time::day_edges(now, 7)),
            Self::Month => ends(time::day_edges(now, 30)),
            Self::ThisMonth => ends(time::month_edges(now, 1)),
            Self::Weeks => ends(time::week_edges(now, 12, cal.first_weekday)),
            Self::Year => ends(time::month_edges(now, 12)),
            Self::Ever => (
                cal.day_start(cal.since.min(cal.seconds())),
                time::today(now).1,
            ),
            // One that was open for days may start at a minute that is no
            // longer kept apart from its neighbors.
            Self::Fixed { from, to } => fit(from, to, cal),
        }
    }

    /// The preset that covers exactly this span, or the span itself.
    pub fn of(from: UnixTime, to: UnixTime, cal: &Calendar) -> Self {
        let mut presets = Self::PRESETS.iter().map(|(preset, _)| *preset);
        presets
            .find(|p| *p != Self::Ever && p.range(cal) == (from, to))
            .unwrap_or(Self::Fixed { from, to })
    }

    /// The timeframe as long as this one, right before (-1) or after (1) it.
    /// `None` where there is nothing to see: the future, or before recording.
    pub fn step(self, by: i64, cal: &Calendar) -> Option<Self> {
        if self == Self::Ever {
            return None;
        }
        let (from, to) = self.range(cal);
        let (from, to) = shift(from, to, by, cal);
        (from < cal.seconds() && to > cal.since).then(|| Self::of(from, to, cal))
    }

    pub fn label(self, cal: &Calendar) -> String {
        let mut presets = Self::PRESETS.iter();
        match (self, presets.find(|(p, _)| *p == self)) {
            (Self::Fixed { from, to }, _) => span_label(from, to, cal),
            (_, Some((_, label))) => (*label).into(),
            (_, None) => String::new(),
        }
    }
}

/// Moves a span by its own length. Whole months move by months and whole days
/// by days, so a day with a clock change still lines up with the day before.
fn shift(from: UnixTime, to: UnixTime, by: i64, cal: &Calendar) -> (UnixTime, UnixTime) {
    let (a, b) = (cal.at(from), cal.at(to));
    if !cal.is_midnight(from) || !cal.is_midnight(to) {
        let length = to - from;
        return (from + by * length, to + by * length);
    }
    if a.day() == 1 && b.day() == 1 {
        let months = (i64::from(b.year()) - i64::from(a.year())) * 12 + i64::from(b.month())
            - i64::from(a.month());
        let moved = |z: &Zoned| {
            let z = z.checked_add((by * months).months());
            z.map_or(from, |z| cal.day_start(time::seconds(&z)))
        };
        return (moved(&a), moved(&b));
    }
    let days = i64::from((b.date() - a.date()).get_days());
    (cal.day_after(from, by * days), cal.day_after(to, by * days))
}

/// What a span can be compared with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Previous {
    /// The equally long span before it, cut short if the span still runs.
    Span { from: UnixTime, to: UnixTime },
    /// Hardly anything of the span is over yet.
    TooEarly,
    /// It starts at a minute that is no longer kept apart from its neighbors.
    TooFine,
}

pub fn previous(from: UnixTime, to: UnixTime, cal: &Calendar) -> Previous {
    let (start, end) = shift(from, to, -1, cal);
    let finest = cal.finest(start);
    if start.rem_euclid(finest) != 0 {
        return Previous::TooFine;
    }
    let end = if to > cal.seconds() {
        end.min(start + cal.seconds() - from)
    } else {
        end
    };
    let end = end.div_euclid(finest) * finest;
    if end <= start {
        return Previous::TooEarly;
    }
    Previous::Span {
        from: start,
        to: end,
    }
}

/// How long one bar is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Step {
    Minutes(i64),
    Hours(i64),
    Day,
    Week,
    Month,
}

impl Step {
    pub const ALL: [(Self, &'static str); 10] = [
        (Self::Minutes(1), "Minutes"),
        (Self::Minutes(5), "5 minutes"),
        (Self::Minutes(15), "15 minutes"),
        (Self::Minutes(30), "30 minutes"),
        (Self::Hours(1), "Hours"),
        (Self::Hours(3), "3 hours"),
        (Self::Hours(6), "6 hours"),
        (Self::Day, "Days"),
        (Self::Week, "Weeks"),
        (Self::Month, "Months"),
    ];

    /// Seconds, roughly for the calendar steps.
    fn length(self) -> i64 {
        match self {
            Self::Minutes(n) => n * MINUTE,
            Self::Hours(n) => n * HOUR,
            Self::Day => DAY,
            Self::Week => 7 * DAY,
            Self::Month => 30 * DAY,
        }
    }

    /// Steps that cut a span into a readable number of bars, finest first.
    pub fn choices(from: UnixTime, to: UnixTime, cal: &Calendar) -> Vec<Self> {
        let finest = cal.finest(from);
        let bars = |step: Self| (to - from + step.length() - 1) / step.length();
        Self::ALL
            .iter()
            .map(|(step, _)| *step)
            .filter(|s| s.length() >= finest && (2..=200).contains(&bars(*s)))
            .collect()
    }

    /// The step a span starts out with.
    pub fn natural(from: UnixTime, to: UnixTime, cal: &Calendar) -> Self {
        const COMFORTABLE: i64 = 75;
        if to - from > 300 * DAY {
            return Self::Month;
        }
        let fits = |s: &&Self| (to - from) / s.length() <= COMFORTABLE;
        let finest = Self::Minutes(cal.finest(from) / MINUTE);
        let choices = Self::choices(from, to, cal);
        choices.iter().find(fits).copied().unwrap_or(finest)
    }

    /// Where bars begin and end. Steps count from local midnight, week or
    /// month, so the first and the last bar can be shorter than the others.
    pub fn edges(self, from: UnixTime, to: UnixTime, cal: &Calendar) -> Vec<UnixTime> {
        let mut edges = vec![from];
        let mut push = |at: UnixTime| {
            if at > from && at < to {
                edges.push(at);
            }
        };
        match self {
            Self::Minutes(_) | Self::Hours(_) => {
                let mut day = cal.day_start(from);
                while day < to {
                    let next = cal.day_after(day, 1);
                    let mut at = day;
                    while at < next {
                        push(at);
                        at += self.length();
                    }
                    day = next;
                }
            }
            Self::Day | Self::Week => {
                let (days, back) = if self == Self::Week {
                    let into = cal.at(from).weekday().since(cal.first_weekday);
                    (7, i64::from(into))
                } else {
                    (1, 0)
                };
                let mut day = cal.day_after(from, -back);
                while day < to {
                    push(day);
                    day = cal.day_after(day, days);
                }
            }
            Self::Month => {
                let start = cal.at(from);
                let mut first = start.first_of_month().unwrap_or(start);
                while time::seconds(&first) < to {
                    push(cal.day_start(time::seconds(&first)));
                    match first.checked_add(1.month()) {
                        Ok(next) => first = next,
                        Err(_) => break,
                    }
                }
            }
        }
        edges.push(to);
        edges
    }
}

/// Labels under the bars, empty where there is no room for one.
pub fn axis_labels(edges: &[UnixTime], step: Step, bar_width: f32, cal: &Calendar) -> Vec<String> {
    let starts = &edges[..edges.len() - 1];
    let text = |at: UnixTime, pattern: &str| cal.at(at).strftime(pattern).to_string();
    match step {
        Step::Minutes(_) | Step::Hours(_) => {
            const EVERY: [i64; 11] = [
                5 * MINUTE,
                10 * MINUTE,
                15 * MINUTE,
                30 * MINUTE,
                HOUR,
                2 * HOUR,
                3 * HOUR,
                4 * HOUR,
                6 * HOUR,
                12 * HOUR,
                DAY,
            ];
            let several_days = edges[edges.len() - 1] - edges[0] > DAY + HOUR;
            let width = |every: i64| every as f32 / step.length() as f32 * bar_width;
            let every = EVERY.into_iter().find(|e| width(*e) >= 58.0);
            // Many days: every second, third ... midnight.
            let days = (58.0 / width(DAY)).ceil().max(1.0) as i64;
            starts
                .iter()
                .map(|at| {
                    let local = cal.at(*at);
                    let into = i64::from(local.hour()) * HOUR
                        + i64::from(local.minute()) * MINUTE
                        + i64::from(local.second());
                    if into == 0 && several_days {
                        let day = (cal.day_start(edges[0]) - at).div_euclid(DAY);
                        let shown = day % days == 0;
                        if shown {
                            text(*at, "%b %-d")
                        } else {
                            String::new()
                        }
                    } else if every.is_some_and(|e| into % e == 0) {
                        text(*at, "%H:%M")
                    } else {
                        String::new()
                    }
                })
                .collect()
        }
        Step::Day | Step::Week | Step::Month => {
            let room = if step == Step::Month { 40.0 } else { 54.0 };
            let every = ((room / bar_width).ceil() as usize).max(1);
            let last = starts.len() - 1;
            starts
                .iter()
                .enumerate()
                .map(|(i, at)| {
                    if !(last - i).is_multiple_of(every) {
                        String::new()
                    } else if step == Step::Month {
                        text(*at, "%b")
                    } else if step == Step::Day && starts.len() <= 10 {
                        text(*at, "%a %-d")
                    } else {
                        text(*at, "%b %-d")
                    }
                })
                .collect()
        }
    }
}

/// A span in as few words as say it exactly.
pub fn span_label(from: UnixTime, to: UnixTime, cal: &Calendar) -> String {
    let (a, b) = (cal.at(from), cal.at(to));
    let last = cal.at(to - 1);
    let year = |z: &Zoned| {
        if z.year() == cal.now.year() {
            String::new()
        } else {
            format!(", {}", z.year())
        }
    };
    let day = |z: &Zoned| z.strftime("%b %-d").to_string();
    let clock = |z: &Zoned| z.strftime("%H:%M").to_string();
    if cal.is_midnight(from) && cal.is_midnight(to) {
        if a.date() == last.date() {
            return format!("{}{}", a.strftime("%a, %b %-d"), year(&a));
        }
        let same_month = (a.year(), a.month()) == (last.year(), last.month());
        if same_month && a.day() == 1 && b.day() == 1 {
            return a.strftime("%B %Y").to_string();
        }
        if same_month {
            return format!("{} – {}{}", day(&a), last.day(), year(&a));
        }
        if a.year() != last.year() {
            return format!(
                "{}, {} – {}, {}",
                day(&a),
                a.year(),
                day(&last),
                last.year()
            );
        }
        return format!("{} – {}{}", day(&a), day(&last), year(&a));
    }
    if a.date() == last.date() {
        let end = if cal.is_midnight(to) {
            "24:00".into()
        } else {
            clock(&b)
        };
        return format!("{}{}, {} – {end}", day(&a), year(&a), clock(&a));
    }
    let point = |z: &Zoned| format!("{}{}, {}", day(z), year(z), clock(z));
    format!("{} – {}", point(&a), point(&b))
}

/// Widens a span typed by hand to times the service can answer for.
pub fn fit(from: UnixTime, to: UnixTime, cal: &Calendar) -> (UnixTime, UnixTime) {
    let finest = cal.finest(from);
    let from = from.div_euclid(finest) * finest;
    let to = (to + finest - 1).div_euclid(finest) * finest;
    (from, to.max(from + finest))
}

/// Reads `9:05`, `09:05`, `9` or `24:00` as minutes after midnight.
pub fn parse_clock(text: &str) -> Option<i64> {
    let (hours, minutes) = text.trim().split_once([':', '.']).unwrap_or((text, "0"));
    let hours: i64 = hours.trim().parse().ok()?;
    let minutes: i64 = minutes.trim().parse().ok()?;
    let valid = (0..60).contains(&minutes) && hours >= 0 && hours * 60 + minutes <= 24 * 60;
    valid.then_some(hours * 60 + minutes)
}

/// A date plus a wall-clock time, on days of any length.
pub fn moment(day: jiff::civil::Date, minutes: i64, cal: &Calendar) -> Option<UnixTime> {
    let day = day.checked_add((minutes / (24 * 60)).days()).ok()?;
    let minutes = minutes % (24 * 60);
    let time = jiff::civil::Time::new((minutes / 60) as i8, (minutes % 60) as i8, 0, 0).ok()?;
    let zone = cal.now.time_zone().clone();
    let at = day.to_datetime(time).to_zoned(zone).ok()?;
    Some(time::seconds(&at))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cal(now: &str) -> Calendar {
        Calendar {
            now: now.parse().unwrap(),
            first_weekday: Weekday::Monday,
            since: local("2026-01-10T09:00"),
        }
    }

    fn colombo() -> Calendar {
        cal("2026-12-26T14:42:10[Asia/Colombo]")
    }

    fn at(text: &str) -> UnixTime {
        time::seconds(&text.parse().unwrap())
    }

    fn local(text: &str) -> UnixTime {
        at(&format!("{text}[Asia/Colombo]"))
    }

    fn fixed(from: &str, to: &str) -> (UnixTime, UnixTime) {
        (local(from), local(to))
    }

    fn compared(from: &str, to: &str) -> Previous {
        let (from, to) = fixed(from, to);
        Previous::Span { from, to }
    }

    #[test]
    fn presets_cover_what_they_say() {
        let c = colombo();
        for (preset, from, to) in [
            (Timeframe::LastHour, "2026-12-26T13:43", "2026-12-26T14:43"),
            (Timeframe::SixHours, "2026-12-26T08:45", "2026-12-26T14:45"),
            (Timeframe::Today, "2026-12-26T00:00", "2026-12-27T00:00"),
            (Timeframe::Yesterday, "2026-12-25T00:00", "2026-12-26T00:00"),
            (Timeframe::Week, "2026-12-20T00:00", "2026-12-27T00:00"),
            (Timeframe::Month, "2026-11-27T00:00", "2026-12-27T00:00"),
            (Timeframe::ThisMonth, "2026-12-01T00:00", "2027-01-01T00:00"),
            (Timeframe::Weeks, "2026-10-05T00:00", "2026-12-28T00:00"),
            (Timeframe::Year, "2026-01-01T00:00", "2027-01-01T00:00"),
            (Timeframe::Ever, "2026-01-10T00:00", "2026-12-27T00:00"),
        ] {
            assert_eq!(preset.range(&c), fixed(from, to), "{preset:?}");
        }
    }

    #[test]
    fn arrows_walk_through_time_and_back() {
        let c = colombo();
        let back = |t: Timeframe| t.step(-1, &c).unwrap();
        assert_eq!(back(Timeframe::Today), Timeframe::Yesterday);
        assert_eq!(Timeframe::Yesterday.step(1, &c), Some(Timeframe::Today));
        assert_eq!(Timeframe::Today.step(1, &c), None, "the future");
        assert_eq!(Timeframe::Ever.step(-1, &c), None);
        let november = back(Timeframe::ThisMonth);
        assert_eq!(november.label(&c), "November 2026");
        assert_eq!(back(november).label(&c), "October 2026");
        assert_eq!(november.step(1, &c), Some(Timeframe::ThisMonth));
        assert_eq!(back(Timeframe::Week).label(&c), "Dec 13 – 19");
        let hour = back(Timeframe::LastHour);
        assert_eq!(hour.label(&c), "Dec 26, 12:43 – 13:43");
        let (from, to) = fixed("2026-01-10T00:00", "2026-01-11T00:00");
        let first = Timeframe::Fixed { from, to };
        assert_eq!(first.step(-1, &c), None, "before recording began");
        let mut walk = Timeframe::Month;
        for _ in 0..5 {
            walk = back(walk);
        }
        for _ in 0..5 {
            walk = walk.step(1, &c).unwrap();
        }
        assert_eq!(walk, Timeframe::Month);
    }

    #[test]
    fn a_running_timeframe_is_compared_up_to_the_same_point() {
        let c = colombo();
        for (preset, from, to) in [
            (Timeframe::Today, "2026-12-25T00:00", "2026-12-25T14:42"),
            (Timeframe::Yesterday, "2026-12-24T00:00", "2026-12-25T00:00"),
            (Timeframe::LastHour, "2026-12-26T12:43", "2026-12-26T13:42"),
            // Too long ago for minutes, so down to a quarter hour.
            (Timeframe::Week, "2026-12-13T00:00", "2026-12-19T14:30"),
            (Timeframe::ThisMonth, "2026-11-01T00:00", "2026-11-26T14:30"),
            (Timeframe::Year, "2025-01-01T00:00", "2025-12-26T14:30"),
        ] {
            let (start, end) = preset.range(&c);
            assert_eq!(previous(start, end, &c), compared(from, to), "{preset:?}");
        }
    }

    #[test]
    fn a_long_month_is_compared_with_all_of_a_short_one() {
        let c = cal("2026-03-31T10:00[Asia/Colombo]");
        let (from, to) = Timeframe::ThisMonth.range(&c);
        let february = compared("2026-02-01T00:00", "2026-03-01T00:00");
        assert_eq!(previous(from, to, &c), february);
    }

    #[test]
    fn some_spans_have_nothing_to_compare() {
        let c = cal("2026-12-01T00:10[Asia/Colombo]");
        let (from, to) = Timeframe::ThisMonth.range(&c);
        assert_eq!(previous(from, to, &c), Previous::TooEarly);
        let c = colombo();
        let (from, to) = fixed("2026-12-24T15:05", "2026-12-24T15:35");
        assert_eq!(previous(from, to, &c), Previous::TooFine);
    }

    #[test]
    fn clock_changes_keep_days_whole() {
        let c = Calendar {
            now: "2026-10-26T12:00[Europe/Berlin]".parse().unwrap(),
            first_weekday: Weekday::Monday,
            since: at("2026-01-01T00:00[Europe/Berlin]"),
        };
        let long = Timeframe::Yesterday.range(&c);
        assert_eq!(long.1 - long.0, 25 * HOUR);
        assert_eq!(Step::Hours(1).edges(long.0, long.1, &c).len(), 26);
        // Three-hour bars restart at midnight; the extra hour ends the day.
        let threes = Step::Hours(3).edges(long.0, long.1, &c);
        assert_eq!(threes[threes.len() - 1] - threes[threes.len() - 2], HOUR);
        let before = Timeframe::Yesterday.step(-1, &c).unwrap().range(&c);
        assert_eq!((before.1 - before.0, before.1), (24 * HOUR, long.0));
        assert_eq!(Step::Day.edges(before.0, long.1, &c).len(), 3);
    }

    #[test]
    fn bars_suit_the_span() {
        let c = colombo();
        for (preset, step, bars) in [
            (Timeframe::LastHour, Step::Minutes(1), 60),
            (Timeframe::SixHours, Step::Minutes(5), 72),
            (Timeframe::Today, Step::Minutes(30), 48),
            (Timeframe::Yesterday, Step::Minutes(30), 48),
            (Timeframe::Week, Step::Hours(3), 56),
            (Timeframe::Month, Step::Day, 30),
            (Timeframe::ThisMonth, Step::Day, 31),
            (Timeframe::Weeks, Step::Week, 12),
            (Timeframe::Year, Step::Month, 12),
        ] {
            let (from, to) = preset.range(&c);
            assert_eq!(Step::natural(from, to, &c), step, "{preset:?}");
            assert_eq!(step.edges(from, to, &c).len() - 1, bars, "{preset:?}");
        }
    }

    #[test]
    fn old_spans_never_ask_for_minutes() {
        let c = colombo();
        let from = local("2026-12-20T10:00");
        for length in [900, 1800, HOUR, 5 * HOUR, DAY, 9 * DAY] {
            let step = Step::natural(from, from + length, &c);
            let edges = step.edges(from, from + length, &c);
            assert!(edges.iter().all(|e| e % BUCKET_SECS == 0), "{length}");
            assert!((2..=2000).contains(&edges.len()));
            assert!(edges.windows(2).all(|w| w[0] < w[1]));
        }
        let recent = local("2026-12-25T10:00");
        let step = Step::natural(recent, recent + 1800, &c);
        assert_eq!(step, Step::Minutes(1));
    }

    #[test]
    fn a_span_left_open_for_days_widens_to_quarter_hours() {
        let (from, to) = fixed("2026-12-26T10:05", "2026-12-26T10:35");
        let span = Timeframe::Fixed { from, to };
        assert_eq!(span.range(&colombo()), (from, to));
        let later = cal("2026-12-28T12:00[Asia/Colombo]");
        let wider = fixed("2026-12-26T10:00", "2026-12-26T10:45");
        assert_eq!(span.range(&later), wider);
    }

    #[test]
    fn labels_fit_and_name_days() {
        let c = colombo();
        let shown = |preset: Timeframe, step: Step, width: f32| -> Vec<String> {
            let (from, to) = preset.range(&c);
            let edges = step.edges(from, to, &c);
            let labels = axis_labels(&edges, step, width, &c);
            labels.into_iter().filter(|l| !l.is_empty()).collect()
        };
        let today = shown(Timeframe::Today, Step::Minutes(30), 16.0);
        assert_eq!(today[..3], ["00:00", "02:00", "04:00"]);
        let week = shown(Timeframe::Week, Step::Hours(3), 14.0);
        assert_eq!(week.len(), 7);
        assert_eq!(week[0], "Dec 20");
        assert_eq!(shown(Timeframe::Week, Step::Hours(3), 4.0).len(), 4);
        assert_eq!(shown(Timeframe::Year, Step::Month, 60.0).len(), 12);
    }

    #[test]
    fn spans_are_named_exactly() {
        let c = colombo();
        for (from, to, label) in [
            ("2026-12-20T00:00", "2026-12-21T00:00", "Sun, Dec 20"),
            ("2026-11-28T00:00", "2026-12-05T00:00", "Nov 28 – Dec 4"),
            (
                "2026-12-26T10:00",
                "2026-12-26T12:30",
                "Dec 26, 10:00 – 12:30",
            ),
            (
                "2026-12-25T22:00",
                "2026-12-26T00:00",
                "Dec 25, 22:00 – 24:00",
            ),
            (
                "2026-12-25T22:00",
                "2026-12-26T02:00",
                "Dec 25, 22:00 – Dec 26, 02:00",
            ),
            ("2025-12-25T00:00", "2025-12-26T00:00", "Thu, Dec 25, 2025"),
            (
                "2025-12-25T00:00",
                "2026-01-05T00:00",
                "Dec 25, 2025 – Jan 4, 2026",
            ),
        ] {
            assert_eq!(span_label(local(from), local(to), &c), label);
        }
    }

    #[test]
    fn typed_times_are_understood() {
        assert_eq!(parse_clock("9"), Some(540));
        assert_eq!(parse_clock(" 09:05 "), Some(545));
        assert_eq!(parse_clock("24:00"), Some(1440));
        for bad in ["", "x", "24:01", "12:60", "-1:00", "1:2:3"] {
            assert_eq!(parse_clock(bad), None, "{bad:?}");
        }
        let c = colombo();
        let day = c.now.date();
        assert_eq!(moment(day, 1440, &c), Some(local("2026-12-27T00:00")));
        assert_eq!(moment(day, 545, &c), Some(local("2026-12-26T09:05")));
        let (from, to) = fixed("2026-12-01T09:05", "2026-12-01T09:20");
        let wider = fixed("2026-12-01T09:00", "2026-12-01T09:30");
        assert_eq!(fit(from, to, &c), wider);
        let (from, to) = fixed("2026-12-26T09:05", "2026-12-26T09:20");
        assert_eq!(fit(from, to, &c), (from, to));
    }
}
