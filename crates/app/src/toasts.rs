//! Short messages at the bottom of the window, with a way to take back what
//! they report.

use std::time::{Duration, Instant};

use egui::{Align2, Area, Color32, Context, CursorIcon, Id, Order, Rect, Sense, pos2, vec2};

use crate::app::Action;
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::widgets;

struct Toast {
    text: String,
    good: bool,
    undo: Option<Action>,
    until: Instant,
}

#[derive(Default)]
pub struct Toasts(Vec<Toast>);

impl Toasts {
    pub fn push(&mut self, text: String, good: bool, undo: Option<Action>) {
        let secs = match (good, &undo) {
            (true, None) => 3,
            _ => 8,
        };
        self.0.push(Toast {
            text,
            good,
            undo,
            until: Instant::now() + Duration::from_secs(secs),
        });
    }

    /// Paints the newest few and returns what was taken back.
    pub fn show(&mut self, ctx: &Context, window: Rect) -> Option<Action> {
        const MOST: usize = 3;
        let now = Instant::now();
        self.0.retain(|t| t.until > now);
        let extra = self.0.len().saturating_sub(MOST);
        self.0.drain(..extra);
        let mut undone = None;
        let mut y = window.bottom() - 26.0;
        for (i, toast) in self.0.iter().enumerate().rev() {
            let undo = if toast.undo.is_some() { 62.0 } else { 0.0 };
            let response = Area::new(Id::unique(("toast", i)))
                .order(Order::Tooltip)
                .fixed_pos(pos2(window.left(), window.top()))
                .interactable(toast.undo.is_some())
                .constrain(false)
                .show(ctx, |ui| {
                    ui.set_clip_rect(window);
                    let painter = ui.painter().clone();
                    let face = Face::new(13.5, Weight::Medium, Color32::WHITE);
                    let text = theme::line(&painter, &toast.text, face, window.width() - 260.0);
                    let size = vec2(text.size().x + 52.0 + undo, 38.0);
                    let at = pos2(window.center().x, y);
                    let rect = Align2::CENTER_BOTTOM.anchor_size(at, size);
                    let said = ui.interact(rect, ui.scope_id().with("text"), Sense::hover());
                    said.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Status, true, &toast.text)
                    });
                    painter.rect_filled(rect, 19, theme::TIP);
                    let icon = rect.left_center() + vec2(22.0, 0.0);
                    let icon = Rect::from_center_size(icon, vec2(16.0, 16.0));
                    let (mark, color) = if toast.good {
                        (Icon::Check, Color32::from_rgb(0x7f, 0xd1, 0xae))
                    } else {
                        (Icon::Warning, Color32::from_rgb(0xff, 0xb0, 0x8a))
                    };
                    icons::paint(&painter, icon, mark, color);
                    let at = pos2(rect.left() + 37.0, rect.center().y - text.size().y / 2.0);
                    painter.galley(at, text, Color32::WHITE);
                    if undo == 0.0 {
                        return false;
                    }
                    let min = pos2(rect.right() - undo - 4.0, rect.top() + 4.0);
                    let button = Rect::from_min_size(min, vec2(undo, 30.0));
                    let response = ui.interact(button, ui.scope_id().with("undo"), Sense::click());
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, "Undo")
                    });
                    let lit = if response.hovered() { 0.26 } else { 0.14 };
                    painter.rect_filled(button, 15, theme::white(lit));
                    widgets::focus_ring(&painter, button, 15.0, &response);
                    let face =
                        Face::new(13.0, Weight::Semibold, Color32::from_rgb(0x9f, 0xd8, 0xea));
                    let center = button.center();
                    theme::text(&painter, center, Align2::CENTER_CENTER, "Undo", face);
                    response.on_hover_cursor(CursorIcon::PointingHand).clicked()
                });
            if response.inner {
                undone = Some(i);
            }
            y -= 46.0;
            ctx.request_repaint_after(toast.until - now);
        }
        undone.and_then(|i| self.0.remove(i).undo)
    }
}
