//! The dashboard: what is happening now, today, and this week.

use std::collections::HashMap;
use std::time::Duration;

use egui::{Align2, Color32, CursorIcon, Id, Painter, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{AppId, Filter, Request, Scoped, Traffic};

use crate::app::{Action, Cx, GAP, Page};
use crate::charts::{self, Bars, Metric};
use crate::format::{self, CsvRow};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::timeframe::Timeframe;
use crate::widgets::{self, Look};
use crate::{answer, gpu, time};

const BIG: Face = Face::new(30.0, Weight::Figures, theme::INK);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Day {
    Today,
    Yesterday,
}

pub struct State {
    matrix_day: Day,
    metric: Metric,
}

impl Default for State {
    fn default() -> Self {
        Self {
            matrix_day: Day::Today,
            metric: Metric::Total,
        }
    }
}

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, name: Option<&str>, cx: &mut Cx<'_>) {
    let (from, to) = time::today(&cx.now);
    let totals = cx.data.get(
        Request::Totals {
            from,
            to,
            network: None,
        },
        Duration::from_secs(3),
    );
    let rows = answer!(totals, Totals).cloned().unwrap_or_default();
    let used: Traffic = rows.iter().map(|(_, s)| s.internet).sum();
    let split = cx.data.split(&rows);

    greeting(ui, area, name, used, &split, cx);

    let cards = Rect::from_min_max(pos2(area.left(), area.top() + 116.0), area.max);
    let column = (cards.width() - 2.0 * GAP) / 3.0;
    let place = |index: usize, share: f32, upper: bool| {
        let left = cards.left() + index as f32 * (column + GAP);
        let split = cards.top() + ((cards.height() - GAP) * share).round();
        if upper {
            Rect::from_min_max(pos2(left, cards.top()), pos2(left + column, split))
        } else {
            Rect::from_min_max(pos2(left, split + GAP), pos2(left + column, cards.bottom()))
        }
    };
    let short = cards.height() < 480.0;
    let first = if short { 0.40 } else { 0.36 };
    now_card(ui, place(0, first, true), cx);
    apps_card(ui, place(0, first, false), used, &split, cx);
    hours_card(ui, place(1, 0.475, true), state, cx);
    active_card(ui, place(1, 0.475, false), cx);
    insight_card(ui, place(2, 0.475, true), cx);
    week_card(ui, place(2, 0.475, false), state, cx);
}

fn greeting(
    ui: &mut Ui,
    area: Rect,
    name: Option<&str>,
    used: Traffic,
    split: &[(AppId, Traffic)],
    cx: &mut Cx<'_>,
) {
    let hello = time::greeting(&cx.now);
    let title = name.map_or_else(|| format!("{hello}."), |n| format!("{hello}, {n}."));
    let face = Face::new(32.0, Weight::Medium, Color32::WHITE);
    let at = area.min + vec2(4.0, 14.0);
    theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_TOP,
        &title,
        face,
        area.width() - 330.0,
    );
    let busy = split.iter().filter(|(_, t)| !t.is_zero()).count();
    let summary = match split.first() {
        Some((top, traffic)) if used.total() > 0 => format!(
            "You have used {} today across {}. {} used the most, {}.",
            format::bytes(used.total()),
            format::count(busy, "app", "apps"),
            cx.data.app_name(*top),
            format::bytes(traffic.total()),
        ),
        _ => "Nothing has used the internet yet today.".to_owned(),
    };
    let face = Face::new(14.5, Weight::Regular, Color32::from_rgb(0xe2, 0xee, 0xf1));
    let width = (area.width() * 0.44).max(360.0);
    let text = theme::paragraph(ui.painter(), &summary, face, width, 2);
    ui.painter()
        .galley(area.min + vec2(4.0, 56.0), text, face.color);

    let limit = "Limit an app";
    let width = widgets::button_width(ui, limit, None) + 6.0;
    let right = Rect::from_min_size(
        pos2(area.right() - width, area.top() + 34.0),
        vec2(width, 38.0),
    );
    if widgets::button(ui, right, limit, None, Look::White, !split.is_empty()).clicked()
        && let Some((app, _)) = split.first()
    {
        cx.actions.push(Action::OpenApp(*app));
    }
    let label = "Export CSV";
    let width = widgets::button_width(ui, label, None) + 6.0;
    let left = Rect::from_min_size(
        pos2(right.left() - width - 10.0, right.top()),
        vec2(width, 38.0),
    );
    let hover = "Save today's usage per app as a spreadsheet";
    if widgets::button(ui, left, label, None, Look::Outline, !split.is_empty())
        .on_hover_text(hover)
        .clicked()
    {
        let file = format!("netsnitch-{}.csv", cx.now.strftime("%Y-%m-%d"));
        cx.actions
            .push(Action::Export(file, export_rows(split, cx)));
    }
}

/// Per-app rows with exact byte counts.
pub fn export_rows(split: &[(AppId, Traffic)], cx: &Cx<'_>) -> Vec<CsvRow> {
    let header = ["App", "Path", "Download (bytes)", "Upload (bytes)"];
    let mut rows = vec![CsvRow {
        cells: header.map(str::to_owned).to_vec(),
    }];
    rows.extend(split.iter().map(|(id, traffic)| CsvRow {
        cells: vec![
            cx.data.app_name(*id).to_owned(),
            cx.data.app(*id).map_or_else(String::new, |a| a.path.clone()),
            traffic.down.to_string(),
            traffic.up.to_string(),
        ],
    }));
    rows
}

fn title(painter: &Painter, card: Rect, title: &str, sub: &str) {
    let at = card.min + vec2(18.0, 15.0);
    theme::text(painter, at, Align2::LEFT_TOP, title, theme::TITLE);
    theme::text(
        painter,
        at + vec2(0.0, 20.0),
        Align2::LEFT_TOP,
        sub,
        theme::SMALL,
    );
}

fn now_card(ui: &mut Ui, card: Rect, cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    widgets::card(&painter, card);
    let badge = Rect::from_min_size(card.min + vec2(18.0, 16.0), vec2(40.0, 40.0));
    gpu::panel(
        &painter,
        badge,
        12.0,
        [theme::white(0.42); 2],
        theme::white(0.3),
    );
    icons::paint(&painter, badge.shrink(10.0), Icon::Gauge, theme::TEAL);
    let at = badge.right_center() + vec2(12.0, 0.0);
    theme::text(&painter, at, Align2::LEFT_CENTER, "Right now", theme::TITLE);

    let rates: Vec<(f64, f64)> = cx
        .data
        .ticks
        .iter()
        .map(|t| format::scaled(t.total.internet, t.interval_ms))
        .collect();
    let (down, up): (Vec<_>, Vec<_>) = rates.iter().copied().unzip();
    let latest = rates.last().copied().unwrap_or_default();
    let ctx = ui.ctx().clone();
    let shown =
        |key: &str, value: f64| widgets::spring(&ctx, Id::unique(("now", key)), value).max(0.0);

    let (value, unit) = format::split_bytes(shown("down", latest.0));
    let base = card.left_bottom() + vec2(18.0, -46.0);
    let icon = Rect::from_center_size(base + vec2(9.0, -14.0), vec2(20.0, 20.0));
    icons::paint(&painter, icon, Icon::Down, theme::DOWN);
    let unit_face = Face::new(14.0, Weight::Medium, theme::SOFT);
    let number = theme::text(
        &painter,
        base + vec2(24.0, 4.0),
        Align2::LEFT_BOTTOM,
        &value,
        BIG,
    );
    let unit = format!("{unit}/s");
    theme::text(
        &painter,
        pos2(number.right() + 5.0, base.y - 2.0),
        Align2::LEFT_BOTTOM,
        &unit,
        unit_face,
    );
    let row = card.left_bottom() + vec2(18.0, -24.0);
    let icon = Rect::from_center_size(row + vec2(9.0, 0.0), vec2(15.0, 15.0));
    icons::paint(&painter, icon, Icon::Up, theme::UP);
    let up_now = format::rate(shown("up", latest.1));
    // A narrow card has no room for the word beside the chart's first label.
    let word = if card.width() < 380.0 { "" } else { " upload" };
    let runs = [(up_now.as_str(), theme::FIGURE), (word, theme::SMALL)];
    theme::runs(
        &painter,
        row + vec2(24.0, 0.0),
        Align2::LEFT_CENTER,
        &runs,
        180.0,
    );

    let left = card.left() + (card.width() * 0.45).max(158.0);
    let plot = Rect::from_min_max(pos2(left, card.top() + 14.0), card.max - vec2(6.0, 12.0));
    let since = cx.data.tick_at.elapsed().as_secs_f32();
    charts::live(ui, plot, &down, &up, since);

    // The line crawls at a few pixels a second, so 30 steps a second already
    // look continuous. In the background, one step per tick is enough.
    let moving = rates
        .iter()
        .rev()
        .take(charts::LIVE_SECS)
        .any(|(d, u)| d + u > 0.0);
    if moving && since < 1.0 && widgets::watched(&ctx) {
        ctx.request_repaint_after(Duration::from_millis(33));
    }
}

fn apps_card(ui: &mut Ui, card: Rect, used: Traffic, split: &[(AppId, Traffic)], cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    widgets::card(&painter, card);
    let sub = format!("{} used today", format::bytes(used.total()));
    title(&painter, card, "Where your data goes", &sub);
    let width = widgets::button_width(ui, "All apps", None);
    let button = Rect::from_min_size(
        pos2(card.right() - 16.0 - width, card.top() + 17.0),
        vec2(width, 32.0),
    );
    if widgets::button(ui, button, "All apps", None, Look::White, true).clicked() {
        cx.actions.push(Action::Go(Page::Apps));
    }
    let list = Rect::from_min_max(card.min + vec2(12.0, 62.0), card.max - vec2(12.0, 12.0));
    let split: Vec<_> = split.iter().filter(|(_, t)| !t.is_zero()).collect();
    if split.is_empty() {
        let body = "Apps appear here as soon as one uses the internet.";
        return widgets::nothing(&painter, list, Icon::Apps, "Nothing yet today", body);
    }
    let whole: u64 = split.iter().map(|(_, t)| t.total()).sum();
    let count = ((list.height() / 54.0).floor() as usize)
        .clamp(1, 8)
        .min(split.len());
    let step = (list.height() / count as f32).min(66.0);
    let place = |i: usize| {
        let min = list.min + vec2(0.0, i as f32 * step);
        Rect::from_min_size(min, vec2(list.width(), step - 5.0))
    };
    // All tiles before any content, so they are drawn in one go.
    let rows: Vec<_> = split
        .iter()
        .take(count)
        .enumerate()
        .map(|(i, (id, _))| {
            let response = ui.interact(place(i), ui.scope_id().with(("top", id)), Sense::click());
            let lit = ui.ctx().animate_bool(response.id, response.hovered());
            widgets::tile(&painter, place(i), 12.0, lit);
            response
        })
        .collect();
    for ((i, (id, traffic)), response) in split.iter().enumerate().zip(rows) {
        let row = place(i);
        let (path, name) = cx
            .data
            .app(*id)
            .map_or(("", "Unknown app"), |a| (&a.path, &a.name));
        response.widget_info(|| {
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open {name}"))
        });
        widgets::focus_ring(&painter, row, 12.0, &response);
        let icon =
            Rect::from_center_size(pos2(row.left() + 26.0, row.center().y), vec2(28.0, 28.0));
        cx.icons.paint(&painter, icon, path, name);
        let meter_width = (row.width() * 0.22).clamp(48.0, 92.0);
        let percent_left = row.right() - 48.0;
        let meter = Rect::from_center_size(
            pos2(percent_left - meter_width / 2.0, row.center().y),
            vec2(meter_width, 15.0),
        );
        let target = traffic.total() as f64 / whole as f64;
        let id = ui.scope_id().with(("meter", id));
        let share = widgets::spring_from(ui.ctx(), id, 0.0, target) as f32;
        widgets::meter(&painter, meter, share);
        let percent = format::percent(traffic.total(), whole);
        let at = pos2(row.right() - 10.0, row.center().y);
        theme::text(&painter, at, Align2::RIGHT_CENTER, &percent, theme::FIGURE);
        let x = icon.right() + 11.0;
        let room = meter.left() - 10.0 - x;
        let at = pos2(x, row.center().y - 1.0);
        theme::fit(&painter, at, Align2::LEFT_BOTTOM, name, theme::STRONG, room);
        let detail = if room < 135.0 {
            format::bytes(traffic.total())
        } else {
            format!(
                "↓ {}  ↑ {}",
                format::bytes(traffic.down),
                format::bytes(traffic.up)
            )
        };
        let at = pos2(x, row.center().y + 2.0);
        theme::fit(&painter, at, Align2::LEFT_TOP, &detail, theme::SMALL, room);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            cx.actions.push(Action::OpenApp(split[i].0));
        }
    }
}

fn hours_card(ui: &mut Ui, card: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    widgets::card(&painter, card);
    let edges = time::day_edges(&cx.now, 2);
    let (from, to) = match state.matrix_day {
        Day::Today => (edges[1], edges[2]),
        Day::Yesterday => (edges[0], edges[1]),
    };
    // Half hours when there is room for that many columns of dots.
    let step = if card.width() > 390.0 { 1800 } else { 3600 };
    let slots = time::slots(from, to, step);
    let request = Request::Series {
        edges: slots.clone(),
        app: None,
        network: None,
    };
    let series = cx.data.get(request, Duration::from_secs(5));
    let values: Vec<Traffic> = answer!(series, Series)
        .map(|rows| rows.iter().map(|s| s.internet).collect())
        .unwrap_or_else(|| vec![Traffic::ZERO; slots.len() - 1]);
    let total: Traffic = values.iter().copied().sum();
    let at = card.min + vec2(18.0, 15.0);
    theme::text(
        &painter,
        at,
        Align2::LEFT_TOP,
        "Usage over the day",
        theme::SMALL,
    );
    let face = Face::new(20.0, Weight::Medium, theme::INK);
    let sum = format::bytes(total.total());
    theme::text(&painter, at + vec2(0.0, 17.0), Align2::LEFT_TOP, &sum, face);
    let options = [(Day::Today, "Today"), (Day::Yesterday, "Yesterday")];
    let button = Rect::from_min_size(
        pos2(card.right() - 16.0 - 118.0, card.top() + 16.0),
        vec2(118.0, 34.0),
    );
    widgets::dropdown(ui, button, "Day", &mut state.matrix_day, &options);

    let zone = cx.now.time_zone().clone();
    let titles: Vec<_> = slots
        .windows(2)
        .map(|w| {
            format!(
                "{} – {}",
                time::clock(w[0], &zone),
                time::clock(w[1], &zone)
            )
        })
        .collect();
    let labels: Vec<_> = slots[..slots.len() - 1]
        .iter()
        .enumerate()
        .filter_map(|(i, at)| {
            let local = time::local(*at, &zone);
            (local.minute() == 0 && [0, 4, 8, 12, 16, 20].contains(&local.hour()))
                .then(|| (i, time::clock(*at, &zone)))
        })
        .collect();
    let now = time::seconds(&cx.now);
    let future = slots
        .iter()
        .take(values.len())
        .filter(|t| **t <= now)
        .count();
    let plot = Rect::from_min_max(card.min + vec2(18.0, 66.0), card.max - vec2(14.0, 14.0));
    let salt = if state.matrix_day == Day::Today {
        "today"
    } else {
        "yesterday"
    };
    charts::matrix(ui, plot, salt, &values, &titles, &labels, future);
}

/// Apps active in the last few seconds, steadiest first so rows do not jump.
fn recently_active(cx: &Cx<'_>) -> Vec<(AppId, f64, f64)> {
    const TICKS: usize = 10;
    let mut sums: HashMap<AppId, (Scoped, u32)> = HashMap::new();
    let recent = cx.data.ticks.iter().rev().take(TICKS);
    for tick in recent {
        for (id, bytes) in &tick.apps {
            let sum = sums.entry(*id).or_default();
            sum.0 += *bytes;
            sum.1 += tick.interval_ms;
        }
    }
    let rows: Vec<_> = sums.iter().map(|(id, (bytes, _))| (*id, *bytes)).collect();
    let now: HashMap<_, _> = cx
        .data
        .rates()
        .into_iter()
        .map(|(id, d, u)| (id, (d, u)))
        .collect();
    cx.data
        .split(&rows)
        .into_iter()
        .filter(|(_, t)| t.total() > 0)
        .map(|(id, _)| {
            let (down, up) = now.get(&id).copied().unwrap_or_default();
            (id, down, up)
        })
        .collect()
}

fn active_card(ui: &mut Ui, card: Rect, cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    widgets::card(&painter, card);
    let at = card.min + vec2(18.0, 17.0);
    theme::text(
        &painter,
        at,
        Align2::LEFT_TOP,
        "Active right now",
        theme::TITLE,
    );
    let width = widgets::button_width(ui, "View all", None);
    let button = Rect::from_min_size(
        pos2(card.right() - 10.0 - width, card.top() + 11.0),
        vec2(width, 30.0),
    );
    if widgets::button(ui, button, "View all", None, Look::Bare, true).clicked() {
        cx.actions.push(Action::Go(Page::Connections));
    }
    let list = Rect::from_min_max(card.min + vec2(12.0, 48.0), card.max - vec2(12.0, 10.0));
    let rows = recently_active(cx);
    if rows.is_empty() {
        let body = "No app has used the internet in the last few seconds.";
        return widgets::nothing(&painter, list, Icon::Connections, "All quiet", body);
    }
    const ROW: f32 = 52.0;
    let ctx = ui.ctx().clone();
    widgets::inside(ui, list, "active", |ui| {
        ScrollArea::vertical()
            .auto_shrink(false)
            .show_rows(ui, ROW, rows.len(), |ui, range| {
                for (id, down, up) in &rows[range] {
                    let (row, response) = ui
                        .allocate_exact_size(vec2(ui.available_width(), ROW - 6.0), Sense::click());
                    let painter = ui.painter();
                    let app = cx.data.app(*id);
                    let (path, name) = app.map_or(("", "Unknown app"), |a| (&a.path, &a.name));
                    let lit = ctx.animate_bool(response.id, response.hovered());
                    widgets::tile(painter, row, 12.0, lit);
                    let icon = Rect::from_center_size(
                        pos2(row.left() + 26.0, row.center().y),
                        vec2(30.0, 30.0),
                    );
                    cx.icons.paint(painter, icon, path, name);
                    let right = row.right() - 12.0;
                    let idle = down + up <= 0.0;
                    let color = if idle { theme::SOFT } else { theme::INK };
                    let text = format!("↓ {}", format::rate(*down));
                    let at = pos2(right, row.center().y - 1.0);
                    let a = theme::text(
                        painter,
                        at,
                        Align2::RIGHT_BOTTOM,
                        &text,
                        theme::FIGURE.color(color),
                    );
                    let text = format!("↑ {}", format::rate(*up));
                    let at = pos2(right, row.center().y + 2.0);
                    let face = Face {
                        weight: Weight::Figures,
                        ..theme::SMALL
                    };
                    let b = theme::text(painter, at, Align2::RIGHT_TOP, &text, face);
                    let x = icon.right() + 12.0;
                    let room = a.left().min(b.left()) - 12.0 - x;
                    let at = pos2(x, row.center().y - 1.0);
                    theme::fit(painter, at, Align2::LEFT_BOTTOM, name, theme::STRONG, room);
                    let sub = path_words(cx, *id);
                    let at = pos2(x, row.center().y + 2.0);
                    theme::fit(painter, at, Align2::LEFT_TOP, &sub, theme::SMALL, room);
                    if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
                        cx.actions.push(Action::OpenApp(*id));
                    }
                    ui.add_space(0.0);
                }
            });
    });
}

/// Which way an app's newest traffic went.
fn path_words(cx: &Cx<'_>, id: AppId) -> String {
    if cx.data.app(id).is_some_and(|a| a.carrier) {
        return "Carries other apps' traffic".into();
    }
    let bytes = cx
        .data
        .ticks
        .iter()
        .rev()
        .take(10)
        .fold(Scoped::default(), |mut sum, tick| {
            if let Some((_, b)) = tick.apps.iter().find(|(a, _)| *a == id) {
                sum += *b;
            }
            sum
        });
    let ways = [
        (bytes.internet, "Direct"),
        (bytes.proxied, "Through a proxy"),
        (bytes.vpn, "Through a VPN"),
    ];
    let used: Vec<_> = ways
        .iter()
        .filter(|(t, _)| !t.is_zero())
        .map(|(_, w)| *w)
        .collect();
    used.join(", ")
}

fn insight_card(ui: &mut Ui, card: Rect, cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    let shadow = Color32::from_rgba_unmultiplied(4, 48, 66, 46);
    gpu::shadow(
        &painter,
        card.shrink(6.0),
        widgets::RADIUS,
        10.0,
        20.0,
        shadow,
    );
    gpu::feature(&painter, card, widgets::RADIUS, 0.6);
    let (head, body) = insight(cx);
    let face = Face::new(22.0, Weight::Medium, Color32::WHITE);
    let head = theme::paragraph(&painter, &head, face, card.width() - 44.0, 2);
    let height = head.size().y;
    painter.galley(card.min + vec2(22.0, 20.0), head, face.color);
    let face = Face::new(14.5, Weight::Regular, Color32::from_rgb(0xdf, 0xec, 0xf0));
    let body = theme::paragraph(&painter, &body, face, card.width() * 0.76, 4);
    painter.galley(card.min + vec2(22.0, 26.0 + height), body, face.color);
    let width = widgets::button_width(ui, "Open Analytics", None);
    let button = Rect::from_min_size(card.left_bottom() + vec2(22.0, -54.0), vec2(width, 34.0));
    if widgets::button(ui, button, "Open Analytics", None, Look::White, true).clicked() {
        cx.actions
            .push(Action::Analyze(Timeframe::Today, Filter::default()));
    }
}

/// One true sentence about today against yesterday, and the numbers behind it.
fn insight(cx: &mut Cx<'_>) -> (String, String) {
    let quiet = || {
        (
            "A new day, a clean slate.".to_owned(),
            "Once today has some usage, it is compared with yesterday here.".to_owned(),
        )
    };
    let Some([yesterday, cut, today, now]) = time::versus_yesterday(&cx.now) else {
        return quiet();
    };
    let since = cx
        .data
        .status
        .as_ref()
        .map_or(i64::MAX, |s| s.recording_since);
    if since > yesterday {
        return (
            "Getting to know your usage.".into(),
            "Tomorrow this compares each day with the one before it, at the same time of day."
                .into(),
        );
    }
    let edges = vec![yesterday, cut, today, now];
    let request = Request::Series {
        edges,
        app: None,
        network: None,
    };
    let series = cx.data.get(request, Duration::from_secs(60));
    let Some([before, _, after]) = answer!(series, Series).map(Vec::as_slice) else {
        return (String::new(), String::new());
    };
    let (before, after) = (before.internet.total(), after.internet.total());
    let clock = time::clock(now, cx.now.time_zone());
    compare(before, after, &clock)
}

fn compare(before: u64, after: u64, clock: &str) -> (String, String) {
    let detail = format!(
        "{} by {clock} today, against {} by the same time yesterday.",
        format::bytes(after),
        format::bytes(before)
    );
    const NOTABLE: u64 = 10 * 1024 * 1024;
    let head = if before < NOTABLE && after < NOTABLE {
        "A quiet day so far.".to_owned()
    } else if before < NOTABLE {
        "Much busier than yesterday.".to_owned()
    } else {
        let change = (after as f64 / before as f64 - 1.0) * 100.0;
        if change.abs() < 5.0 {
            "About the same as yesterday.".to_owned()
        } else if change >= 100.0 {
            let times = after as f64 / before as f64;
            format!("{times:.1} times yesterday's usage.")
        } else if change > 0.0 {
            format!("Usage is up {change:.0}%.")
        } else {
            format!("Usage is down {:.0}%.", -change)
        }
    };
    (head, detail)
}

fn week_card(ui: &mut Ui, card: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let painter = ui.painter().clone();
    widgets::card(&painter, card);
    title(&painter, card, "Last 7 days", "Internet use per day");
    let button = Rect::from_min_size(
        pos2(card.right() - 16.0 - 122.0, card.top() + 16.0),
        vec2(122.0, 34.0),
    );
    widgets::dropdown(ui, button, "Direction", &mut state.metric, &Metric::ALL);
    let edges = time::day_edges(&cx.now, 7);
    let zone = cx.now.time_zone().clone();
    let day = |at: i64, pattern: &str| time::local(at, &zone).strftime(pattern).to_string();
    let labels: Vec<_> = edges[..7].iter().map(|at| day(*at, "%a")).collect();
    let titles: Vec<_> = edges[..7].iter().map(|at| day(*at, "%A, %b %-d")).collect();
    let request = Request::Series {
        edges: edges.clone(),
        app: None,
        network: None,
    };
    let series = cx.data.get(request, Duration::from_secs(5));
    let Some(rows) = answer!(series, Series) else {
        return;
    };
    let values: Vec<_> = rows.iter().map(|s| s.internet).collect();
    let plot = Rect::from_min_max(card.min + vec2(18.0, 64.0), card.max - vec2(16.0, 14.0));
    let chart = Bars {
        values: &values,
        labels: &labels,
        titles: &titles,
        metric: state.metric,
        marked: Some(6),
        selectable: true,
    };
    if let Some(i) = charts::bars(ui, plot, "week", &chart) {
        let day = Timeframe::of(edges[i], edges[i + 1], &cx.calendar());
        cx.actions.push(Action::Analyze(day, Filter::default()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn comparisons_say_what_happened() {
        let head = |before, after| compare(before, after, "10:30").0;
        assert_eq!(head(100 * MB, 134 * MB), "Usage is up 34%.");
        assert_eq!(head(100 * MB, 60 * MB), "Usage is down 40%.");
        assert_eq!(head(100 * MB, 102 * MB), "About the same as yesterday.");
        assert_eq!(head(100 * MB, 250 * MB), "2.5 times yesterday's usage.");
        assert_eq!(head(0, 0), "A quiet day so far.");
        assert_eq!(head(0, 900 * MB), "Much busier than yesterday.");
        assert_eq!(head(100 * MB, 0), "Usage is down 100%.");
    }
}
