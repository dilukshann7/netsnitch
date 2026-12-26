//! When a rule applies: all the time, or on some days between two times.

use egui::{Align2, Color32, CursorIcon, Rect, Sense, Ui, pos2, vec2};
use jiff::civil::Weekday;
use netsnitch_protocol::Schedule;

use super::labelled;
use crate::allowance;
use crate::gpu;
use crate::pages::editor::Flow;
use crate::schedule::{self, WEEKDAYS, WEEKEND};
use crate::theme::{self, Face, Weight};
use crate::timeframe::parse_clock;
use crate::widgets;

pub struct Times {
    pub scheduled: bool,
    days: u8,
    from: String,
    to: String,
}

impl Times {
    pub fn new(schedule: Option<Schedule>) -> Self {
        let start = schedule.unwrap_or(Schedule {
            days: WEEKDAYS,
            from: 9 * 60,
            to: 17 * 60,
        });
        Self {
            scheduled: schedule.is_some(),
            days: start.days,
            from: schedule::clock(start.from),
            to: schedule::clock(start.to),
        }
    }

    pub fn read(&self) -> Result<Option<Schedule>, String> {
        if !self.scheduled {
            return Ok(None);
        }
        if self.days == 0 {
            return Err("Choose at least one day".into());
        }
        let time = |text: &str, which: &str| {
            // 24:00 is where the next day begins.
            let minute = parse_clock(text).map(|minute| (minute % (24 * 60)) as u16);
            minute.ok_or_else(|| format!("Enter {which} as a time such as 09:00"))
        };
        Ok(Some(Schedule {
            days: self.days,
            from: time(&self.from, "the start")?,
            to: time(&self.to, "the end")?,
        }))
    }

    pub fn show(&mut self, ui: &mut Ui, flow: &mut Flow, first: Weekday) {
        let place = labelled(ui, flow, "Applies");
        let options = [(false, "All the time"), (true, "At certain times")];
        widgets::tabs(ui, place, &mut self.scheduled, &options);
        if !self.scheduled {
            return;
        }
        let place = labelled(ui, flow, "Days");
        let pitch = (place.width() + 3.0) / 7.0;
        for (i, day) in schedule::week(first).enumerate() {
            let min = pos2(place.left() + i as f32 * pitch, place.top() + 1.0);
            let size = vec2(pitch - 3.0, place.height() - 2.0);
            let name = allowance::WEEKDAYS[usize::from(day)];
            let bit = 1 << day;
            let chosen = self.days & bit != 0;
            if toggle(ui, Rect::from_min_size(min, size), name, &name[..3], chosen) {
                self.days ^= bit;
            }
        }
        let row = flow.take(32.0);
        let mut x = place.left();
        for (label, days) in [
            ("Weekdays", WEEKDAYS),
            ("Weekend", WEEKEND),
            ("Every day", Schedule::EVERY_DAY),
        ] {
            let width = widgets::button_width(ui, label, None) - 12.0;
            let rect = Rect::from_min_size(pos2(x, row.top() - 1.0), vec2(width, 28.0));
            if toggle(ui, rect, label, label, self.days == days) {
                self.days = days;
            }
            x = rect.right() + 4.0;
        }
        let place = labelled(ui, flow, "Time");
        let field = place.with_max_x(place.left() + 84.0);
        widgets::field(ui, field, "Start time", &mut self.from, None, "09:00");
        let at = pos2(field.right() + 17.0, field.center().y);
        theme::text(ui.painter(), at, Align2::CENTER_CENTER, "to", theme::BODY);
        let field = field.translate(vec2(118.0, 0.0));
        widgets::field(ui, field, "End time", &mut self.to, None, "17:00");
        if let Ok(Some(schedule)) = self.read() {
            let text = format!("{}.", schedule::sentence(schedule, first));
            flow.words(ui, &text, theme::SMALL, 140.0);
        }
    }
}

/// A pill that stays pressed. `name` is what screen readers say.
fn toggle(ui: &mut Ui, rect: Rect, name: &str, label: &str, on: bool) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(("toggle", name)), Sense::click());
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, on, name));
    let fill = match (on, response.hovered()) {
        (true, _) => theme::TEAL,
        (false, true) => Color32::WHITE,
        (false, false) => theme::white(0.6),
    };
    let radius = rect.height() / 2.0;
    gpu::panel(ui.painter(), rect, radius, [fill; 2], Color32::TRANSPARENT);
    widgets::focus_ring(ui.painter(), rect, radius, &response);
    let ink = if on { Color32::WHITE } else { theme::INK };
    let face = Face::new(12.5, Weight::Medium, ink);
    let at = rect.center();
    theme::text(ui.painter(), at, Align2::CENTER_CENTER, label, face);
    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_times_are_read_and_checked() {
        let times = |days, from: &str, to: &str| {
            let times = Times {
                scheduled: true,
                days,
                from: from.into(),
                to: to.into(),
            };
            times.read()
        };
        let night = Schedule {
            days: 3,
            from: 22 * 60,
            to: 6 * 60,
        };
        assert_eq!(times(3, "22:00", "6"), Ok(Some(night)));
        assert_eq!(times(3, " 22.00", "06:00 "), Ok(Some(night)));
        let evening = Schedule { to: 0, ..night };
        assert_eq!(times(3, "22:00", "24:00"), Ok(Some(evening)));
        assert!(times(0, "22:00", "06:00").unwrap_err().contains("one day"));
        for wrong in ["", "25:00", "9:75", "noon"] {
            assert!(times(3, wrong, "06:00").unwrap_err().contains("start"));
            assert!(times(3, "09:00", wrong).unwrap_err().contains("end"));
        }
        assert_eq!(Times::new(Some(night)).read(), Ok(Some(night)));
        assert_eq!(Times::new(None).read(), Ok(None));
    }
}
