//! Choosing a timeframe: ready-made ones, or two dates and times.

use egui::{Align2, Color32, CursorIcon, Popup, PopupCloseBehavior, Rect, Sense, Ui, pos2, vec2};
use jiff::ToSpan;
use jiff::civil::Date;

use crate::gpu;
use crate::icons::Icon;
use crate::theme::{self, Face, Weight};
use crate::timeframe::{Calendar, Timeframe, fit, moment, parse_clock};
use crate::widgets::{self, Look};

#[derive(Default)]
pub struct Picker {
    pub open: bool,
    draft: Option<Draft>,
}

/// A custom timeframe while it is being put together.
struct Draft {
    /// Any day of the month the calendar shows.
    month: Date,
    first: Date,
    last: Date,
    /// The next clicked day ends the span instead of starting a new one.
    ending: bool,
    start: String,
    end: String,
}

impl Draft {
    fn new(shown: Timeframe, cal: &Calendar) -> Self {
        let (from, to) = shown.range(cal);
        let (first, last) = (cal.at(from), cal.at(to.min(cal.seconds()) - 1));
        // Full days read better than the minute a preset happens to start at.
        let (start, end) = match shown {
            Timeframe::Fixed { .. } => {
                let end = cal.at(to);
                let whole = end.hour() == 0 && end.minute() == 0;
                let end = if whole {
                    "24:00".into()
                } else {
                    end.strftime("%H:%M").to_string()
                };
                (first.strftime("%H:%M").to_string(), end)
            }
            _ => ("00:00".into(), "24:00".into()),
        };
        Self {
            month: last.date(),
            first: first.date(),
            last: last.date().max(first.date()),
            ending: false,
            start,
            end,
        }
    }

    /// The chosen span, or what is wrong with it.
    fn read(&self, cal: &Calendar) -> Result<Timeframe, &'static str> {
        const FORMAT: &str = "Write times like 14:30";
        let start = parse_clock(&self.start).ok_or(FORMAT)?;
        let end = parse_clock(&self.end).ok_or(FORMAT)?;
        let from = moment(self.first, start, cal).ok_or(FORMAT)?;
        let to = moment(self.last, end, cal).ok_or(FORMAT)?;
        if to <= from {
            return Err("The end is before the start");
        }
        if from >= cal.seconds() {
            return Err("That has not happened yet");
        }
        let (from, to) = fit(from, to, cal);
        Ok(Timeframe::of(from, to, cal))
    }

    fn click(&mut self, day: Date) {
        if self.ending && day >= self.first {
            self.last = day;
            self.ending = false;
        } else {
            (self.first, self.last) = (day, day);
            self.ending = true;
        }
    }
}

/// The button and its popup. Returns the timeframe that was picked.
pub fn show(
    ui: &mut Ui,
    rect: Rect,
    picker: &mut Picker,
    shown: Timeframe,
    cal: &Calendar,
) -> Option<Timeframe> {
    let response = widgets::menu_button(ui, rect, "Timeframe", &shown.label(cal));
    if response.clicked() {
        picker.open = !picker.open;
    }
    if !picker.open {
        picker.draft = None;
        return None;
    }
    let draft = picker.draft.get_or_insert_with(|| Draft::new(shown, cal));
    let mut open = true;
    let mut picked = None;
    Popup::from_response(&response)
        .open_bool(&mut open)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .align(egui::RectAlign::BOTTOM_END)
        .gap(6.0)
        .width(WIDTH + 20.0)
        .frame(widgets::popup_frame(10))
        .show(|ui| {
            let (area, _) = ui.allocate_exact_size(vec2(WIDTH, HEIGHT), Sense::hover());
            let list = Rect::from_min_size(area.min, vec2(PRESETS, HEIGHT));
            widgets::inside(ui, list, "presets", |ui| {
                ui.spacing_mut().item_spacing.y = 2.0;
                for (preset, label) in Timeframe::PRESETS {
                    if widgets::menu_item(ui, label, preset == shown).clicked() {
                        picked = Some(preset);
                    }
                }
            });
            let line = egui::Stroke::new(1.0, Color32::from_black_alpha(16));
            ui.painter().vline(list.right() + 9.0, area.y_range(), line);
            let custom = Rect::from_min_max(pos2(list.right() + 20.0, area.top()), area.max);
            widgets::inside(ui, custom, "custom", |ui| {
                if let Some(timeframe) = self::custom(ui, custom, draft, cal) {
                    picked = Some(timeframe);
                }
            });
        });
    picker.open = open && picked.is_none();
    picked
}

const PRESETS: f32 = 150.0;
const WIDTH: f32 = PRESETS + 20.0 + 252.0;
const HEIGHT: f32 = 342.0;

fn custom(ui: &mut Ui, area: Rect, draft: &mut Draft, cal: &Calendar) -> Option<Timeframe> {
    let painter = ui.painter().clone();
    let first = draft.month.first_of_month();
    let title = first.strftime("%B %Y").to_string();
    let head = Rect::from_min_size(area.min, vec2(area.width(), 32.0));
    theme::text(
        &painter,
        head.left_center() + vec2(6.0, 0.0),
        Align2::LEFT_CENTER,
        &title,
        theme::TITLE,
    );
    let button = |i: f32| {
        Rect::from_center_size(
            head.right_center() - vec2(16.0 + i * 34.0, 0.0),
            vec2(30.0, 30.0),
        )
    };
    if widgets::icon_button(ui, button(1.0), Icon::Back, "Previous month", Look::Bare).clicked()
        && let Ok(day) = first.checked_sub(1.month())
    {
        draft.month = day;
    }
    let today = cal.now.date();
    let later = first.checked_add(1.month()).ok().filter(|m| *m <= today);
    if let Some(month) = later
        && widgets::icon_button(ui, button(0.0), Icon::Forward, "Next month", Look::Bare).clicked()
    {
        draft.month = month;
    }

    let cell = vec2(area.width() / 7.0, 30.0);
    let grid = pos2(area.left(), head.bottom() + 24.0);
    let into = i64::from(first.weekday().since(cal.first_weekday));
    let start = first.checked_sub(into.days()).unwrap_or(first);
    for column in 0..7 {
        let name = start.checked_add(i64::from(column).days()).unwrap_or(start);
        let name = name.strftime("%a").to_string();
        let at = pos2(
            grid.x + (column as f32 + 0.5) * cell.x,
            head.bottom() + 12.0,
        );
        theme::text(&painter, at, Align2::CENTER_CENTER, &name[..2], theme::AXIS);
    }
    for i in 0..42 {
        let Ok(day) = start.checked_add(i64::from(i).days()) else {
            continue;
        };
        if day.month() != first.month() {
            continue;
        }
        let min = grid + vec2((i % 7) as f32 * cell.x, (i / 7) as f32 * cell.y);
        let slot = Rect::from_min_size(min, cell).shrink2(vec2(0.0, 1.0));
        let future = day > today;
        let sense = if future {
            Sense::hover()
        } else {
            Sense::click()
        };
        let response = ui.interact(slot, ui.scope_id().with(("day", day)), sense);
        let name = day.strftime("%B %-d, %Y").to_string();
        let inside = (draft.first..=draft.last).contains(&day);
        response
            .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, !future, inside, &name));
        let end = day == draft.first || day == draft.last;
        if inside {
            painter.rect_filled(slot, 0, Color32::from_rgb(0xdf, 0xec, 0xf1));
        }
        let knob = Rect::from_center_size(slot.center(), vec2(30.0, 28.0));
        if end {
            gpu::panel(&painter, knob, 10.0, [theme::TEAL; 2], Color32::TRANSPARENT);
        } else if response.hovered() && !future {
            let fill = Color32::from_rgb(0xd0, 0xe2, 0xe9);
            gpu::panel(&painter, knob, 10.0, [fill; 2], Color32::TRANSPARENT);
        }
        let color = match (end, future) {
            (true, _) => Color32::WHITE,
            (_, true) => theme::FAINT,
            _ => theme::INK,
        };
        let weight = if day == today {
            Weight::Semibold
        } else {
            Weight::Regular
        };
        let face = Face::new(13.0, weight, color);
        let text = day.day().to_string();
        theme::text(&painter, slot.center(), Align2::CENTER_CENTER, &text, face);
        widgets::focus_ring(&painter, knob, 10.0, &response);
        if !future && response.on_hover_cursor(CursorIcon::PointingHand).clicked() {
            draft.click(day);
        }
    }

    let y = grid.y + 6.0 * cell.y + 10.0;
    let half = (area.width() - 26.0) / 2.0;
    let from = Rect::from_min_size(pos2(area.left(), y), vec2(half, 32.0));
    let to = from.translate(vec2(half + 26.0, 0.0));
    widgets::field(ui, from, "Start time", &mut draft.start, None, "00:00");
    theme::text(
        &painter,
        pos2(area.center().x, from.center().y),
        Align2::CENTER_CENTER,
        "to",
        theme::SMALL,
    );
    widgets::field(ui, to, "End time", &mut draft.end, None, "24:00");

    let read = draft.read(cal);
    let row = Rect::from_min_size(pos2(area.left(), y + 40.0), vec2(area.width(), 34.0));
    let (words, face) = match &read {
        Ok(span) => (span.label(cal), theme::SMALL),
        Err(error) => ((*error).to_owned(), theme::SMALL.color(theme::BAD)),
    };
    let apply = Rect::from_min_size(pos2(row.right() - 74.0, row.top()), vec2(74.0, 32.0));
    let words = theme::paragraph(&painter, &words, face, apply.left() - 8.0 - row.left(), 2);
    painter.galley(
        pos2(row.left(), apply.center().y - words.size().y / 2.0),
        words,
        face.color,
    );
    let clicked = widgets::button(ui, apply, "Show", None, Look::Teal, read.is_ok()).clicked();
    read.ok().filter(|_| clicked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use jiff::civil::{Weekday, date};

    fn calendar() -> Calendar {
        Calendar {
            now: "2026-12-26T14:42:10[Asia/Colombo]".parse().unwrap(),
            first_weekday: Weekday::Monday,
            since: 0,
        }
    }

    #[test]
    fn two_clicks_make_a_span() {
        let cal = calendar();
        let mut draft = Draft::new(Timeframe::Today, &cal);
        assert_eq!(draft.read(&cal), Ok(Timeframe::Today));
        draft.click(date(2026, 12, 14));
        assert_eq!(draft.read(&cal).unwrap().label(&cal), "Mon, Dec 14");
        draft.click(date(2026, 12, 20));
        assert_eq!(draft.read(&cal).unwrap().label(&cal), "Dec 14 – 20");
        draft.click(date(2026, 12, 25));
        assert_eq!(draft.read(&cal), Ok(Timeframe::Yesterday), "a new span");
        draft.click(date(2026, 12, 24));
        assert_eq!(
            draft.read(&cal).unwrap().label(&cal),
            "Thu, Dec 24",
            "earlier restarts"
        );
    }

    #[test]
    fn times_are_checked_and_widened() {
        let cal = calendar();
        let mut draft = Draft::new(Timeframe::Today, &cal);
        (draft.start, draft.end) = ("9:10".into(), "10:05".into());
        assert_eq!(
            draft.read(&cal).unwrap().label(&cal),
            "Dec 26, 09:10 – 10:05"
        );
        draft.click(date(2026, 12, 1));
        assert_eq!(
            draft.read(&cal).unwrap().label(&cal),
            "Dec 1, 09:00 – 10:15"
        );
        draft.end = "8:00".into();
        assert!(draft.read(&cal).is_err());
        draft.end = "noon".into();
        assert!(draft.read(&cal).is_err());
        let mut late = Draft::new(Timeframe::Today, &cal);
        late.start = "23:00".into();
        assert!(late.read(&cal).is_err(), "the future");
    }
}
