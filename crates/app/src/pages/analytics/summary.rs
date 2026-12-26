//! The row of key figures, and how they compare with the period before.

use egui::{Align2, Rect, Ui, pos2, vec2};

use super::questions::{Basis, Frame};
use super::{DAY, lower_first};
use crate::app::GAP;
use crate::charts::Metric;
use crate::format;
use crate::theme::{self, Face, Weight};
use crate::timeframe::span_label;
use crate::widgets;

/// How much more or less than before.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Change {
    /// Nothing to compare with.
    Unknown,
    /// There was none before.
    New,
    /// Times as much.
    Factor(f64),
}

impl Change {
    pub fn between(before: u64, now: u64) -> Self {
        match (before, now) {
            (0, 0) => Self::Unknown,
            (0, _) => Self::New,
            _ => Self::Factor(now as f64 / before as f64),
        }
    }

    pub(super) fn percent(factor: f64) -> f64 {
        ((factor - 1.0) * 100.0).round()
    }

    /// For a table column.
    pub fn short(self) -> String {
        match self {
            Self::Unknown => "–".into(),
            Self::New => "New".into(),
            Self::Factor(f) if f >= 10.0 => format!("{f:.0}×"),
            Self::Factor(f) => match Self::percent(f) {
                0.0 => "0%".into(),
                p if p > 0.0 => format!("+{p:.0}%"),
                p => format!("−{:.0}%", -p),
            },
        }
    }

    pub(super) fn sentence(self) -> String {
        match self {
            Self::Unknown => "Nothing to compare".into(),
            Self::New => "None before".into(),
            Self::Factor(f) if f >= 10.0 => format!("{f:.0} times as much"),
            Self::Factor(f) => match Self::percent(f) {
                0.0 => "Same as before".into(),
                p if p > 0.0 => format!("{p:.0}% more"),
                p => format!("{:.0}% less", -p),
            },
        }
    }

    pub fn rank(self) -> f64 {
        match self {
            Self::Unknown => -1.0,
            Self::New => f64::MAX,
            Self::Factor(f) => f,
        }
    }
}

pub(super) fn tiles(ui: &Ui, row: Rect, frame: &Frame) {
    let count = 6;
    let width = (row.width() - (count - 1) as f32 * GAP) / count as f32;
    let place = |i: usize| {
        let min = pos2(row.left() + i as f32 * (width + GAP), row.top());
        Rect::from_min_size(min, vec2(width, row.height()))
    };
    let mut painter = ui.painter().clone();
    for i in 0..count {
        widgets::card(&painter, place(i));
    }
    if frame.listed.as_ref().is_some_and(|v| v.late) {
        painter.multiply_opacity(0.5);
    }
    let put = |i: usize, label: &str, value: &str, note: &str| {
        let card = place(i);
        let left = card.left() + 16.0;
        let room = width - 26.0;
        let at = pos2(left, card.top() + 10.0);
        theme::fit(&painter, at, Align2::LEFT_TOP, label, theme::SMALL, room);
        let face = Face::new(20.0, Weight::Medium, theme::INK);
        let at = pos2(left, card.top() + 26.0);
        theme::fit(&painter, at, Align2::LEFT_TOP, value, face, room);
        let face = Face {
            size: 12.0,
            ..theme::SMALL
        };
        let at = pos2(left, card.top() + 53.0);
        theme::fit(&painter, at, Align2::LEFT_TOP, note, face, room);
    };
    let dash = || "–".to_owned();
    let listed = frame.listed.as_ref().map(|v| &v.shown);
    let now = listed.map(|s| s.total());
    let was = frame.before.as_ref().map(|v| v.shown.total());
    for (i, metric, label) in [
        (0, Metric::Total, "Total"),
        (1, Metric::Download, "Download"),
        (2, Metric::Upload, "Upload"),
    ] {
        let value = now.map_or_else(dash, |t| format::bytes(metric.of(t)));
        let note = match (&frame.basis, now, was) {
            (Basis::Loading, ..) | (_, None, _) => String::new(),
            (_, Some(now), Some(was)) => Change::between(metric.of(was), metric.of(now)).sentence(),
            _ => Change::Unknown.sentence(),
        };
        put(i, label, &value, &note);
    }

    // Only time that has passed and was recorded counts towards an average.
    let complete = listed.map_or(0, |s| s.analysis().complete_from);
    let (from, to) = (
        frame.scope.0.max(complete),
        frame.scope.1.min(frame.cal.seconds()),
    );
    let length = frame.scope.1 - frame.scope.0;
    let (unit, seconds) = match length {
        ..=10_800 => ("minute", 60),
        10_801..=172_800 => ("hour", 3600),
        _ => ("day", DAY),
    };
    let average = now.filter(|_| to > from).map(|t| {
        let units = ((to - from) as f64 / seconds as f64).max(1.0);
        (t.total() as f64 / units) as u64
    });
    let value = average.map_or_else(dash, format::bytes);
    put(3, "Average", &value, &format!("per {unit}"));

    let whole = frame
        .charted
        .as_ref()
        .map_or(0, |v| v.shown.total().total());
    let busiest = frame.charted.as_ref().and_then(|v| {
        let total = v.shown.analysis().total.iter().enumerate();
        let (i, most) = total.max_by_key(|(i, t)| (t.total(), std::cmp::Reverse(*i)))?;
        let edges = v.shown.edges();
        (!most.is_zero()).then(|| (most.total(), span_label(edges[i], edges[i + 1], &frame.cal)))
    });
    let (value, when) = busiest.map_or((dash(), String::new()), |(b, w)| (format::bytes(b), w));
    if frame.scope == frame.range {
        put(4, "Busiest", &value, &when);
    } else {
        let part = now.map_or_else(dash, |t| format::percent(t.total(), whole));
        put(
            4,
            "Share",
            &part,
            &format!("of {}", lower_first(&frame.label)),
        );
    }

    let card = place(5);
    for (i, (count, one, many)) in [
        (frame.counts[0], "app", "apps"),
        (frame.counts[1], "address", "addresses"),
    ]
    .into_iter()
    .enumerate()
    {
        let left = card.left() + 16.0 + i as f32 * (width * 0.40);
        let value = count.map_or_else(dash, |n| n.to_string());
        let face = Face::new(20.0, Weight::Medium, theme::INK);
        theme::text(
            &painter,
            pos2(left, card.top() + 26.0),
            Align2::LEFT_TOP,
            &value,
            face,
        );
        let label = if count == Some(1) { one } else { many };
        let face = Face {
            size: 12.0,
            ..theme::SMALL
        };
        theme::text(
            &painter,
            pos2(left, card.top() + 53.0),
            Align2::LEFT_TOP,
            label,
            face,
        );
    }
    let at = pos2(card.left() + 16.0, card.top() + 10.0);
    theme::text(&painter, at, Align2::LEFT_TOP, "Seen", theme::SMALL);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_never_mislead() {
        assert_eq!(Change::between(0, 0).short(), "–");
        assert_eq!(Change::between(0, 5).short(), "New");
        assert_eq!(Change::between(100, 134).short(), "+34%");
        assert_eq!(Change::between(100, 60).short(), "−40%");
        assert_eq!(Change::between(100, 0).short(), "−100%");
        assert_eq!(Change::between(100, 1230).short(), "12×");
        assert_eq!(Change::between(100, 100).sentence(), "Same as before");
        assert_eq!(Change::Unknown.sentence(), "Nothing to compare");
    }
}
