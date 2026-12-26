//! How far along a data allowance is, drawn the same on every page.

use egui::{Align2, Color32, Rect, Ui, pos2, vec2};
use netsnitch_protocol::AllowanceState;

use super::editor::Flow;
use crate::app::{Action, Cx};
use crate::icons::Icon;
use crate::theme::{self, Face, Weight};
use crate::widgets::{self, Look};
use crate::{allowance, explain, format};

/// From here on an allowance is worth a warning.
pub const CLOSE: f64 = 0.8;

fn color(share: f64) -> Color32 {
    if share >= 1.0 {
        theme::BAD
    } else if share >= CLOSE {
        Color32::from_rgb(0xc9, 0x7a, 0x10)
    } else {
        theme::TEAL
    }
}

/// Used, left, when it starts over and where it is heading, with a button to
/// edit it. `named` puts the network's name on top.
pub fn meter(ui: &mut Ui, flow: &mut Flow, state: &AllowanceState, named: bool, cx: &mut Cx<'_>) {
    let cal = cx.calendar();
    let look = allowance::outlook(state, cal.seconds());
    let holder = explain::holder(cx.data, state.network);
    let row = flow.take(30.0);
    let edit = Rect::from_center_size(row.right_center() - vec2(13.0, 0.0), vec2(30.0, 30.0));
    let name = format!("Edit data allowance for {holder}");
    if widgets::icon_button(ui, edit, Icon::Edit, &name, Look::Bare).clicked() {
        cx.actions.push(Action::EditAllowance(state.network));
    }
    let of = format!(
        "of {}{} {}",
        format::bytes(state.allowance.bytes),
        allowance::counted(state.allowance.counted),
        allowance::per(state.allowance.period),
    );
    let used = format::bytes(state.used);
    let big = Face::new(18.0, Weight::Medium, theme::INK);
    if named {
        let at = row.left_center();
        let room = edit.left() - 8.0 - at.x;
        theme::fit(
            ui.painter(),
            at,
            Align2::LEFT_CENTER,
            &holder,
            theme::STRONG,
            room,
        );
    }
    let row = if named { flow.take(26.0) } else { row };
    let runs = [
        (used.as_str(), big),
        ("  ", theme::SMALL),
        (of.as_str(), theme::SMALL),
    ];
    let room = if named { flow.width } else { flow.width - 40.0 };
    theme::runs(
        ui.painter(),
        row.left_center(),
        Align2::LEFT_CENTER,
        &runs,
        room,
    );

    flow.y += 6.0;
    let track = flow.take(9.0);
    let painter = ui.painter();
    painter.rect_filled(track, 5, Color32::from_rgb(0xdc, 0xe3, 0xe6));
    let id = ui.scope_id().with(("allowance", state.network));
    let share = widgets::spring_from(ui.ctx(), id, 0.0, look.share.min(1.0)) as f32;
    if state.used > 0 {
        let size = vec2((track.width() * share).max(9.0), track.height());
        let filled = Rect::from_min_size(track.min, size);
        painter.rect_filled(filled, 5, color(look.share));
    }
    // Where an even use of the allowance would be by now.
    let length = (state.period_end - state.period_start).max(1) as f32;
    let passed = (cal.seconds() - state.period_start) as f32 / length;
    let x = track.left() + track.width() * passed.clamp(0.0, 1.0);
    let line = egui::Stroke::new(1.5, theme::INK.gamma_multiply(0.55));
    painter.vline(x, track.y_range().expand(2.5), line);
    flow.y += 6.0;

    let row = flow.take(18.0);
    let percent = (look.share * 100.0).floor();
    let left = if state.is_used_up() {
        let over = state.used - state.allowance.bytes;
        if over > 0 {
            format!("Used up, {} over", format::bytes(over))
        } else {
            "Used up".into()
        }
    } else {
        format!("{percent:.0}% used, {} left", format::bytes(look.left))
    };
    let ink = if look.share >= CLOSE {
        color(look.share)
    } else {
        theme::INK
    };
    let face = Face::new(12.5, Weight::Medium, ink);
    let used = theme::text(
        ui.painter(),
        row.left_center(),
        Align2::LEFT_CENTER,
        &left,
        face,
    );
    let over = format!(
        "Starts over {}",
        allowance::starts_over(state.period_end, &cal)
    );
    let room = row.right() - used.right() - 12.0;
    let line = theme::line(ui.painter(), &over, theme::SMALL, f32::INFINITY);
    if line.size().x <= room {
        let at = pos2(row.right(), row.center().y);
        theme::text(ui.painter(), at, Align2::RIGHT_CENTER, &over, theme::SMALL);
    } else {
        flow.words(ui, &over, theme::SMALL, 0.0);
    }
    let mut words = allowance::once_used(state.allowance.once_used);
    if let Some(projected) = look.projected {
        let total = format::bytes(projected);
        let verdict = if projected > state.allowance.bytes {
            "more than allowed"
        } else {
            "within the allowance"
        };
        words = format!("On course for {total} by then, {verdict}. {words}.");
    } else {
        words.push('.');
    }
    flow.words(ui, &words, theme::SMALL, 0.0);
    flow.y += 8.0;
}
