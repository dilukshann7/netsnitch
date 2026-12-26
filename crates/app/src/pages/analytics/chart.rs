//! The two pictures of an analysis: stacked bars over time and the week map.

use egui::{Align2, Color32, CursorIcon, Rect, Sense, Stroke, Ui, pos2, vec2};
use netsnitch_protocol::{Traffic, UnixTime};

use super::names::OTHER;
use crate::charts::{Metric, ticks};
use crate::format;
use crate::gpu::{self, mix};
use crate::theme;
use crate::timeframe::{Calendar, Step, axis_labels, span_label};
use crate::widgets::{spring, spring_from, tip};

pub struct Layer<'a> {
    pub name: String,
    pub color: Color32,
    pub series: &'a [Traffic],
}

pub struct Stack<'a> {
    pub edges: &'a [UnixTime],
    pub step: Step,
    pub total: &'a [Traffic],
    /// Largest first, which puts it at the bottom.
    pub layers: Vec<Layer<'a>>,
    pub metric: Metric,
    pub chosen: Option<(UnixTime, UnixTime)>,
    pub complete_from: UnixTime,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Picked {
    /// One bar was clicked.
    Bar(UnixTime, UnixTime),
    /// The pointer was dragged over a span.
    Span(UnixTime, UnixTime),
}

/// Card color behind the bars, for the thin gaps between layers.
const PAPER: Color32 = Color32::from_rgb(0xf4, 0xf7, 0xf8);

pub fn stack(ui: &mut Ui, rect: Rect, chart: &Stack<'_>, cal: &Calendar) -> Option<Picked> {
    let ctx = ui.ctx().clone();
    let id = ui.scope_id().with("stack");
    let count = chart.edges.len() - 1;
    let max = chart.total.iter().map(|t| chart.metric.of(*t)).max();
    let ticks = ticks(max.unwrap_or(0) as f64);
    let ceiling = spring(&ctx, id.with("ceiling"), ticks[ticks.len() - 1].0).max(1.0);
    let painter = ui.painter().clone();
    let plot = Rect::from_min_max(rect.min + vec2(50.0, 8.0), rect.max - vec2(0.0, 22.0));
    let y_of = |value: f64| plot.bottom() - (value / ceiling) as f32 * plot.height();
    let every = if plot.height() < 24.0 * ticks.len() as f32 {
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
            let at = pos2(rect.left(), y);
            theme::text(&painter, at, Align2::LEFT_CENTER, label, theme::AXIS);
        }
    }

    let pitch = plot.width() / count as f32;
    let left_of = |i: usize| plot.left() + i as f32 * pitch;
    let index_at = |x: f32| (((x - plot.left()) / pitch).max(0.0) as usize).min(count - 1);
    unrecorded(ui, plot, chart, left_of);

    let response = ui.interact(plot, id, Sense::click_and_drag());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Usage over time"));
    if response.drag_started()
        && let Some(origin) = ctx.input(|i| i.pointer.press_origin())
    {
        ctx.data_mut(|d| d.insert_temp(id.with("origin"), origin.x));
    }
    let dragging = response.dragged() || response.drag_stopped();
    let dragged = dragging
        .then(|| ctx.data(|d| d.get_temp::<f32>(id.with("origin"))))
        .flatten()
        .zip(response.interact_pointer_pos())
        .map(|(from, to)| {
            let (a, b) = (index_at(from), index_at(to.x));
            (a.min(b), a.max(b))
        });
    let hovered = response.hover_pos().map(|p| index_at(p.x));
    let gap = (pitch * 0.18).clamp(1.0, 9.0);
    let round = ((pitch - gap) * 0.22).clamp(1.0, 6.0);

    let lit = dragged.or(hovered.map(|i| (i, i)));
    if let Some((a, b)) = lit {
        let area = Rect::from_x_y_ranges(left_of(a)..=left_of(b + 1), plot.y_range());
        let strength = if dragged.is_some() { 34 } else { 14 };
        let fill = Color32::from_rgba_unmultiplied(0, 90, 120, strength);
        painter.rect_filled(area, 4, fill);
    }

    // Bars run on below the baseline and are cut off there, which leaves their
    // tops round and their feet square.
    let frame = Rect::from_min_max(plot.min - vec2(2.0, 8.0), plot.max + vec2(2.0, 0.0));
    let bars = painter.with_clip_rect(frame.intersect(painter.clip_rect()));
    let chosen = chart.chosen;
    let mut parts = Vec::with_capacity(chart.layers.len() + 1);
    for (i, whole) in chart.total.iter().enumerate() {
        let whole = chart.metric.of(*whole);
        let target = whole as f64 / ceiling;
        let share = spring_from(&ctx, id.with(("bar", i)), 0.0, target);
        if whole == 0 {
            continue;
        }
        let height = (share as f32 * plot.height()).max(2.0);
        let span = (chart.edges[i], chart.edges[i + 1]);
        let faded = chosen.is_some_and(|c| c != span);
        let tint = |color: Color32| {
            if faded {
                mix(color, PAPER, 0.68)
            } else {
                color
            }
        };
        parts.clear();
        let mut below = 0;
        for layer in &chart.layers {
            let part = layer.series.get(i).map_or(0, |t| chart.metric.of(*t));
            if part > 0 {
                below += part;
                parts.push((below, layer.color));
            }
        }
        if below < whole {
            parts.push((whole, OTHER));
        }
        let (left, right) = (left_of(i) + gap / 2.0, left_of(i + 1) - gap / 2.0);
        for (k, (reached, color)) in parts.iter().enumerate().rev() {
            let y = plot.bottom() - height * (*reached as f64 / whole as f64) as f32;
            let top = k + 1 == parts.len();
            let bar = Rect::from_min_max(pos2(left, y), pos2(right, plot.bottom() + 8.0));
            let radius = if top { round } else { 0.0 };
            gpu::panel(&bars, bar, radius, [tint(*color); 2], Color32::TRANSPARENT);
            let above = parts.get(k + 1).map_or(0, |(r, _)| r - reached);
            let room = height * (above as f64 / whole as f64) as f32;
            if !top && room > 3.0 {
                let line = Rect::from_min_max(pos2(left, y - 1.5), pos2(right, y));
                gpu::panel(&bars, line, 0.0, [PAPER; 2], Color32::TRANSPARENT);
            }
        }
    }

    let labels = axis_labels(chart.edges, chart.step, pitch, cal);
    // Short steps are labelled where they start, long ones in the middle.
    let shift = match chart.step {
        Step::Minutes(_) | Step::Hours(_) => 0.0,
        _ => 0.5,
    };
    let mut free = f32::NEG_INFINITY;
    for (i, label) in labels.iter().enumerate().filter(|(_, l)| !l.is_empty()) {
        let face = theme::AXIS;
        let width = theme::line(&painter, label, face, 100.0).size().x;
        let center = plot.left() + (i as f32 + shift) * pitch;
        let center = center.min(rect.right() - width / 2.0);
        if center - width / 2.0 > free {
            theme::text(
                &painter,
                pos2(center, rect.bottom()),
                Align2::CENTER_BOTTOM,
                label,
                face,
            );
            free = center + width / 2.0 + 8.0;
        }
    }

    if let Some((a, b)) = dragged {
        let (from, to) = (chart.edges[a], chart.edges[b + 1]);
        let used: Traffic = chart.total[a..=b].iter().copied().sum();
        let rows = [(
            Color32::TRANSPARENT,
            "Release to zoom in",
            amount(chart.metric, used),
        )];
        let at = pos2((left_of(a) + left_of(b + 1)) / 2.0, plot.top() + 20.0);
        tip(ui, at, &span_label(from, to, cal), &rows);
        ctx.set_cursor_icon(CursorIcon::ResizeHorizontal);
        if response.drag_stopped() {
            return Some(Picked::Span(from, to));
        }
    } else if let Some(i) = hovered {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
        let (from, to) = (chart.edges[i], chart.edges[i + 1]);
        let whole = chart.total[i];
        let mut rows = Vec::new();
        let mut rest = chart.metric.of(whole);
        for layer in &chart.layers {
            let part = layer.series.get(i).copied().unwrap_or_default();
            if chart.metric.of(part) > 0 {
                rest -= chart.metric.of(part).min(rest);
                rows.push((layer.color, layer.name.as_str(), amount(chart.metric, part)));
            }
        }
        if rest > 0 && !rows.is_empty() {
            rows.push((OTHER, "Other", format::bytes(rest)));
        }
        let all = if from >= cal.seconds() {
            "Not yet".to_owned()
        } else if to <= chart.complete_from {
            "Not recorded".to_owned()
        } else {
            amount(chart.metric, whole)
        };
        rows.insert(0, (Color32::TRANSPARENT, "All", all));
        let top = y_of(chart.metric.of(whole) as f64);
        tip(
            ui,
            pos2(left_of(i) + pitch / 2.0, top),
            &span_label(from, to, cal),
            &rows,
        );
        if response.clicked() && from < cal.seconds() {
            return Some(Picked::Bar(from, to));
        }
    }
    None
}

fn amount(metric: Metric, traffic: Traffic) -> String {
    format::bytes(metric.of(traffic))
}

/// Shades the part of the plot from before the records are complete.
fn unrecorded(ui: &Ui, plot: Rect, chart: &Stack<'_>, left_of: impl Fn(usize) -> f32) {
    let first = chart.edges[0];
    if chart.complete_from <= first {
        return;
    }
    let i = chart.edges.partition_point(|e| *e <= chart.complete_from) - 1;
    let end = if i + 1 < chart.edges.len() {
        let (a, b) = (chart.edges[i], chart.edges[i + 1]);
        let within = (chart.complete_from - a) as f32 / (b - a) as f32;
        left_of(i) + within * (left_of(i + 1) - left_of(i))
    } else {
        plot.right()
    };
    let area = Rect::from_x_y_ranges(plot.left()..=end, plot.y_range());
    let fill = Color32::from_rgba_unmultiplied(110, 130, 138, 26);
    ui.painter().rect_filled(area, 6, fill);
    if area.width() > 84.0 {
        let text = "Not recorded";
        theme::text(
            ui.painter(),
            area.center(),
            Align2::CENTER_CENTER,
            text,
            theme::SMALL,
        );
    }
}

/// Usage by weekday and hour of the day.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct WeekMap {
    /// Hours one cell stands for.
    pub hours: usize,
    /// Seven rows from Monday. Bytes, and how many hours were recorded.
    pub cells: Vec<Vec<(u64, u32)>>,
}

impl WeekMap {
    pub fn new(hours: usize) -> Self {
        Self {
            hours,
            cells: vec![vec![(0, 0); 24 / hours]; 7],
        }
    }

    /// Counts one interval that starts at `at`, if any of it was recorded.
    pub fn add(&mut self, at: UnixTime, used: Traffic, cal: &Calendar) {
        let local = cal.at(at);
        let day = local.weekday().to_monday_zero_offset() as usize;
        let cell = &mut self.cells[day][local.hour() as usize / self.hours];
        cell.0 += used.total();
        cell.1 += self.hours as u32;
    }

    fn average(cell: (u64, u32)) -> u64 {
        cell.0 / u64::from(cell.1.max(1))
    }
}

pub fn week_map(ui: &mut Ui, rect: Rect, map: &WeekMap, cal: &Calendar) {
    const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];
    const NAMES: [&str; 7] = [
        "Mondays",
        "Tuesdays",
        "Wednesdays",
        "Thursdays",
        "Fridays",
        "Saturdays",
        "Sundays",
    ];
    let painter = ui.painter().clone();
    let plot = Rect::from_min_max(rect.min + vec2(32.0, 0.0), rect.max - vec2(0.0, 20.0));
    let columns = 24 / map.hours;
    let size = vec2(plot.width() / columns as f32, plot.height() / 7.0);
    let peak = map
        .cells
        .iter()
        .flatten()
        .map(|c| WeekMap::average(*c))
        .max();
    let peak = peak.unwrap_or(0).max(1) as f32;
    let first = cal.first_weekday.to_monday_zero_offset() as usize;
    let cell_at = |row: usize, column: usize| {
        let min = plot.min + vec2(column as f32 * size.x, row as f32 * size.y);
        Rect::from_min_size(min, size)
    };
    let response = ui.interact(plot, ui.scope_id().with("week-map"), Sense::hover());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(egui::Role::Canvas, true, "Usage by weekday and hour")
    });
    for row in 0..7 {
        let day = (first + row) % 7;
        let at = pos2(rect.left(), cell_at(row, 0).center().y);
        theme::text(&painter, at, Align2::LEFT_CENTER, DAYS[day], theme::AXIS);
        for column in 0..columns {
            let cell = map.cells[day][column];
            let fill = if cell.1 == 0 {
                theme::EMPTY.gamma_multiply(0.45)
            } else if cell.0 == 0 {
                theme::EMPTY
            } else {
                // Eased, or one busy evening would leave all else blank.
                let level = (WeekMap::average(cell) as f32 / peak).powf(0.6);
                mix(Color32::from_rgb(0xd3, 0xe3, 0xe9), theme::TEAL, level)
            };
            let inner = cell_at(row, column).shrink(1.0);
            painter.rect_filled(inner, 2, fill);
        }
    }
    for hour in [0, 6, 12, 18] {
        let x = plot.left() + hour as f32 / 24.0 * plot.width();
        let label = format!("{hour:02}:00");
        theme::text(
            &painter,
            pos2(x, rect.bottom()),
            Align2::LEFT_BOTTOM,
            &label,
            theme::AXIS,
        );
    }
    let Some(at) = response.hover_pos() else {
        return;
    };
    let inside = at - plot.min;
    let row = ((inside.y / size.y) as usize).min(6);
    let column = ((inside.x / size.x) as usize).min(columns - 1);
    let day = (first + row) % 7;
    let cell = map.cells[day][column];
    let from = column * map.hours;
    let title = format!("{}, {from:02}:00 – {:02}:00", NAMES[day], from + map.hours);
    let none = Color32::TRANSPARENT;
    let rows = if cell.1 == 0 {
        vec![(none, "", "Not recorded".to_owned())]
    } else {
        vec![
            (
                none,
                "On average",
                format!("{}/h", format::bytes(WeekMap::average(cell))),
            ),
            (none, "In total", format::bytes(cell.0)),
        ]
    };
    tip(ui, cell_at(row, column).center_top(), &title, &rows);
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::Weekday;

    #[test]
    fn the_week_map_uses_local_hours() {
        let cal = Calendar {
            now: "2026-12-26T14:42[Asia/Colombo]".parse().unwrap(),
            first_weekday: Weekday::Monday,
            since: 0,
        };
        let mut map = WeekMap::new(1);
        // 23:30 UTC on a Friday is five in the morning on Saturday in Colombo.
        let at = crate::time::seconds(&"2026-12-25T23:30[UTC]".parse().unwrap());
        map.add(at, Traffic { down: 600, up: 0 }, &cal);
        map.add(at + 7 * 86_400, Traffic { down: 200, up: 0 }, &cal);
        assert_eq!(map.cells[5][5], (800, 2));
        assert_eq!(WeekMap::average(map.cells[5][5]), 400);
        let mut coarse = WeekMap::new(3);
        coarse.add(at, Traffic { down: 600, up: 0 }, &cal);
        assert_eq!(coarse.cells[5][1], (600, 3));
    }
}
