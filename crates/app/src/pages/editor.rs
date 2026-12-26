//! Pieces for settings that several pages and dialogs share.

use egui::{Align2, Color32, Pos2, Rect, Ui, pos2, vec2};
use netsnitch_protocol::{MIN_LIMIT, Request, Rule, Target};

use crate::app::{Action, Cx};
use crate::format::{self, SpeedUnit};
use crate::theme::{self, Face, Weight};
use crate::widgets::{self, Look};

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

/// The two speed limits of one target, typed but not saved yet.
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
            cx.actions
                .push(Action::Change(Request::SetRule { target, rule }));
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

/// A tinted box with a remark in it.
pub fn remark(ui: &Ui, flow: &mut Flow, text: &str, fill: Color32, ink: Color32) {
    let face = Face::new(12.5, Weight::Medium, ink);
    let text = theme::paragraph(ui.painter(), text, face, flow.width - 24.0, 6);
    let rect = flow.take(text.size().y + 16.0);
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
