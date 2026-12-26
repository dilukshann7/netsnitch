//! Any stretch of time, split and narrowed down in any way: who used data,
//! where it went, when, and over which network.

pub(super) mod chart;
mod export;
pub(super) mod names;
mod picker;
pub(super) mod questions;
mod summary;
mod table;

use egui::{Align2, Color32, CursorIcon, Rect, ScrollArea, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{AppGroupId, Dimension, Filter, Key, Reach, UnixTime};

use super::{Sort, Table, heading};
use crate::app::{Cx, GAP};
use crate::charts::Metric;
use crate::gpu;
use crate::icons::{self, Icon};
use crate::pages;
use crate::theme::{self, Face, Weight};
use crate::timeframe::{Calendar, Step, Timeframe, span_label};
use crate::widgets::{self, Look};
use chart::{Layer, Picked, Stack, WeekMap};
use names::CHARTED;
use questions::{Basis, Frame, Keep, Shown, failure, gather, week_map};
use summary::tiles;
use table::{Col, Lines};

const DAY: i64 = 86_400;

pub struct State {
    pub timeframe: Timeframe,
    pub filter: Filter,
    pub tab: Dimension,
    pub search: String,
    pub picker: picker::Picker,
    /// One bar of the chart that everything below is about.
    pub chosen: Option<(UnixTime, UnixTime)>,
    /// Bar length, if not the natural one.
    step: Option<Step>,
    metric: Metric,
    /// What was shown before each zoom, innermost last.
    outer: Vec<(Timeframe, Option<Step>)>,
    sort: Sort<Col>,
    log_sort: Sort<Col>,
    colors: names::Colors,
    lines: Lines,
    charted: Keep,
    listed: Keep,
    before: Keep,
    apps: Keep,
    addresses: Keep,
    weeks: Vec<Keep>,
    week_map: Option<(Vec<usize>, WeekMap)>,
}

impl Default for State {
    fn default() -> Self {
        let sort = |key| Sort {
            key,
            descending: true,
        };
        Self {
            timeframe: Timeframe::Today,
            filter: Filter::default(),
            tab: Dimension::App,
            search: String::new(),
            picker: picker::Picker::default(),
            chosen: None,
            step: None,
            metric: Metric::Total,
            outer: Vec::new(),
            sort: sort(Col::Total),
            log_sort: sort(Col::Last),
            colors: names::Colors::default(),
            lines: Lines::default(),
            charted: Keep::default(),
            listed: Keep::default(),
            before: Keep::default(),
            apps: Keep::default(),
            addresses: Keep::default(),
            weeks: Vec::new(),
            week_map: None,
        }
    }
}

impl State {
    /// Starts over with a question another page came with.
    pub fn open(&mut self, timeframe: Timeframe, filter: Filter) {
        self.show(timeframe);
        // With one app picked, the list of apps would be a single row.
        if filter.app.is_some() && self.tab == Dimension::App {
            self.tab = Dimension::Site;
        } else if filter.app.is_none() {
            self.tab = Dimension::App;
        }
        self.filter = filter;
        self.search.clear();
    }

    fn show(&mut self, timeframe: Timeframe) {
        self.timeframe = timeframe;
        self.step = None;
        self.chosen = None;
        self.outer.clear();
    }

    pub fn zoom(&mut self, from: UnixTime, to: UnixTime, cal: &Calendar) {
        // Two of the finest bars are the least that shows anything.
        if to - from < 2 * cal.finest(from) || (from, to) == self.timeframe.range(cal) {
            return;
        }
        self.outer.push((self.timeframe, self.step));
        self.timeframe = Timeframe::of(from, to, cal);
        self.step = None;
        self.chosen = None;
    }

    fn zoom_out(&mut self) {
        if let Some((timeframe, step)) = self.outer.pop() {
            self.timeframe = timeframe;
            self.step = step;
            self.chosen = None;
        }
    }
}

pub fn show(ui: &mut Ui, area: Rect, state: &mut State, cx: &mut Cx<'_>) {
    let cal = cx.calendar();
    let compact = area.width() < 1100.0;
    let taken = if compact { 466.0 } else { 572.0 };
    // Controls first: what they change should show in this very frame.
    let controls = Rect::from_min_max(
        pos2(area.left(), area.top() + 14.0),
        pos2(area.right(), area.top() + 50.0),
    );
    // A group that is gone cannot be asked about.
    let gone = |id: AppGroupId| cx.data.loaded && cx.data.group(id).is_none();
    if state.filter.group.is_some_and(gone) {
        state.filter.group = None;
    }
    let export = self::controls(ui, controls, compact, state, cx, &cal);
    let frame = gather(ui, state, cx, cal);
    let (content, _) = heading(ui.painter(), area, "Analytics", &subtitle(&frame), taken);

    if export && let Some(view) = &frame.listed {
        cx.actions
            .push(export::action(state, &frame, &view.shown, cx));
    }
    // Room around the cards for their shadows.
    let view = content.expand2(vec2(14.0, 0.0));
    widgets::inside(ui, view, "analytics", |ui| {
        ScrollArea::vertical().auto_shrink(false).show(ui, |ui| {
            let origin = ui.cursor().min + vec2(14.0, 2.0);
            let width = content.width();
            let y = chips(
                ui,
                Rect::from_min_size(origin, vec2(width, 0.0)),
                state,
                &frame,
                cx,
            );
            let row = Rect::from_min_size(pos2(origin.x, y), vec2(width, 78.0));
            tiles(ui, row, &frame);
            let height = (content.height() * 0.42).clamp(218.0, 360.0);
            let row = Rect::from_min_size(pos2(origin.x, row.bottom() + GAP), vec2(width, height));
            pictures(ui, row, state, &frame, cx);
            let top = pos2(origin.x, row.bottom() + GAP);
            let end = breakdown(ui, top, width, view.bottom(), state, &frame, cx);
            ui.allocate_space(vec2(view.width() - 4.0, end + 2.0 - origin.y));
        });
    });
}

/// The row beside the title. Returns whether an export was asked for.
fn controls(
    ui: &mut Ui,
    row: Rect,
    compact: bool,
    state: &mut State,
    cx: &Cx<'_>,
    cal: &Calendar,
) -> bool {
    let mut right = row.right();
    let mut slot = |width: f32, gap: f32| {
        right -= width;
        let rect = Rect::from_min_size(pos2(right, row.top()), vec2(width, 36.0));
        right -= gap;
        rect
    };
    let has_data = state
        .listed
        .shown
        .as_ref()
        .is_some_and(|s| !s.analysis().groups.is_empty());
    let label = if compact { "CSV" } else { "Export CSV" };
    let width = widgets::button_width(ui, label, Some(Icon::Export));
    let export = widgets::button(
        ui,
        slot(width, 10.0),
        label,
        Some(Icon::Export),
        Look::White,
        has_data,
    )
    .on_hover_text("Save the table below as a spreadsheet")
    .clicked();
    let next = slot(36.0, 4.0);
    let middle = slot(if compact { 190.0 } else { 240.0 }, 4.0);
    let back = slot(36.0, 10.0);
    let reach = slot(152.0, 0.0);
    what(ui, reach, state, cx);
    for (rect, icon, name, by) in [
        (back, Icon::Back, "Earlier", -1),
        (next, Icon::Forward, "Later", 1),
    ] {
        let target = state.timeframe.step(by, cal);
        let id = ui.scope_id().with(name);
        let sense = if target.is_some() {
            Sense::click()
        } else {
            Sense::hover()
        };
        let response = ui.interact(rect, id, sense);
        let enabled = target.is_some();
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, name));
        let mut painter = ui.painter().clone();
        if !enabled {
            painter.multiply_opacity(0.45);
        }
        let lit = if response.hovered() && enabled {
            1.0
        } else {
            0.86
        };
        gpu::panel(
            &painter,
            rect,
            18.0,
            [theme::white(lit); 2],
            Color32::TRANSPARENT,
        );
        icons::paint(&painter, rect.shrink(10.0), icon, theme::INK);
        widgets::focus_ring(&painter, rect, 18.0, &response);
        if let Some(target) = target
            && response.on_hover_cursor(CursorIcon::PointingHand).clicked()
        {
            // Moving on keeps the way back out of a zoom.
            state.timeframe = target;
            state.chosen = None;
        }
    }
    if let Some(timeframe) = picker::show(ui, middle, &mut state.picker, state.timeframe, cal) {
        state.show(timeframe);
    }
    export
}

/// The menu for the route, with the app groups under it. A group becomes a
/// filter of its own beside the route.
fn what(ui: &mut Ui, rect: Rect, state: &mut State, cx: &Cx<'_>) {
    #[derive(Clone, Copy, PartialEq)]
    enum What {
        Route(Reach),
        Group(AppGroupId),
    }
    let groups = cx.data.catalog.groups.iter();
    let groups: Vec<_> = groups
        .map(|g| (g.id, format!("Group: {}", g.name)))
        .collect();
    let routes = names::REACHES.iter();
    let mut options: Vec<_> = routes.map(|(r, label)| (What::Route(*r), *label)).collect();
    options.extend(
        groups
            .iter()
            .map(|(id, name)| (What::Group(*id), name.as_str())),
    );
    let mut picked = What::Route(state.filter.reach);
    if widgets::dropdown(ui, rect, "Route", &mut picked, &options) {
        match picked {
            What::Route(reach) => state.filter.reach = reach,
            What::Group(id) => state.filter.group = Some(id),
        }
    }
}

fn subtitle(frame: &Frame) -> String {
    let cal = &frame.cal;
    let running = frame.scope.1 > cal.seconds();
    let span = span_label(frame.scope.0, frame.scope.1, cal);
    let so_far = if running { " so far" } else { "" };
    match &frame.basis {
        Basis::Loading => format!("{span}{so_far}"),
        Basis::With(a, b) => {
            format!("{span}{so_far}, compared with {}", span_label(*a, *b, cal))
        }
        Basis::None(why) => format!("{span}{so_far}, {why}"),
    }
}

/// Active filters and the chosen bar, each with a cross. Returns where the
/// rest of the page begins.
fn chips(ui: &mut Ui, top: Rect, state: &mut State, frame: &Frame, cx: &Cx<'_>) -> f32 {
    let parts = names::parts(cx, &state.filter);
    let chosen = state.chosen.map(|(a, b)| span_label(a, b, &frame.cal));
    if parts.is_empty() && chosen.is_none() {
        return top.top();
    }
    let mut at = top.min;
    let mut chip = |ui: &mut Ui, label: &str, name: String, closes: bool| {
        let face = Face::new(13.0, Weight::Medium, theme::INK);
        let text = theme::line(ui.painter(), label, face, 240.0);
        let width = text.size().x + if closes { 46.0 } else { 26.0 };
        if at.x + width > top.right() && at.x > top.left() {
            at = pos2(top.left(), at.y + 38.0);
        }
        let rect = Rect::from_min_size(at, vec2(width, 32.0));
        at.x += width + 8.0;
        let response = ui.interact(rect, ui.scope_id().with(("chip", &name)), Sense::click());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, &name));
        let fill = if response.hovered() {
            theme::white(0.98)
        } else {
            theme::white(0.84)
        };
        gpu::panel(ui.painter(), rect, 16.0, [fill; 2], Color32::TRANSPARENT);
        widgets::focus_ring(ui.painter(), rect, 16.0, &response);
        let left = rect.left() + 13.0;
        let color = if closes { theme::INK } else { theme::TEAL };
        let place = pos2(left, rect.center().y - text.size().y / 2.0);
        ui.painter()
            .galley_with_override_text_color(place, text, color);
        if closes {
            let cross =
                Rect::from_center_size(rect.right_center() - vec2(17.0, 0.0), vec2(14.0, 14.0));
            icons::paint(ui.painter(), cross, Icon::Close, theme::SOFT);
        }
        response.on_hover_cursor(CursorIcon::PointingHand).clicked()
    };
    let several = parts.len() + usize::from(chosen.is_some()) > 1;
    if let Some(label) = chosen
        && chip(ui, &label, format!("Remove {label}"), true)
    {
        state.chosen = None;
    }
    for (label, remove) in parts {
        if chip(ui, &label, format!("Remove {label}"), true) {
            remove(&mut state.filter);
        }
    }
    if several && chip(ui, "Clear all", "Clear all".into(), false) {
        state.filter = Filter::default();
        state.chosen = None;
    }
    at.y + 32.0 + 12.0
}

/// The chart and, for a week or more, the map of the week beside it.
fn pictures(ui: &mut Ui, row: Rect, state: &mut State, frame: &Frame, cx: &mut Cx<'_>) {
    let week = week_map(ui, state, frame, cx);
    let mut card = row;
    if let Some(map) = &week {
        let side = (row.width() * 0.29).clamp(270.0, 400.0);
        card.max.x -= side + GAP;
        let map_card = Rect::from_min_max(pos2(card.right() + GAP, row.top()), row.max);
        widgets::card(ui.painter(), map_card);
        let at = map_card.min + vec2(18.0, 15.0);
        let title = theme::text(
            ui.painter(),
            at,
            Align2::LEFT_TOP,
            "Time of week",
            theme::TITLE,
        );
        let at = pos2(title.right() + 10.0, title.bottom());
        theme::text(
            ui.painter(),
            at,
            Align2::LEFT_BOTTOM,
            "Average per hour",
            theme::SMALL,
        );
        let plot = Rect::from_min_max(
            map_card.min + vec2(18.0, 50.0),
            map_card.max - vec2(16.0, 12.0),
        );
        chart::week_map(ui, plot, map, &frame.cal);
    }
    usage_chart(ui, card, state, frame, cx);
}

fn usage_chart(ui: &mut Ui, card: Rect, state: &mut State, frame: &Frame, cx: &mut Cx<'_>) {
    widgets::card(ui.painter(), card);
    // Controls, from the right.
    let steps = Step::choices(frame.range.0, frame.range.1, &frame.cal);
    let label = |step: Step| {
        Step::ALL
            .iter()
            .find(|(s, _)| *s == step)
            .map_or("", |(_, l)| l)
    };
    let mut options: Vec<_> = steps.iter().map(|s| (*s, label(*s))).collect();
    if !steps.contains(&frame.step) {
        options.push((frame.step, label(frame.step)));
    }
    let slot = Rect::from_min_size(card.right_top() + vec2(-138.0, 12.0), vec2(122.0, 32.0));
    let mut step = frame.step;
    if widgets::dropdown(ui, slot, "Bar length", &mut step, &options) {
        state.step = Some(step);
        state.chosen = None;
    }
    let slot = slot
        .translate(vec2(-120.0, 0.0))
        .with_max_x(slot.left() - 8.0);
    widgets::dropdown(ui, slot, "Direction", &mut state.metric, &Metric::ALL);
    let mut right = slot.left() - 8.0;
    if let Some((outer, _)) = state.outer.last() {
        let label = format!("Back to {}", lower_first(&outer.label(&frame.cal)));
        let width = widgets::button_width(ui, &label, Some(Icon::Back)).min(236.0);
        let slot = Rect::from_min_size(pos2(right - width, slot.top()), vec2(width, 32.0));
        if widgets::button(ui, slot, &label, Some(Icon::Back), Look::Teal, true).clicked() {
            state.zoom_out();
        }
        right = slot.left() - 8.0;
    }

    let Some(view) = &frame.charted else {
        let error = failure(state, frame, cx);
        return waiting(ui, card, error);
    };
    let shown = &view.shown;
    let analysis = shown.analysis();
    let at = card.min + vec2(18.0, 17.0);
    let what = match state.metric {
        Metric::Total => "",
        Metric::Download => ", download",
        Metric::Upload => ", upload",
    };
    let subject = names::subject(state.filter.reach);
    let title = format!("{subject} by {}{what}", names::by(shown.by()));
    let room = right - at.x;
    let title = theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_TOP,
        &title,
        theme::TITLE,
        room,
    );
    let note = match failure(state, frame, cx) {
        Some(error) => Some((format!("Not up to date: {error}"), theme::BAD)),
        None if analysis.complete_from > shown.edges()[0] => {
            let from = moment(analysis.complete_from, &frame.cal);
            Some((format!("Recorded from {from}"), theme::SOFT))
        }
        None => None,
    };
    if let Some((text, color)) = note {
        let at = pos2(title.right() + 12.0, title.bottom());
        let face = theme::SMALL.color(color);
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_BOTTOM,
            &text,
            face,
            right - at.x,
        );
    }

    let groups: Vec<_> = analysis
        .groups
        .iter()
        .filter(|g| !g.series.is_empty())
        .collect();
    let groups = &groups[..groups.len().min(CHARTED)];
    let keys: Vec<_> = groups.iter().map(|g| g.key.clone()).collect();
    let colors = state.colors.assign(&keys);
    let layers: Vec<_> = groups
        .iter()
        .zip(&colors)
        .filter(|(g, _)| !g.total.is_zero())
        .map(|(group, color)| Layer {
            name: names::describe(cx, &group.key, group.host.as_ref()).title,
            color: *color,
            series: &group.series,
        })
        .collect();
    legend(
        ui,
        card,
        state,
        shown,
        &layers,
        groups.iter().map(|g| &g.key),
    );

    let plot = Rect::from_min_max(card.min + vec2(18.0, 78.0), card.max - vec2(16.0, 12.0));
    if shown.total().is_zero() {
        let over = frame.scope.0 >= frame.cal.seconds();
        let text = if over {
            "This time has not come yet."
        } else if state.filter == Filter::default() {
            "No app used the internet, or NetSnitch was not recording yet."
        } else {
            "Nothing matches all filters. Remove one to see more."
        };
        return widgets::nothing(
            ui.painter(),
            plot,
            Icon::Analytics,
            "Nothing in this timeframe",
            text,
        );
    }
    let picked = ui
        .scope(|ui| {
            if view.late {
                ui.multiply_opacity(0.5);
            }
            let stack = Stack {
                edges: shown.edges(),
                step: frame.step,
                total: &analysis.total,
                layers,
                metric: state.metric,
                chosen: state.chosen,
                complete_from: analysis.complete_from,
            };
            chart::stack(ui, plot, &stack, &frame.cal)
        })
        .inner;
    // A picture of an older question must not steer the new one.
    let current = shown.edges() == frame.edges;
    match picked.filter(|_| current) {
        Some(Picked::Bar(from, to)) => {
            let bar = Some((from, to));
            state.chosen = if state.chosen == bar { None } else { bar };
        }
        Some(Picked::Span(from, to)) => state.zoom(from, to, &frame.cal),
        None => {}
    }
}

fn lower_first(text: &str) -> String {
    // Month and weekday names keep their capital.
    let sentence = ["Last", "Today", "Yesterday", "This", "All"];
    if sentence.iter().any(|w| text.starts_with(w)) {
        text[..1].to_lowercase() + &text[1..]
    } else {
        text.to_owned()
    }
}

fn moment(at: UnixTime, cal: &Calendar) -> String {
    let local = cal.at(at);
    let today = local.date() == cal.now.date();
    local
        .strftime(if today { "%H:%M" } else { "%b %-d, %H:%M" })
        .to_string()
}

/// Names the colors. A click narrows the page to that group.
fn legend<'a>(
    ui: &mut Ui,
    card: Rect,
    state: &mut State,
    shown: &Shown,
    layers: &[Layer<'_>],
    keys: impl Iterator<Item = &'a Key>,
) {
    let y = card.top() + 60.0;
    let mut x = card.left() + 18.0;
    let right = card.right() - 16.0;
    let rest = shown.analysis().group_count as usize > layers.len();
    let entries = layers.len() + usize::from(rest);
    let share = ((right - x) / entries.max(1) as f32 - 30.0).clamp(40.0, 190.0);
    for (layer, key) in layers.iter().zip(keys) {
        let text = theme::line(
            ui.painter(),
            &layer.name,
            theme::SMALL.color(theme::INK),
            share,
        );
        let rect = Rect::from_min_size(pos2(x, y - 10.0), vec2(text.size().x + 16.0, 20.0));
        let response = ui.interact(rect, ui.scope_id().with(("legend", key)), Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::labeled(
                egui::Role::Button,
                true,
                format!("Show only {}", layer.name),
            )
        });
        let rim = egui::Stroke::new(1.0, gpu::mix(layer.color, theme::INK, 0.22));
        ui.painter().circle(pos2(x + 4.5, y), 4.5, layer.color, rim);
        let at = pos2(x + 15.0, y - text.size().y / 2.0);
        ui.painter().galley(at, text, theme::INK);
        x = rect.right() + 16.0;
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            names::toggle(&mut state.filter, key);
        }
    }
    if rest && !layers.is_empty() {
        ui.painter()
            .circle_filled(pos2(x + 4.5, y), 4.5, names::OTHER);
        let at = pos2(x + 15.0, y);
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            "Other",
            theme::SMALL.color(theme::INK),
            right - at.x,
        );
    }
}

fn waiting(ui: &Ui, card: Rect, error: Option<String>) {
    let (title, text) = match error {
        Some(error) => ("This could not be loaded", crate::format::sentence(&error)),
        None => ("Loading…", String::new()),
    };
    widgets::nothing(ui.painter(), card, Icon::Analytics, title, &text);
}

/// The tabs and the table under them. Returns where the card ends.
fn breakdown(
    ui: &mut Ui,
    at: egui::Pos2,
    width: f32,
    floor: f32,
    state: &mut State,
    frame: &Frame,
    cx: &mut Cx<'_>,
) -> f32 {
    const BAR: f32 = 54.0;
    const HEAD: f32 = 34.0;
    let log = state.tab == Dimension::Connection;
    let sort = if log { state.log_sort } else { state.sort };
    let view = frame.listed.clone();
    if let Some(view) = &view {
        let before = frame.before.as_ref().map(|v| &v.shown);
        let search = state.search.clone();
        state.lines.update(cx, &view.shown, before, sort, &search);
    }
    let rows = if view.is_some() {
        state.lines.lines.len()
    } else {
        0
    };
    let analysis = view.as_ref().map(|v| v.shown.analysis());
    let cut = analysis.is_some_and(|a| a.group_count as usize > a.groups.len());
    let foot = if cut { 40.0 } else { 10.0 };
    let height = BAR + HEAD + (rows as f32 * table::ROW).max(130.0) + foot;
    let card = Rect::from_min_size(at, vec2(width, height.max(floor - at.y - 2.0)));
    widgets::card(ui.painter(), card);

    // Head and tabs stay in view while the rows scroll under them.
    let visible = ui.clip_rect();
    let pinned =
        at.y.max(visible.top())
            .min(card.bottom() - BAR - HEAD - foot);
    let by = view.as_ref().map_or(state.tab, |v| v.shown.by());
    let table = Table::new(
        table::columns(by, width),
        card.left() + 20.0,
        card.right() - 20.0,
    );
    let first = card.top() + BAR + HEAD;
    let mut clicked = None;
    if let (Some(view), Some(analysis)) = (&view, analysis) {
        let charted = frame.charted.as_ref().filter(|c| c.shown.by() == by);
        let keys: Vec<_> = charted
            .into_iter()
            .flat_map(|c| &c.shown.analysis().groups)
            .filter(|g| !g.series.is_empty())
            .take(CHARTED)
            .map(|g| g.key.clone())
            .collect();
        let colors = state.colors.assign(&keys);
        let colors: Vec<_> = keys.into_iter().zip(colors).collect();
        let paint = table::Paint {
            table: &table,
            analysis,
            filter: &state.filter,
            colors: &colors,
            whole: view.shown.total().total(),
            one_day: frame.scope.1 - frame.scope.0 <= DAY + 3600,
            end: frame.scope.1,
            cal: &frame.cal,
        };
        let top = pinned + BAR + HEAD;
        let from = ((top - first) / table::ROW).floor().max(0.0) as usize;
        let shown = ((visible.bottom() - first) / table::ROW).ceil().max(0.0) as usize;
        let clip = Rect::from_min_max(pos2(visible.left(), top), visible.max);
        ui.scope(|ui| {
            ui.shrink_clip_rect(clip);
            if view.late {
                ui.multiply_opacity(0.5);
            }
            for (i, line) in state.lines.lines.iter().enumerate().take(shown).skip(from) {
                let min = pos2(card.left(), first + i as f32 * table::ROW);
                let row = Rect::from_min_size(min, vec2(width, table::ROW));
                clicked = clicked.take().or(paint.row(ui, row, line, cx));
            }
        });
        if cut {
            let text = format!(
                "The {} largest of {}. A shorter timeframe or a filter brings up the rest.",
                analysis.groups.len(),
                analysis.group_count
            );
            let at = pos2(card.left() + 20.0, first + rows as f32 * table::ROW + 18.0);
            theme::text(ui.painter(), at, Align2::LEFT_CENTER, &text, theme::SMALL);
        }
    }
    if let Some(key) = clicked {
        names::toggle(&mut state.filter, &key);
    }

    let bar = Rect::from_min_size(pos2(card.left(), pinned), vec2(width, BAR));
    if pinned > at.y {
        let back = Rect::from_min_size(bar.min, vec2(width, BAR + HEAD));
        gpu::panel(
            ui.painter(),
            back,
            0.0,
            [Color32::from_rgb(0xea, 0xf1, 0xf3); 2],
            Color32::TRANSPARENT,
        );
        // Clicks between the controls must not reach the rows behind.
        ui.interact(back, ui.scope_id().with("pinned"), Sense::click());
    }
    let tabs = Rect::from_min_size(
        bar.min + vec2(14.0, 10.0),
        vec2((width - 260.0).min(620.0), 36.0),
    );
    if widgets::tabs(ui, tabs, &mut state.tab, &table::TABS) {
        state.search.clear();
    }
    let field = Rect::from_min_size(
        pos2(bar.right() - 214.0, bar.top() + 10.0),
        vec2(200.0, 36.0),
    );
    let hint = "Search this list";
    let search = widgets::field(
        ui,
        field,
        "Search breakdown",
        &mut state.search,
        Some(Icon::Search),
        hint,
    );
    if ui.input(|i| i.modifiers.command && i.key_pressed(egui::Key::F)) {
        search.request_focus();
    }
    let head = Rect::from_min_size(bar.left_bottom(), vec2(width, HEAD - 2.0));
    let sort = if log {
        &mut state.log_sort
    } else {
        &mut state.sort
    };
    table.header(ui, head, sort, table::text_first);

    if rows == 0 {
        let body = Rect::from_min_max(pos2(card.left(), first), card.max);
        let (title, text) = match analysis {
            None if failure(state, frame, cx).is_some() => {
                ("Nothing to list", "See above for why.")
            }
            None => ("Loading…", ""),
            Some(a) if !a.groups.is_empty() => {
                ("Nothing matches your search", "Try fewer letters.")
            }
            Some(_) => (
                "Nothing to list",
                "There was no traffic like this in the timeframe.",
            ),
        };
        widgets::nothing(ui.painter(), body, Icon::Search, title, text);
    }
    card.bottom()
}

/// The filter another page passes along when it only knows an app or network.
pub fn only(
    app: Option<netsnitch_protocol::AppId>,
    network: Option<netsnitch_protocol::NetworkId>,
) -> Filter {
    Filter {
        app,
        network,
        reach: Reach::Internet,
        ..Filter::default()
    }
}

/// The span the lists on other pages call by the same name.
pub fn timeframe(span: pages::Span) -> Timeframe {
    match span {
        pages::Span::Today => Timeframe::Today,
        pages::Span::Week => Timeframe::Week,
        pages::Span::Month => Timeframe::Month,
        pages::Span::Ever => Timeframe::Ever,
    }
}
