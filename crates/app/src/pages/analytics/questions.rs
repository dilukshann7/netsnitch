//! What the page asks the service, and how it holds on to the answers.

use std::sync::Arc;
use std::time::Duration;

use egui::Ui;
use netsnitch_protocol::{Analysis, Dimension, Filter, Request, Response, Traffic, UnixTime};

use super::chart::WeekMap;
use super::names::CHARTED;
use super::{DAY, State};
use crate::app::Cx;
use crate::time;
use crate::timeframe::{Calendar, Previous, Step, Timeframe, previous};

/// The most rows the service returns.
const ROWS: u32 = 1000;

/// An answer together with the question it answers.
pub struct Shown {
    pub(in crate::pages) request: Request,
    pub(in crate::pages) answer: Arc<Response>,
}

impl Shown {
    pub(in crate::pages) fn edges(&self) -> &[UnixTime] {
        match &self.request {
            Request::Analyze { edges, .. } => edges,
            _ => &[],
        }
    }

    pub(in crate::pages) fn by(&self) -> Dimension {
        match &self.request {
            Request::Analyze { by, .. } => *by,
            _ => Dimension::App,
        }
    }

    pub(in crate::pages) fn analysis(&self) -> &Analysis {
        static NONE: Analysis = Analysis {
            groups: Vec::new(),
            group_count: 0,
            total: Vec::new(),
            complete_from: 0,
        };
        match &*self.answer {
            Response::Analysis(analysis) => analysis,
            _ => &NONE,
        }
    }

    pub(in crate::pages) fn total(&self) -> Traffic {
        self.analysis().total.iter().copied().sum()
    }
}

/// Holds on to the last answer while the next one is on its way, so that the
/// page never goes blank.
#[derive(Default)]
pub(in crate::pages) struct Keep {
    pub(in crate::pages) shown: Option<Arc<Shown>>,
    /// When waiting began.
    pub(in crate::pages) since: Option<f64>,
}

#[derive(Clone)]
pub(in crate::pages) struct View {
    pub(in crate::pages) shown: Arc<Shown>,
    /// Answers an older question, and has for long enough to be noticed.
    pub(in crate::pages) late: bool,
}

impl Keep {
    pub(in crate::pages) fn ask(
        &mut self,
        ui: &Ui,
        cx: &mut Cx<'_>,
        request: Request,
        pace: Duration,
    ) -> Option<View> {
        const PATIENCE: f64 = 0.25;
        if let Some(answer) = cx.data.get(request.clone(), pace) {
            self.since = None;
            let same = |s: &Arc<Shown>| Arc::ptr_eq(&s.answer, &answer);
            if !self.shown.as_ref().is_some_and(same) {
                self.shown = Some(Arc::new(Shown { request, answer }));
            }
            return self.view(false);
        }
        let now = ui.input(|i| i.time);
        let waited = now - *self.since.get_or_insert(now);
        if waited < PATIENCE {
            let rest = Duration::from_secs_f64(PATIENCE - waited);
            ui.ctx().request_repaint_after(rest);
        }
        self.view(waited >= PATIENCE)
    }

    pub(in crate::pages) fn view(&self, late: bool) -> Option<View> {
        let shown = self.shown.clone()?;
        Some(View { shown, late })
    }
}

/// How often an answer about this span is worth asking for again.
pub(in crate::pages) fn pace(from: UnixTime, to: UnixTime, cal: &Calendar) -> Duration {
    // What happened just before the end takes a moment to be filed.
    const SETTLED: i64 = 120;
    let now = cal.seconds();
    if to + SETTLED <= now {
        Duration::MAX
    } else if now - from <= DAY + 3600 {
        Duration::from_secs(5)
    } else {
        Duration::from_secs(60)
    }
}

/// What the numbers are compared with, or why with nothing.
#[derive(Debug, PartialEq)]
pub(super) enum Basis {
    Loading,
    With(UnixTime, UnixTime),
    None(String),
}

/// An earlier period only counts if all of it was recorded. Half a week makes
/// any whole one look like a huge increase.
pub(super) fn basis(
    (from, to): (UnixTime, UnixTime),
    complete_from: UnixTime,
    cal: &Calendar,
) -> Basis {
    if complete_from <= from {
        return Basis::With(from, to);
    }
    let day = cal.at(complete_from);
    let day = if day.date() == cal.now.date() {
        "today".to_owned()
    } else {
        day.strftime("%b %-d").to_string()
    };
    Basis::None(format!("nothing to compare: records begin {day}"))
}

/// Everything one frame of the page works with.
pub(super) struct Frame {
    pub(super) cal: Calendar,
    /// The whole timeframe.
    pub(super) range: (UnixTime, UnixTime),
    /// The timeframe, or the chosen bar of it.
    pub(super) scope: (UnixTime, UnixTime),
    pub(super) step: Step,
    pub(super) edges: Vec<UnixTime>,
    pub(super) charted: Option<View>,
    pub(super) listed: Option<View>,
    pub(super) before: Option<View>,
    pub(super) basis: Basis,
    pub(super) counts: [Option<u32>; 2],
    /// The timeframe's name.
    pub(super) label: String,
}

/// Works out what to ask and collects the answers there are.
pub(super) fn gather(ui: &Ui, state: &mut State, cx: &mut Cx<'_>, cal: Calendar) -> Frame {
    let range = state.timeframe.range(&cal);
    let (from, to) = range;
    let choices = Step::choices(from, to, &cal);
    let step = state
        .step
        .filter(|s| choices.contains(s))
        .unwrap_or_else(|| Step::natural(from, to, &cal));
    let edges = step.edges(from, to, &cal);
    let is_bar = |(a, b): (i64, i64)| edges.windows(2).any(|w| w == [a, b]);
    state.chosen = state.chosen.filter(|c| is_bar(*c));
    let scope = state.chosen.unwrap_or(range);

    let ask = |edges: Vec<UnixTime>, by, limit, series, filter: &Filter| Request::Analyze {
        edges,
        filter: filter.clone(),
        by,
        limit,
        series,
    };
    let split = match state.tab {
        Dimension::Connection => Dimension::App,
        tab => tab,
    };
    let charted = CHARTED as u32;
    let together = state.chosen.is_none() && split == state.tab;
    let limit = if together { ROWS } else { charted };
    let request = ask(edges.clone(), split, limit, charted, &state.filter);
    let whole = pace(from, to, &cal);
    let chart = state.charted.ask(ui, cx, request, whole);
    let within = pace(scope.0, scope.1, &cal);
    let listed = if together {
        state.listed.shown = chart.as_ref().map(|v| v.shown.clone());
        chart.clone()
    } else {
        let request = ask(vec![scope.0, scope.1], state.tab, ROWS, 0, &state.filter);
        state.listed.ask(ui, cx, request, within)
    };

    let (before, basis) = match previous(scope.0, scope.1, &cal) {
        _ if state.timeframe == Timeframe::Ever && state.chosen.is_none() => {
            (None, Basis::None("everything on record".into()))
        }
        Previous::TooEarly => (None, Basis::None("too early to compare".into())),
        Previous::TooFine => (
            None,
            Basis::None("too long ago to compare to the minute".into()),
        ),
        Previous::Span { from: a, to: b } => {
            let (by, limit) = if state.tab == Dimension::Connection {
                (Dimension::App, 1)
            } else {
                (state.tab, ROWS)
            };
            let request = ask(vec![a, b], by, limit, 0, &state.filter);
            let view = state.before.ask(ui, cx, request, Duration::MAX);
            // An answer for another span or filter says nothing about this one.
            let fits = |v: &View| {
                matches!(&v.shown.request, Request::Analyze { edges, filter, by: asked, .. }
                    if **edges == [a, b] && *filter == state.filter && *asked == by)
            };
            match view.filter(fits) {
                None => (None, Basis::Loading),
                Some(view) => {
                    let complete = view.shown.analysis().complete_from;
                    let basis = basis((a, b), complete, &cal);
                    let comparable = matches!(basis, Basis::With(..));
                    (comparable.then_some(view), basis)
                }
            }
        }
    };

    let mut count = |keep: &mut Keep, by: Dimension| {
        let current = listed.as_ref().filter(|v| v.shown.by() == by);
        if let Some(view) = current {
            return Some(view.shown.analysis().group_count);
        }
        let request = ask(vec![scope.0, scope.1], by, 1, 0, &state.filter);
        let view = keep.ask(ui, cx, request, within.saturating_mul(3));
        view.map(|v| v.shown.analysis().group_count)
    };
    let counts = [
        count(&mut state.apps, Dimension::App),
        count(&mut state.addresses, Dimension::Address),
    ];
    Frame {
        label: state.timeframe.label(&cal),
        cal,
        range,
        scope,
        step,
        edges,
        charted: chart,
        listed,
        before,
        basis,
        counts,
    }
}

/// The service's reason for not answering the chart's question, if any.
pub(super) fn failure(state: &State, frame: &Frame, cx: &Cx<'_>) -> Option<String> {
    let request = Request::Analyze {
        edges: frame.edges.clone(),
        filter: state.filter.clone(),
        by: match state.tab {
            Dimension::Connection => Dimension::App,
            tab => tab,
        },
        limit: if state.tab == Dimension::Connection || state.chosen.is_some() {
            CHARTED as u32
        } else {
            ROWS
        },
        series: CHARTED as u32,
    };
    cx.data.error(&request).map(str::to_owned)
}

/// The week map for the timeframe, or `None` if it is shorter than a week.
pub(super) fn week_map(
    ui: &Ui,
    state: &mut State,
    frame: &Frame,
    cx: &mut Cx<'_>,
) -> Option<WeekMap> {
    // As many hours as one question can hold, and three at a time for years.
    const MOST: usize = 1999;
    let cal = &frame.cal;
    let (from, to) = frame.range;
    if to - from < 7 * DAY - 7200 {
        return None;
    }
    // There is nothing before recording began, and nothing in the future.
    let from = Timeframe::Ever.range(cal).0.max(from);
    let to = time::today(&cal.now).1.min(to);
    if from >= to {
        return None;
    }
    let hours = if to - from > 100 * DAY { 3 } else { 1 };
    let edges = Step::Hours(hours).edges(from, to, cal);
    let pace = pace(from, to, cal).max(Duration::from_secs(120));
    let mut views = Vec::new();
    let mut start = 0;
    while start + 1 < edges.len() {
        let end = (start + MOST).min(edges.len() - 1);
        if state.weeks.len() == views.len() {
            state.weeks.push(Keep::default());
        }
        let request = Request::Analyze {
            edges: edges[start..=end].to_vec(),
            filter: state.filter.clone(),
            by: Dimension::App,
            limit: 1,
            series: 0,
        };
        views.push(state.weeks[views.len()].ask(ui, cx, request, pace)?);
        start = end;
    }
    let stamp: Vec<_> = views
        .iter()
        .map(|v| Arc::as_ptr(&v.shown) as usize)
        .collect();
    if state.week_map.as_ref().is_none_or(|(s, _)| *s != stamp) {
        let mut map = WeekMap::new(hours as usize);
        for view in &views {
            let analysis = view.shown.analysis();
            for (at, used) in view.shown.edges().iter().zip(&analysis.total) {
                if *at >= analysis.complete_from - 3600 && *at < cal.seconds() {
                    map.add(*at, *used, cal);
                }
            }
        }
        state.week_map = Some((stamp, map));
    }
    state.week_map.as_ref().map(|(_, map)| map.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn calendar() -> Calendar {
        Calendar {
            now: "2026-12-26T14:42:10[Asia/Colombo]".parse().unwrap(),
            first_weekday: jiff::civil::Weekday::Monday,
            since: 0,
        }
    }

    #[test]
    fn a_partly_recorded_period_is_no_basis() {
        let cal = calendar();
        let at = |text: &str| time::seconds(&format!("{text}[Asia/Colombo]").parse().unwrap());
        let week = (at("2026-12-13T00:00"), at("2026-12-20T00:00"));
        assert_eq!(basis(week, week.0, &cal), Basis::With(week.0, week.1));
        let late = basis(week, at("2026-12-15T09:10"), &cal);
        let why = "nothing to compare: records begin Dec 15";
        assert_eq!(late, Basis::None(why.into()));
    }

    #[test]
    fn ended_timeframes_are_asked_for_once() {
        let cal = calendar();
        let of = |t: Timeframe| {
            let (from, to) = t.range(&cal);
            pace(from, to, &cal).as_secs()
        };
        assert_eq!(of(Timeframe::Today), 5);
        assert_eq!(of(Timeframe::LastHour), 5);
        assert_eq!(of(Timeframe::Week), 60);
        assert_eq!(of(Timeframe::Year), 60);
        assert_eq!(of(Timeframe::Yesterday), u64::MAX);
    }
}
