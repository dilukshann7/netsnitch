//! Pieces for settings that several pages and dialogs share.

use egui::{Align2, Color32, CursorIcon, Pos2, Rect, Sense, Ui, pos2, vec2};
use netsnitch_protocol::{MIN_LIMIT, Rule, RuleKey, Target};

use crate::app::{Action, Cx};
use crate::explain::{self, Tone};
use crate::format::{self, SpeedUnit};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::widgets::{self, Look};
use crate::{changes, schedule};

/// Lays things out from top to bottom.
pub struct Flow {
    pub left: f32,
    pub width: f32,
    pub y: f32,
}

impl Flow {
    pub fn right(&self) -> f32 {
        self.left + self.width
    }

    pub fn take(&mut self, height: f32) -> Rect {
        let rect = Rect::from_min_size(pos2(self.left, self.y), vec2(self.width, height));
        self.y += height;
        rect
    }

    pub fn heading(&mut self, ui: &Ui, text: &str) {
        self.y += 18.0;
        let row = self.take(26.0);
        let at = row.left_top();
        theme::text(ui.painter(), at, Align2::LEFT_TOP, text, theme::TITLE);
    }

    /// A paragraph, indented by `indent`.
    pub fn words(&mut self, ui: &Ui, text: &str, face: Face, indent: f32) {
        let text = theme::paragraph(ui.painter(), text, face, self.width - indent, 6);
        let row = self.take(text.size().y);
        let at = row.min + vec2(indent, 0.0);
        ui.painter().galley(at, text, face.color);
    }
}

/// A card as tall as what is put into it, but at least `least`. How tall that
/// is only turns out while drawing, so a change shows one frame later.
fn height_id(ui: &Ui, name: &str) -> egui::Id {
    ui.scope_id().with(("card-height", name))
}

/// What a card's content took the last time it was shown.
pub fn height(ui: &Ui, name: &str) -> Option<f32> {
    ui.data(|d| d.get_temp(height_id(ui, name)))
}

pub fn card(
    ui: &mut Ui,
    at: Pos2,
    width: f32,
    least: f32,
    name: &str,
    add: impl FnOnce(&mut Ui, &mut Flow),
) -> Rect {
    let id = height_id(ui, name);
    let known = height(ui, name).unwrap_or(least);
    let rect = Rect::from_min_size(at, vec2(width, known.max(least)));
    widgets::card(ui.painter(), rect);
    let used = widgets::inside(ui, rect.expand(4.0), ("card", name), |ui| {
        let mut flow = Flow {
            left: at.x + 18.0,
            width: width - 36.0,
            y: at.y + 15.0,
        };
        add(ui, &mut flow);
        flow.y + 15.0 - at.y
    });
    if (used - known).abs() > 0.5 {
        ui.data_mut(|d| d.insert_temp(id, used));
        ui.ctx().request_repaint();
    }
    rect
}

pub struct Setting<'a> {
    pub label: &'a str,
    /// What it does, in one line.
    pub about: &'a str,
    pub on: bool,
    pub enabled: bool,
    /// Red while on, for what cuts things off.
    pub alarming: bool,
}

/// A switch with its label and explanation. Returns true when it was flipped.
pub fn setting(ui: &mut Ui, flow: &mut Flow, setting: &Setting<'_>) -> bool {
    let row = flow.take(26.0);
    let at = pos2(row.left(), row.center().y - 11.0);
    let color = if setting.alarming {
        theme::BAD
    } else {
        theme::TEAL
    };
    let switch = widgets::switch_colored(ui, at, setting.label, setting.on, setting.enabled, color);
    let color = if setting.enabled {
        theme::INK
    } else {
        theme::SOFT
    };
    let at = pos2(row.left() + 50.0, row.center().y);
    let face = theme::STRONG.color(color);
    theme::text(ui.painter(), at, Align2::LEFT_CENTER, setting.label, face);
    if !setting.about.is_empty() {
        flow.words(ui, setting.about, theme::SMALL, 50.0);
    }
    flow.y += 10.0;
    switch.clicked()
}

/// A speed that can be typed, or switched off.
pub struct Limit {
    pub on: bool,
    pub text: String,
    pub unit: SpeedUnit,
}

impl Limit {
    pub fn from(limit: Option<u64>) -> Self {
        let (text, unit) = limit.map_or(("1".into(), SpeedUnit::Mb), format::speed_input);
        Self {
            on: limit.is_some(),
            text,
            unit,
        }
    }

    pub fn parse(&self) -> Result<Option<u64>, String> {
        if !self.on {
            return Ok(None);
        }
        format::parse_speed(&self.text, self.unit, MIN_LIMIT).map(Some)
    }

    pub fn row(&mut self, ui: &mut Ui, flow: &mut Flow, label: &str) {
        let row = flow.take(40.0);
        let switch = pos2(row.left(), row.center().y - 11.0);
        if widgets::switch(ui, switch, label, self.on, true).clicked() {
            self.on = !self.on;
        }
        let at = pos2(row.left() + 50.0, row.center().y);
        theme::text(ui.painter(), at, Align2::LEFT_CENTER, label, theme::BODY);
        if !self.on {
            return;
        }
        let min = pos2(row.right() - 88.0, row.top() + 4.0);
        let unit = Rect::from_min_size(min, vec2(88.0, 32.0));
        let options = [
            (SpeedUnit::Kb, SpeedUnit::Kb.label()),
            (SpeedUnit::Mb, SpeedUnit::Mb.label()),
        ];
        let name = format!("{label} unit");
        widgets::dropdown(ui, unit, &name, &mut self.unit, &options);
        let left = (unit.left() - 82.0).max(at.x + 98.0);
        let max = pos2(unit.left() - 6.0, unit.bottom());
        let field = Rect::from_min_max(pos2(left, unit.top()), max);
        let name = format!("{label} speed");
        widgets::field(ui, field, &name, &mut self.text, None, "Speed");
    }
}

/// The two speed limits of one target at all times, typed but not saved yet.
pub struct Limits {
    target: Target,
    /// The saved rule this started from. A newer one replaces what was typed.
    base: Rule,
    down: Limit,
    up: Limit,
}

impl Limits {
    fn new(target: Target, base: Rule) -> Self {
        Self {
            target,
            base,
            down: Limit::from(base.down_limit),
            up: Limit::from(base.up_limit),
        }
    }

    /// Both rows, and the buttons to save them once something changed.
    pub fn edit(
        slot: &mut Option<Self>,
        ui: &mut Ui,
        flow: &mut Flow,
        target: Target,
        cx: &mut Cx<'_>,
    ) {
        let saved = cx.data.rule(target);
        let current = |l: &Self| l.target == target && l.base == saved;
        if !slot.as_ref().is_some_and(current) {
            *slot = Some(Self::new(target, saved));
        }
        let Some(draft) = slot else { return };
        draft.down.row(ui, flow, "Limit download");
        draft.up.row(ui, flow, "Limit upload");
        let parsed = draft.down.parse();
        let parsed = parsed.and_then(|down| draft.up.parse().map(|up| (down, up)));
        let rule = parsed.as_ref().ok().map(|(down_limit, up_limit)| Rule {
            down_limit: *down_limit,
            up_limit: *up_limit,
            access: saved.access,
        });
        if rule == Some(saved) {
            return;
        }
        let saving = cx.data.is_changing(target);
        let row = flow.take(40.0);
        let save = Rect::from_min_size(row.min + vec2(0.0, 4.0), vec2(108.0, 32.0));
        let label = if saving { "Saving…" } else { "Save limits" };
        let ready = rule.is_some() && !saving;
        if widgets::button(ui, save, label, None, Look::Teal, ready).clicked()
            && let Some(rule) = rule
        {
            cx.actions.push(change_rule(target, rule));
        }
        let undo = Rect::from_min_size(save.right_top() + vec2(8.0, 0.0), vec2(82.0, 32.0));
        if widgets::button(ui, undo, "Cancel", None, Look::Bare, true).clicked() {
            *slot = Some(Self::new(target, saved));
        } else if let Err(error) = &parsed {
            let at = pos2(undo.right() + 6.0, undo.center().y);
            let face = Face::new(12.5, Weight::Medium, theme::BAD);
            let room = row.right() - at.x;
            theme::fit(ui.painter(), at, Align2::LEFT_CENTER, error, face, room);
        }
    }
}

/// Puts a target's rule for all the time in place.
pub fn change_rule(target: Target, rule: Rule) -> Action {
    let schedule = None;
    Action::change(changes::set_rule(RuleKey { target, schedule }, rule))
}

/// Says which scheduled rule stands in for what is edited here, if one does.
pub fn takeover(ui: &Ui, flow: &mut Flow, target: Target, cx: &Cx<'_>) {
    if let Some((tone, text)) = explain::takeover(cx.data, target, &cx.calendar()) {
        let (fill, ink) = colors(tone);
        remark(ui, flow, &text, fill, ink);
    }
}

/// Background and text of a [`remark`].
pub fn colors(tone: Tone) -> (Color32, Color32) {
    match tone {
        Tone::Blocked => (ALARM, theme::BAD),
        Tone::Slowed => (CAREFUL, theme::WARN),
        Tone::Allowed => (CALM, theme::INK),
    }
}

/// A target's rules for certain times, each leading to its editor, and a way
/// to add one.
pub fn scheduled(ui: &mut Ui, flow: &mut Flow, target: Target, cx: &mut Cx<'_>) {
    let everything = target == Target::EVERYTHING;
    for (times, rule) in cx.data.scheduled(target) {
        let row = flow.take(46.0);
        let key = RuleKey {
            target,
            schedule: Some(times),
        };
        let id = ui.scope_id().with(("scheduled", key));
        let response = ui.interact(row.shrink2(vec2(0.0, 2.0)), id, Sense::click());
        response.widget_info(|| {
            let name = explain::key(cx.data, &key, &cx.calendar());
            egui::WidgetInfo::labeled(egui::Role::Button, true, format!("Open rule for {name}"))
        });
        let lit = ui.ctx().animate_bool(response.id, response.hovered());
        widgets::tile(ui.painter(), response.rect, 12.0, lit);
        widgets::focus_ring(ui.painter(), response.rect, 12.0, &response);
        let icon = pos2(row.left() + 20.0, row.center().y);
        let icon = Rect::from_center_size(icon, vec2(17.0, 17.0));
        let (active, state) = explain::times(times, &cx.now);
        let ink = if active { theme::TEAL } else { theme::SOFT };
        icons::paint(ui.painter(), icon, Icon::Clock, ink);
        let x = icon.right() + 12.0;
        let room = row.right() - 12.0 - x;
        let title = schedule::short(times, cx.first_weekday);
        let at = pos2(x, row.center().y - 1.0);
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_BOTTOM,
            &title,
            theme::STRONG,
            room,
        );
        let what = format::sentence(&explain::effects(rule, everything));
        let text = format!("{what}. {state}");
        let at = pos2(x, row.center().y + 1.0);
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_TOP,
            &text,
            theme::SMALL,
            room,
        );
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            cx.actions.push(Action::EditRule(key));
        }
    }
    let label = "Add rule for certain times";
    let row = flow.take(36.0);
    let width = widgets::button_width(ui, label, Some(Icon::Clock));
    let button = Rect::from_min_size(row.min + vec2(0.0, 2.0), vec2(width, 32.0));
    if widgets::button(ui, button, label, Some(Icon::Clock), Look::White, true).clicked() {
        cx.actions.push(Action::AddTimes(target));
    }
}

/// A tinted box with a remark in it.
pub fn remark(ui: &Ui, flow: &mut Flow, words: &str, fill: Color32, ink: Color32) {
    let face = Face::new(12.5, Weight::Medium, ink);
    let text = theme::paragraph(ui.painter(), words, face, flow.width - 24.0, 6);
    let rect = flow.take(text.size().y + 16.0);
    widgets::announce(ui, rect, egui::Role::Note, words);
    ui.painter().rect_filled(rect, 11, fill);
    ui.painter().galley(rect.min + vec2(12.0, 8.0), text, ink);
    flow.y += 8.0;
}

pub const CALM: Color32 = Color32::from_rgb(0xdd, 0xea, 0xee);
pub const CAREFUL: Color32 = Color32::from_rgb(0xff, 0xf0, 0xdb);
pub const ALARM: Color32 = Color32::from_rgb(0xfb, 0xe3, 0xe0);

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unsaved_limit_is_validated() {
        let limit = |on, text: &str| Limit {
            on,
            text: text.into(),
            unit: SpeedUnit::Kb,
        };
        assert_eq!(limit(false, "junk").parse(), Ok(None));
        assert_eq!(limit(true, "100").parse(), Ok(Some(102_400)));
        assert!(limit(true, "junk").parse().is_err());
        assert!(limit(true, "1").parse().is_err());
    }
}
