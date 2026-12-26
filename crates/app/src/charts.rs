//! The three chart forms: the live line, the dot matrix and bars.

use egui::epaint::PathStroke;
use egui::{Align2, Color32, CursorIcon, Mesh, Pos2, Rect, Sense, Shape, Stroke, Ui, pos2, vec2};
use netsnitch_protocol::Traffic;

use crate::format;
use crate::gpu::{self, mix};
use crate::theme;
use crate::widgets::{spring, spring_from, tip};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Metric {
    Total,
    Download,
    Upload,
}

impl Metric {
    pub const ALL: [(Self, &'static str); 3] = [
        (Self::Total, "Total"),
        (Self::Download, "Download"),
        (Self::Upload, "Upload"),
    ];

    pub fn of(self, traffic: Traffic) -> u64 {
        match self {
            Self::Total => traffic.total(),
            Self::Download => traffic.down,
            Self::Upload => traffic.up,
        }
    }
}

/// Round axis values from zero up to a ceiling at or above `max`.
pub fn ticks(max: f64) -> Vec<(f64, String)> {
    let ceiling = format::nice_ceiling(max);
    let mut lead = ceiling;
    while lead >= 1000.0 {
        lead /= 1024.0;
    }
    while lead >= 10.0 {
        lead /= 10.0;
    }
    let parts = match (lead * 10.0).round() as u32 {
        15 | 30 | 60 => 3,
        25 | 50 | 100 => 5,
        _ => 4,
    };
    (0..=parts)
        .map(|i| {
            let value = ceiling * f64::from(i) / f64::from(parts);
            (value, format::axis(value))
        })
        .collect()
}

pub struct Bars<'a> {
    pub values: &'a [Traffic],
    /// Under each bar; empty strings are skipped.
    pub labels: &'a [String],
    pub titles: &'a [String],
    pub metric: Metric,
    /// Drawn hatched, with its value shown while nothing is hovered.
    pub marked: Option<usize>,
    pub selectable: bool,
}

/// Returns the index of a clicked bar.
pub fn bars(ui: &mut Ui, rect: Rect, salt: &str, chart: &Bars<'_>) -> Option<usize> {
    let ctx = ui.ctx().clone();
    let id = ui.scope_id().with(salt);
    let max = chart
        .values
        .iter()
        .map(|t| chart.metric.of(*t))
        .max()
        .unwrap_or(0);
    let ticks = ticks(max as f64);
    let ceiling = spring(&ctx, id.with("ceiling"), ticks[ticks.len() - 1].0);
    let painter = ui.painter().clone();
    let gutter = 48.0;
    let plot = Rect::from_min_max(rect.min + vec2(gutter, 8.0), rect.max - vec2(0.0, 22.0));
    let y_of = |value: f64| plot.bottom() - (value / ceiling) as f32 * plot.height();
    let every = if plot.height() < 26.0 * ticks.len() as f32 {
        2
    } else {
        1
    };
    for (i, (value, label)) in ticks.iter().enumerate() {
        let y = y_of(*value);
        if y < plot.top() - 6.0 {
            continue;
        }
        let line = Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 60, 75, 14));
        painter.hline(plot.x_range(), painter.round_to_pixel_center(y), line);
        if i % every == 0 {
            theme::text(
                &painter,
                pos2(rect.left(), y),
                Align2::LEFT_CENTER,
                label,
                theme::AXIS,
            );
        }
    }

    let count = chart.values.len().max(1);
    let pitch = plot.width() / count as f32;
    let gap = (pitch * 0.18).clamp(2.0, 9.0);
    let radius = ((pitch - gap) * 0.22).clamp(2.0, 8.0);
    let hover = ui.interact(
        plot,
        id,
        if chart.selectable {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hovered = hover
        .hover_pos()
        .map(|p| (((p.x - plot.left()) / pitch) as usize).min(count - 1))
        .filter(|i| *i < chart.values.len());
    let idle = Color32::from_rgb(0xc7, 0xda, 0xe1);
    let mut tops = Vec::with_capacity(count);
    for (i, value) in chart.values.iter().enumerate() {
        let total = chart.metric.of(*value) as f64;
        let height = spring_from(&ctx, id.with(("bar", i)), 0.0, total / ceiling.max(1.0)) as f32;
        let left = plot.left() + i as f32 * pitch + gap / 2.0;
        // A tiny amount still shows as a sliver, nothing shows as a hairline.
        let floor = if total > 0.0 { 3.0 } else { 1.0 };
        let top = plot.bottom() - (height * plot.height()).max(floor);
        let bar = Rect::from_min_max(pos2(left, top), pos2(left + pitch - gap, plot.bottom()));
        let radius = radius.min(bar.height() / 2.0);
        let lit = ctx.animate_bool(id.with(("lit", i)), hovered == Some(i));
        let marked = chart.marked == Some(i);
        if total <= 0.0 {
            painter.rect_filled(bar, 0, theme::EMPTY);
        } else if marked {
            let stripe = mix(theme::DOWN, Color32::WHITE, 0.45);
            gpu::hatch(&painter, bar, radius, theme::TEAL, stripe);
        } else {
            let fill = mix(idle, theme::DOWN, 0.35 * lit);
            gpu::panel(&painter, bar, radius, [fill, fill], Color32::TRANSPARENT);
        }
        tops.push(bar.center_top());
    }
    // Text after all bars, so the bars are drawn in one go.
    for (i, label) in chart
        .labels
        .iter()
        .enumerate()
        .filter(|(_, l)| !l.is_empty())
    {
        let strong = chart.marked == Some(i) || hovered == Some(i);
        let face = if strong {
            theme::AXIS.color(theme::INK)
        } else {
            theme::AXIS
        };
        let at = pos2(plot.left() + (i as f32 + 0.5) * pitch, rect.bottom());
        theme::text(&painter, at, Align2::CENTER_BOTTOM, label, face);
    }

    let shown = hovered.or(chart.marked).filter(|i| *i < tops.len());
    if let Some(i) = shown {
        let value = chart.values[i];
        let quiet = hovered.is_none();
        if chart.metric.of(value) > 0 {
            painter.circle_filled(tops[i], 6.0, Color32::WHITE);
            painter.circle_filled(tops[i], 3.6, theme::INK);
        }
        if quiet {
            if chart.metric.of(value) > 0 {
                flag(
                    &painter,
                    tops[i],
                    plot,
                    pitch < 40.0,
                    &format::bytes(chart.metric.of(value)),
                );
            }
        } else {
            let mut rows = Vec::new();
            if chart.metric != Metric::Upload {
                rows.push((theme::white(0.0), "↓", format::bytes(value.down)));
            }
            if chart.metric != Metric::Download {
                rows.push((theme::white(0.0), "↑", format::bytes(value.up)));
            }
            tip(ui, tops[i], &chart.titles[i], &rows);
        }
    }
    if chart.selectable && hovered.is_some() {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
    hover.clicked().then_some(hovered).flatten()
}

/// The small dark value label beside a marked bar, as in the reference. Among
/// narrow bars it goes above instead, where it hides fewer of them.
fn flag(painter: &egui::Painter, at: Pos2, plot: Rect, above: bool, text: &str) {
    let face = theme::Face::new(11.5, theme::Weight::Figures, Color32::WHITE);
    let galley = theme::line(painter, text, face, 120.0);
    let size = galley.size() + vec2(16.0, 9.0);
    if above {
        let bottom = (at.y - 10.0).max(plot.top() + size.y - 6.0);
        let left = (at.x - size.x / 2.0).min(plot.right() - size.x);
        let rect = Rect::from_min_size(pos2(left, bottom - size.y), size);
        painter.rect_filled(rect, 6, theme::TIP);
        painter.galley(rect.min + vec2(8.0, 4.5), galley, Color32::WHITE);
        return;
    }
    let y =
        at.y.min(plot.bottom() - size.y / 2.0)
            .max(plot.top() + size.y / 2.0 - 6.0);
    let left = if at.x - size.x - 13.0 >= plot.left() - 44.0 {
        at.x - size.x - 13.0
    } else {
        at.x + 13.0
    };
    let rect = Rect::from_min_size(pos2(left, y - size.y / 2.0), size);
    painter.rect_filled(rect, 6, theme::TIP);
    let edge = if left < at.x {
        rect.right()
    } else {
        rect.left()
    };
    let point = if left < at.x { 4.5 } else { -4.5 };
    let arrow = vec![
        pos2(edge, y - 4.5),
        pos2(edge + point, y),
        pos2(edge, y + 4.5),
    ];
    painter.add(Shape::convex_polygon(arrow, theme::TIP, Stroke::NONE));
    painter.galley(rect.min + vec2(8.0, 4.5), galley, Color32::WHITE);
}

/// Columns of dots, each filled up to its value.
pub fn matrix(
    ui: &mut Ui,
    rect: Rect,
    salt: &str,
    values: &[Traffic],
    titles: &[String],
    labels: &[(usize, String)],
    // Columns from here on are still in the future.
    future: usize,
) {
    let ctx = ui.ctx().clone();
    let id = ui.scope_id().with(salt);
    let max = values.iter().map(|t| t.total()).max().unwrap_or(0);
    let ticks = ticks(max as f64);
    let ceiling = spring(&ctx, id.with("ceiling"), ticks[ticks.len() - 1].0).max(1.0);
    let painter = ui.painter().clone();
    let plot = Rect::from_min_max(rect.min + vec2(48.0, 4.0), rect.max - vec2(2.0, 24.0));
    let columns = values.len().max(1);
    let pitch = plot.width() / columns as f32;
    let rows = (plot.height() / pitch.clamp(7.0, 11.0)).round().max(4.0) as usize;
    let row_pitch = plot.height() / rows as f32;
    let radius = (pitch.min(row_pitch) * 0.37).max(1.4);
    let every = if plot.height() < 20.0 * ticks.len() as f32 {
        2
    } else {
        1
    };
    for (value, label) in ticks.iter().step_by(every) {
        let y = plot.bottom() - (value / ceiling) as f32 * plot.height();
        let y = y.min(plot.bottom() - 4.0).max(plot.top() + 4.0);
        theme::text(
            &painter,
            pos2(rect.left(), y),
            Align2::LEFT_CENTER,
            label,
            theme::AXIS,
        );
    }
    let hover = ui.interact(plot, id, Sense::hover());
    let hovered = hover
        .hover_pos()
        .map(|p| ((p.x - plot.left()) / pitch) as usize)
        .filter(|i| *i < future.min(values.len()));
    for (i, value) in values.iter().enumerate() {
        let share = value.total() as f64 / ceiling;
        let level = spring_from(&ctx, id.with(i), 0.0, share) as f32 * rows as f32;
        let level = if value.total() > 0 {
            level.max(0.6)
        } else {
            0.0
        };
        let x = plot.left() + (i as f32 + 0.5) * pitch;
        let top = level.ceil() as usize;
        for row in 0..rows {
            let y = plot.bottom() - (row as f32 + 0.5) * row_pitch;
            let empty = if i >= future {
                theme::EMPTY.gamma_multiply(0.5)
            } else {
                theme::EMPTY
            };
            let color = if row < top {
                // Darkest at the value, fading towards the axis.
                let below = (top - 1 - row) as f32;
                let strength = (1.0 - below * 0.22).max(0.30);
                mix(theme::EMPTY, theme::TEAL, strength)
            } else if hovered == Some(i) {
                mix(theme::EMPTY, theme::DOWN, 0.22)
            } else {
                empty
            };
            painter.circle_filled(pos2(x, y), radius, color);
        }
    }
    for (column, label) in labels {
        let x = plot.left() + (*column as f32 + 0.5) * pitch;
        let at = pos2(x, rect.bottom());
        theme::text(&painter, at, Align2::CENTER_BOTTOM, label, theme::AXIS);
    }
    if let Some(i) = hovered {
        let level = (values[i].total() as f64 / ceiling) as f32;
        let at = pos2(
            plot.left() + (i as f32 + 0.5) * pitch,
            plot.bottom() - level * plot.height(),
        );
        let none = Color32::TRANSPARENT;
        let rows = [
            (none, "↓", format::bytes(values[i].down)),
            (none, "↑", format::bytes(values[i].up)),
        ];
        tip(ui, at, &titles[i], &rows);
    }
}

/// Seconds of history the live line shows.
pub const LIVE_SECS: usize = 60;

/// Interpolates `samples` (one per second, newest last) at `ago` seconds
/// before the newest, without overshooting between them.
fn sample(samples: &[f64], ago: f32) -> f64 {
    let last = samples.len() - 1;
    let at = (last as f32 - ago).clamp(0.0, last as f32);
    let i = (at.floor() as usize).min(last.saturating_sub(1));
    let t = f64::from(at - i as f32);
    let get = |k: isize| samples[(i as isize + k).clamp(0, last as isize) as usize];
    let (a, b, c, d) = (get(-1), get(0), get(1), get(2));
    let slope = |left: f64, right: f64| {
        if left * right <= 0.0 {
            0.0
        } else {
            2.0 * left * right / (left + right)
        }
    };
    let (m0, m1) = (slope(b - a, c - b), slope(c - b, d - c));
    let (t2, t3) = (t * t, t * t * t);
    (2.0 * t3 - 3.0 * t2 + 1.0) * b
        + (t3 - 2.0 * t2 + t) * m0
        + (3.0 * t2 - 2.0 * t3) * c
        + (t3 - t2) * m1
}

/// A weighted average over five seconds, so the line shows the trend instead
/// of the bursts that single seconds are made of.
fn smooth(samples: &[f64]) -> Vec<f64> {
    const WEIGHTS: [(isize, f64); 5] = [(-2, 1.0), (-1, 2.0), (0, 3.0), (1, 2.0), (2, 1.0)];
    let len = samples.len() as isize;
    (0..len)
        .map(|i| {
            let near = WEIGHTS.iter().filter(|(d, _)| (0..len).contains(&(i + d)));
            let (sum, weight) = near.fold((0.0, 0.0), |(sum, weight), (d, w)| {
                (sum + samples[(i + d) as usize] * w, weight + w)
            });
            sum / weight
        })
        .collect()
}

/// The scrolling download and upload lines. `since` is the time in seconds
/// since the newest sample arrived; the line runs one second behind so that it
/// always has a next point to move to.
pub fn live(ui: &mut Ui, rect: Rect, down: &[f64], up: &[f64], since: f32) {
    let ctx = ui.ctx().clone();
    let id = ui.scope_id().with("live");
    let painter = ui.painter().clone();
    let plot = Rect::from_min_max(rect.min + vec2(4.0, 10.0), rect.max - vec2(14.0, 26.0));
    let grid = Stroke::new(1.0, Color32::from_rgba_unmultiplied(20, 70, 90, 24));
    for (i, label) in ["60s", "45", "30", "15", "now"].into_iter().enumerate() {
        let x = plot.left() + plot.width() * i as f32 / 4.0;
        painter.vline(painter.round_to_pixel_center(x), plot.y_range(), grid);
        theme::text(
            &painter,
            pos2(x, rect.bottom()),
            Align2::CENTER_BOTTOM,
            label,
            theme::AXIS,
        );
    }
    if down.len() < 2 {
        return;
    }
    let (down, up) = (&smooth(down)[..], &smooth(up)[..]);
    let visible = down.len().saturating_sub(LIVE_SECS + 2);
    let peak = down[visible..]
        .iter()
        .chain(&up[visible..])
        .fold(0.0f64, |a, b| a.max(*b));
    let top = spring(&ctx, id.with("peak"), peak.max(8.0 * 1024.0) * 1.12);
    let lag = 1.0 - since.clamp(0.0, 1.0);
    let point = |samples: &[f64], ago: f32| {
        let value = sample(samples, ago + lag);
        let x = plot.right() - ago / LIVE_SECS as f32 * plot.width();
        pos2(x, plot.bottom() - (value / top) as f32 * plot.height())
    };
    let span = ((down.len() - 1) as f32 - lag).min(LIVE_SECS as f32);
    let steps = (plot.width() / 2.0) as usize;
    let trace = |samples: &[f64]| -> Vec<Pos2> {
        (0..=steps)
            .map(|i| point(samples, span * (1.0 - i as f32 / steps as f32)))
            .collect()
    };
    let fade = |x: f32| ((x - plot.left()) / plot.width()).clamp(0.0, 1.0);

    let line = trace(down);
    let mut area = Mesh::default();
    for p in &line {
        let tint = theme::DOWN.gamma_multiply(0.16 * fade(p.x));
        area.colored_vertex(*p, tint);
        area.colored_vertex(pos2(p.x, plot.bottom()), Color32::TRANSPARENT);
    }
    for i in 0..line.len() as u32 - 1 {
        area.add_triangle(i * 2, i * 2 + 1, i * 2 + 2);
        area.add_triangle(i * 2 + 1, i * 2 + 2, i * 2 + 3);
    }
    painter.add(Shape::mesh(area));
    let (left, width) = (plot.left(), plot.width());
    let stroke = |points: Vec<Pos2>, thickness: f32, color: Color32| {
        // One path, so no joints show, fading out towards the past.
        let shade = move |_: Rect, at: Pos2| {
            color.gamma_multiply(0.18 + 0.82 * ((at.x - left) / width).clamp(0.0, 1.0))
        };
        painter.line(points, PathStroke::new_uv(thickness, shade));
    };
    stroke(trace(up), 1.5, theme::UP);
    stroke(line, 2.4, theme::DOWN);
    let end = point(down, 0.0);
    let up_end = point(up, 0.0);
    painter.circle_filled(up_end, 3.2, Color32::WHITE);
    painter.circle_filled(up_end, 2.2, theme::UP);
    gpu::glow(&painter, end, 22.0, theme::DOWN.gamma_multiply(0.42));
    painter.circle_filled(end, 7.0, theme::white(0.75));
    painter.circle_filled(end, 4.6, theme::TEAL);

    let hover = ui.interact(plot.expand2(vec2(6.0, 4.0)), id, Sense::hover());
    if let Some(at) = hover.hover_pos() {
        let ago = ((plot.right() - at.x) / plot.width() * LIVE_SECS as f32).clamp(0.0, span);
        let p = point(down, ago);
        painter.vline(
            p.x,
            plot.y_range(),
            Stroke::new(1.0, theme::DOWN.gamma_multiply(0.5)),
        );
        painter.circle_filled(p, 3.6, theme::DOWN);
        let title = if ago < 1.0 {
            "Now".into()
        } else {
            format!("{ago:.0} seconds ago")
        };
        let blue = Color32::from_rgb(0x5f, 0xb4, 0xd0);
        let rows = [
            (blue, "Download", format::rate(sample(down, ago + lag))),
            (theme::UP, "Upload", format::rate(sample(up, ago + lag))),
        ];
        tip(ui, p, &title, &rows);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interpolation_hits_samples_and_never_overshoots() {
        let samples = [0.0, 0.0, 100.0, 100.0, 5.0];
        for (i, value) in samples.iter().rev().enumerate() {
            assert!((sample(&samples, i as f32) - value).abs() < 1e-6);
        }
        for i in 0..=400 {
            let value = sample(&samples, i as f32 / 100.0);
            assert!((-1e-6..=100.0 + 1e-6).contains(&value));
        }
    }

    #[test]
    fn smoothing_keeps_level_and_peaks_in_place() {
        assert!(smooth(&[7.0; 9]).iter().all(|v| (v - 7.0).abs() < 1e-9));
        let spike = smooth(&[0.0, 0.0, 0.0, 9.0, 0.0, 0.0, 0.0]);
        assert_eq!(spike[3], 3.0);
        assert_eq!(spike[2], spike[4]);
        assert!(smooth(&[]).is_empty());
    }

    #[test]
    fn axis_labels_are_round() {
        let gb = 1024.0f64.powi(3);
        let labels = |max| ticks(max).into_iter().map(|(_, l)| l).collect::<Vec<_>>();
        assert_eq!(labels(1.2 * gb), ["0", "512 MB", "1 GB", "1.5 GB"]);
        assert_eq!(
            labels(290.0 * 1024.0 * 1024.0),
            ["0", "100 MB", "200 MB", "300 MB"]
        );
        assert_eq!(labels(3.7 * gb), ["0", "1 GB", "2 GB", "3 GB", "4 GB"]);
    }
}
