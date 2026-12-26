//! Controls and surfaces shared by all pages. Pages lay things out themselves
//! and pass each control the rectangle it should fill.

use std::hash::Hash;

use egui::{
    Align2, Color32, Context, CursorIcon, Id, LayerId, Order, Painter, Popup, Pos2, Rect, Response,
    Role, Sense, Stroke, Ui, UiBuilder, WidgetInfo, pos2, vec2,
};

use crate::gpu::{self, mix};
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};

pub const RADIUS: f32 = 20.0;

/// Whether anyone is watching. Motion is skipped in a background, minimized or
/// covered window, so it costs next to nothing there.
pub fn watched(ctx: &Context) -> bool {
    ctx.input(|i| {
        let window = i.viewport();
        i.focused && !window.minimized.unwrap_or(false) && !window.occluded.unwrap_or(false)
    })
}

/// Moves smoothly towards `target`, asking for frames only until it arrives.
/// Jumps there when nobody is watching.
pub fn spring(ctx: &Context, id: Id, target: f64) -> f64 {
    #[derive(Clone, Copy)]
    struct State {
        value: f64,
        velocity: f64,
        time: f64,
    }
    const SPEED: f64 = 17.0;
    let (now, dt) = ctx.input(|i| (i.time, f64::from(i.stable_dt.min(0.05))));
    let mut s = ctx.data(|d| d.get_temp::<State>(id)).unwrap_or(State {
        value: target,
        velocity: 0.0,
        time: now,
    });
    if s.time != now {
        let away = s.value - target;
        let pull = (s.velocity + SPEED * away) * dt;
        let decay = (-SPEED * dt).exp();
        s = State {
            value: target + (away + pull) * decay,
            velocity: (s.velocity - SPEED * pull) * decay,
            time: now,
        };
    }
    // Half a percent off is invisible, and every extra frame costs power.
    let close = target.abs().max(s.value.abs()) * 5e-3 + 1e-4;
    if !watched(ctx) || ((s.value - target).abs() < close && s.velocity.abs() < close * 10.0) {
        (s.value, s.velocity) = (target, 0.0);
    } else {
        ctx.request_repaint();
    }
    ctx.data_mut(|d| d.insert_temp(id, s));
    s.value
}

/// Starts a [`spring`] somewhere other than its first target.
pub fn spring_from(ctx: &Context, id: Id, start: f64, target: f64) -> f64 {
    let begun = id.with("begun");
    if ctx.data(|d| d.get_temp::<bool>(begun)).is_none() {
        ctx.data_mut(|d| d.insert_temp(begun, true));
        spring(ctx, id, start);
    }
    spring(ctx, id, target)
}

/// A translucent card, tinted by the backdrop where it overlaps it.
pub fn card(painter: &Painter, rect: Rect) {
    let shadow = Color32::from_rgba_unmultiplied(10, 50, 66, 16);
    gpu::shadow(painter, rect.shrink(4.0), RADIUS, 8.0, 18.0, shadow);
    let fill = [theme::white(0.60), theme::white(0.74)];
    gpu::panel(painter, rect, RADIUS, fill, theme::white(0.45));
}

/// A slightly raised row or tile on a card.
pub fn tile(painter: &Painter, rect: Rect, radius: f32, lit: f32) {
    let fill = theme::white(0.38 + 0.45 * lit);
    gpu::panel(painter, rect, radius, [fill, fill], Color32::TRANSPARENT);
}

/// A child region with its own ids, clipped to `rect`.
pub fn inside<R>(
    ui: &mut Ui,
    rect: Rect,
    salt: impl Hash + std::fmt::Debug,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let builder = UiBuilder::new().max_rect(rect).id_salt(Id::unique(salt));
    let mut child = ui.new_child(builder);
    child.shrink_clip_rect(rect);
    add(&mut child)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Look {
    /// White pill: the main action on the backdrop, or a quiet one on a card.
    White,
    /// White outline, for the backdrop.
    Outline,
    /// Navigation pill, bright when current.
    Nav(bool),
    /// Teal fill: the main action on a card.
    Teal,
    /// Red text on white, for removing things.
    Danger,
    /// No surface until hovered.
    Bare,
}

fn button_face(look: Look) -> Face {
    let color = match look {
        Look::White => theme::TEAL,
        Look::Outline | Look::Teal => Color32::WHITE,
        Look::Nav(true) => Color32::WHITE,
        Look::Nav(false) => theme::white(0.86),
        Look::Danger => theme::BAD,
        Look::Bare => theme::INK,
    };
    Face::new(13.5, Weight::Medium, color)
}

pub fn button_width(ui: &Ui, label: &str, icon: Option<Icon>) -> f32 {
    let galley = theme::line(ui.painter(), label, button_face(Look::White), f32::INFINITY);
    galley.size().x.ceil() + 34.0 + if icon.is_some() { 23.0 } else { 0.0 }
}

/// A pill with an optional icon in front of its label.
pub fn button(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    icon: Option<Icon>,
    look: Look,
    enabled: bool,
) -> Response {
    let id = ui.scope_id().with(("button", label));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(rect, id, sense);
    response.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, label));
    surface(ui, rect, &response, look, enabled);
    let mut painter = ui.painter().clone();
    if !enabled {
        painter.multiply_opacity(0.45);
    }
    let face = button_face(look);
    let icon_room = if icon.is_some() { 23.0 } else { 0.0 };
    let text = theme::line(&painter, label, face, rect.width() - 20.0 - icon_room);
    let left = rect.center().x - (text.size().x + icon_room) / 2.0;
    if let Some(icon) = icon {
        let at = Rect::from_center_size(pos2(left + 8.0, rect.center().y), vec2(16.0, 16.0));
        icons::paint(&painter, at, icon, face.color);
    }
    let at = pos2(left + icon_room, rect.center().y - text.size().y / 2.0);
    painter.galley(at, text, face.color);
    response
}

/// A round button showing only an icon. `name` is its tooltip and label.
pub fn icon_button(ui: &mut Ui, rect: Rect, icon: Icon, name: &str, look: Look) -> Response {
    let response = ui.interact(
        rect,
        ui.scope_id().with(("icon-button", name)),
        Sense::click(),
    );
    response.widget_info(|| WidgetInfo::labeled(Role::Button, true, name));
    surface(ui, rect, &response, look, true);
    let at = Rect::from_center_size(rect.center(), vec2(18.0, 18.0));
    icons::paint(ui.painter(), at, icon, button_face(look).color);
    response.on_hover_text(name)
}

fn surface(ui: &Ui, rect: Rect, response: &Response, look: Look, enabled: bool) {
    let ctx = ui.ctx();
    let lit = ctx.animate_bool(response.id.with("lit"), response.hovered() && enabled);
    let press = if response.is_pointer_button_down_on() {
        0.5
    } else {
        0.0
    };
    let mut painter = ui.painter().clone();
    if !enabled {
        painter.multiply_opacity(0.55);
    }
    let radius = rect.height() / 2.0;
    let (fill, border) = match look {
        Look::White | Look::Danger => {
            let hover = Color32::from_rgb(0xe6, 0xf0, 0xf3);
            (
                mix(Color32::WHITE, hover, lit * 0.8 + press),
                Color32::TRANSPARENT,
            )
        }
        Look::Outline => {
            // Tinted, so white text stays readable where the backdrop is pale.
            let tint = Color32::from_rgb(0x0b, 0x55, 0x6f).gamma_multiply(0.42 + 0.3 * lit + press);
            (tint, theme::white(0.85))
        }
        Look::Nav(current) => {
            let on = ctx.animate_bool(response.id.with("current"), current);
            (
                theme::white(0.045 + 0.13 * on + 0.06 * lit * (1.0 - on)),
                theme::white(0.03 + 0.05 * on),
            )
        }
        Look::Teal => (mix(theme::TEAL, theme::DOWN, lit), Color32::TRANSPARENT),
        Look::Bare => (theme::white(0.75 * lit), Color32::TRANSPARENT),
    };
    if matches!(look, Look::White | Look::Danger) {
        let shadow = Color32::from_rgba_unmultiplied(8, 48, 64, 16);
        gpu::shadow(&painter, rect.shrink(2.0), radius, 2.0, 7.0, shadow);
    }
    gpu::panel(&painter, rect, radius, [fill, fill], border);
    focus_ring(&painter, rect, radius, response);
    if response.hovered() && enabled {
        ctx.set_cursor_icon(CursorIcon::PointingHand);
    }
}

pub fn focus_ring(painter: &Painter, rect: Rect, radius: f32, response: &Response) {
    if response.has_focus() {
        let stroke = Stroke::new(2.0, theme::UP);
        let radius = (radius + 2.0).min(255.0) as u8;
        painter.rect_stroke(rect.expand(2.0), radius, stroke, egui::StrokeKind::Outside);
    }
}

/// An on/off switch with its label announced to screen readers.
pub fn switch(ui: &mut Ui, at: Pos2, label: &str, on: bool, enabled: bool) -> Response {
    switch_colored(ui, at, label, on, enabled, theme::TEAL)
}

/// A [`switch`] with its own color for "on".
pub fn switch_colored(
    ui: &mut Ui,
    at: Pos2,
    label: &str,
    on: bool,
    enabled: bool,
    color: Color32,
) -> Response {
    let rect = Rect::from_min_size(at, vec2(38.0, 22.0));
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let response = ui.interact(
        rect.expand(4.0),
        ui.scope_id().with(("switch", label)),
        sense,
    );
    response.widget_info(|| WidgetInfo::selected(Role::Switch, enabled, on, label));
    let t = ui.ctx().animate_bool(response.id, on);
    let mut painter = ui.painter().clone();
    if !enabled {
        painter.multiply_opacity(0.5);
    }
    let track = mix(Color32::from_rgb(0xa8, 0xb7, 0xbe), color, t);
    gpu::panel(&painter, rect, 11.0, [track, track], Color32::TRANSPARENT);
    let knob = pos2(rect.left() + 11.0 + 16.0 * t, rect.center().y);
    painter.circle_filled(knob, 8.0, Color32::WHITE);
    focus_ring(&painter, rect, 11.0, &response);
    if enabled {
        response.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        response
    }
}

/// A white pill that opens a list of choices. Returns true when one was picked.
pub fn dropdown<T: Copy + PartialEq>(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let label = options
        .iter()
        .find(|(v, _)| v == current)
        .map_or("", |(_, l)| l);
    let response = menu_button(ui, rect, name, label);

    let mut picked = false;
    Popup::menu(&response)
        .width(rect.width().max(150.0))
        .gap(6.0)
        .frame(popup_frame(6))
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            egui::ScrollArea::vertical()
                .max_height(300.0)
                .show(ui, |ui| {
                    for (value, label) in options {
                        if menu_item(ui, label, value == current).clicked() {
                            *current = *value;
                            picked = true;
                            ui.close();
                        }
                    }
                });
        });
    picked
}

/// A white pill that opens a list of things to do. Returns the one picked.
pub fn action_menu<T: Copy>(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    options: &[(T, &str)],
) -> Option<T> {
    let response = menu_button(ui, rect, name, name);
    let mut picked = None;
    Popup::menu(&response)
        .width(rect.width().max(190.0))
        .gap(6.0)
        .frame(popup_frame(6))
        .show(|ui| {
            ui.spacing_mut().item_spacing.y = 2.0;
            let list = egui::ScrollArea::vertical().max_height(300.0);
            list.show(ui, |ui| {
                for (value, label) in options {
                    if menu_item(ui, label, false).clicked() {
                        picked = Some(*value);
                        ui.close();
                    }
                }
            });
        });
    picked
}

/// The white pill of a [`dropdown`], for popups with other contents.
pub fn menu_button(ui: &mut Ui, rect: Rect, name: &str, label: &str) -> Response {
    let response = ui.interact(rect, ui.scope_id().with(("dropdown", name)), Sense::click());
    response.widget_info(|| {
        let mut info = WidgetInfo::labeled(Role::ComboBox, true, name);
        info.current_text_value = Some(label.to_owned());
        info
    });
    surface(ui, rect, &response, Look::White, true);
    let face = button_face(Look::White).color(theme::INK);
    let at = pos2(rect.left() + 16.0, rect.center().y);
    theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        label,
        face,
        rect.width() - 46.0,
    );
    let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response));
    let turn = ui.ctx().animate_bool(response.id.with("open"), open);
    let center = pos2(rect.right() - 19.0, rect.center().y);
    let dip = 2.4 - 4.8 * turn;
    let points = [-4.0f32, 0.0, 4.0].map(|x| center + vec2(x, if x == 0.0 { dip } else { -dip }));
    ui.painter()
        .line(points.to_vec(), Stroke::new(1.5, theme::INK));
    response
}

pub fn popup_frame(margin: i8) -> egui::Frame {
    egui::Frame::new()
        .fill(Color32::WHITE)
        .corner_radius(14)
        .inner_margin(margin)
        .stroke(Stroke::new(1.0, Color32::from_black_alpha(16)))
        .shadow(egui::Shadow {
            offset: [0, 8],
            blur: 28,
            spread: 0,
            color: Color32::from_rgba_unmultiplied(6, 36, 48, 42),
        })
}

pub fn menu_item(ui: &mut Ui, label: &str, chosen: bool) -> Response {
    let size = vec2(ui.available_width(), 32.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    response.widget_info(|| WidgetInfo::selected(Role::MenuItemRadio, true, chosen, label));
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, 9, Color32::from_rgb(0xec, 0xf3, 0xf5));
        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
    }
    let face = if chosen {
        theme::STRONG.color(theme::TEAL)
    } else {
        theme::BODY
    };
    let at = rect.left_center() + vec2(11.0, 0.0);
    theme::fit(
        ui.painter(),
        at,
        Align2::LEFT_CENTER,
        label,
        face,
        rect.width() - 40.0,
    );
    if chosen {
        let mark = Rect::from_center_size(rect.right_center() - vec2(16.0, 0.0), vec2(14.0, 14.0));
        icons::paint(ui.painter(), mark, Icon::Check, theme::TEAL);
    }
    response
}

/// A few choices side by side, the current one raised.
pub fn tabs<T: Copy + PartialEq>(
    ui: &mut Ui,
    rect: Rect,
    current: &mut T,
    options: &[(T, &str)],
) -> bool {
    let fill = theme::white(0.42);
    gpu::panel(
        ui.painter(),
        rect,
        rect.height() / 2.0,
        [fill, fill],
        theme::white(0.25),
    );
    let width = (rect.width() - 6.0) / options.len() as f32;
    let index = options.iter().position(|(v, _)| v == current).unwrap_or(0);
    let id = ui.scope_id().with(("tabs", options[0].1));
    let slide = spring(ui.ctx(), id, index as f64) as f32;
    let cell = |i: f32| {
        let min = pos2(rect.left() + 3.0 + i * width, rect.top() + 3.0);
        Rect::from_min_size(min, vec2(width, rect.height() - 6.0))
    };
    let knob = [Color32::WHITE; 2];
    gpu::panel(
        ui.painter(),
        cell(slide),
        rect.height() / 2.0 - 3.0,
        knob,
        Color32::TRANSPARENT,
    );
    let mut changed = false;
    for (i, (value, label)) in options.iter().enumerate() {
        let area = cell(i as f32);
        let response = ui.interact(area, id.with(i), Sense::click());
        let chosen = value == current;
        response.widget_info(|| WidgetInfo::selected(Role::RadioButton, true, chosen, *label));
        let face = Face::new(
            13.0,
            Weight::Medium,
            if chosen { theme::TEAL } else { theme::INK },
        );
        theme::text(
            ui.painter(),
            area.center(),
            Align2::CENTER_CENTER,
            label,
            face,
        );
        focus_ring(ui.painter(), area, area.height() / 2.0, &response);
        if response.on_hover_cursor(CursorIcon::PointingHand).clicked() && !chosen {
            *current = *value;
            changed = true;
        }
    }
    changed
}

/// A text field in a pill. `icon` sits in front, `right` is room kept free.
pub fn field(
    ui: &mut Ui,
    rect: Rect,
    name: &str,
    text: &mut String,
    icon: Option<Icon>,
    hint: &str,
) -> Response {
    let id = ui.scope_id().with(("field", name));
    let focused = ui.memory(|m| m.has_focus(id));
    let border = if focused {
        theme::DOWN
    } else {
        Color32::from_black_alpha(18)
    };
    let fill = theme::white(0.9);
    gpu::panel(
        ui.painter(),
        rect,
        rect.height() / 2.0,
        [fill, fill],
        border,
    );
    let mut inner = rect.shrink2(vec2(14.0, 0.0));
    if let Some(icon) = icon {
        let at = Rect::from_center_size(inner.left_center() + vec2(7.0, 0.0), vec2(16.0, 16.0));
        icons::paint(ui.painter(), at, icon, theme::SOFT);
        inner.min.x += 23.0;
    }
    let clearable = icon == Some(Icon::Search) && !text.is_empty();
    if clearable {
        inner.max.x -= 20.0;
        let at = Rect::from_center_size(rect.right_center() - vec2(18.0, 0.0), vec2(22.0, 22.0));
        if icon_button(ui, at, Icon::Close, "Clear search", Look::Bare).clicked() {
            text.clear();
        }
    }
    let edit = egui::TextEdit::singleline(text)
        .id(id)
        .frame(egui::Frame::NONE)
        .font(theme::BODY.font())
        .hint_text(egui::RichText::new(hint).color(theme::FAINT))
        .align(Align2::LEFT_CENTER)
        .margin(egui::Margin::ZERO)
        .desired_width(inner.width());
    let response = ui.put(inner, edit);
    // The field only knows its text; screen readers need its name too.
    let named = |node: &mut egui::accesskit::Node| node.set_label(name);
    ui.ctx().accesskit_node_builder(id, named);
    response
}

/// Short vertical bars filled up to `share`, as in the reference's meters.
pub fn meter(painter: &Painter, rect: Rect, share: f32) {
    const COUNT: usize = 14;
    let pitch = rect.width() / COUNT as f32;
    let filled = share.clamp(0.0, 1.0) * COUNT as f32;
    for i in 0..COUNT {
        let left = rect.left() + i as f32 * pitch;
        let bar = Rect::from_min_size(pos2(left, rect.top()), vec2(pitch * 0.62, rect.height()));
        let t = (filled - i as f32).clamp(0.0, 1.0);
        // Anything above zero lights the first segment.
        let t = if i == 0 && share > 0.0 { 1.0 } else { t };
        painter.rect_filled(
            bar,
            2,
            mix(Color32::from_rgb(0xdc, 0xe3, 0xe6), theme::TEAL, t),
        );
    }
}

/// A dark hover label pointing at `at` from above, or from below near the top.
pub fn tip(ui: &Ui, at: Pos2, title: &str, rows: &[(Color32, &str, String)]) {
    let ctx = ui.ctx();
    let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::unique("chart-tip")));
    let title_face = Face::new(11.5, Weight::Regular, theme::white(0.72));
    let row_face = Face::new(12.5, Weight::Figures, Color32::WHITE);
    let title = theme::line(&painter, title, title_face, 260.0);
    let rows: Vec<_> = rows
        .iter()
        .map(|(color, label, value)| {
            let label = theme::line(&painter, label, row_face, 200.0);
            (*color, label, theme::line(&painter, value, row_face, 160.0))
        })
        .collect();
    let dots = rows.iter().any(|(c, ..)| *c != Color32::TRANSPARENT);
    let indent = if dots { 12.0 } else { 0.0 };
    let width = rows
        .iter()
        .map(|(_, label, value)| indent + label.size().x + 12.0 + value.size().x)
        .fold(title.size().x, f32::max);
    let size = vec2(
        width + 22.0,
        14.0 + title.size().y + rows.len() as f32 * 17.0,
    );
    let screen = ctx.content_rect().shrink(6.0);
    let above = at.y - size.y - 10.0;
    let top = if above < screen.top() {
        at.y + 12.0
    } else {
        above
    };
    let left =
        (at.x - size.x / 2.0).clamp(screen.left(), (screen.right() - size.x).max(screen.left()));
    let rect = Rect::from_min_size(pos2(left, top), size);
    painter.rect_filled(rect, 8, theme::TIP);
    let mut y = rect.top() + 6.0;
    let height = title.size().y;
    painter.galley(pos2(rect.left() + 11.0, y), title, title_face.color);
    y += height + 1.0;
    for (color, label, value) in rows {
        if color != Color32::TRANSPARENT {
            painter.circle_filled(pos2(rect.left() + 14.0, y + 8.0), 3.0, color);
        }
        let right = rect.right() - 11.0 - value.size().x;
        painter.galley(pos2(rect.left() + 11.0 + indent, y), label, Color32::WHITE);
        painter.galley(pos2(right, y), value, Color32::WHITE);
        y += 17.0;
    }
}

/// What a list or chart shows when it has nothing to show.
pub fn nothing(painter: &Painter, rect: Rect, icon: Icon, title: &str, body: &str) {
    let width = (rect.width() - 32.0).min(420.0);
    let text = theme::centered(painter, body, theme::SMALL, width, 3);
    let roomy = rect.height() > 130.0;
    let height = text.size().y + 24.0 + if roomy { 46.0 } else { 0.0 };
    let mut y = rect.center().y - height / 2.0;
    if roomy {
        let at = Rect::from_center_size(pos2(rect.center().x, y + 14.0), vec2(26.0, 26.0));
        icons::paint(painter, at, icon, theme::FAINT);
        y += 42.0;
    }
    theme::text(
        painter,
        pos2(rect.center().x, y),
        Align2::CENTER_TOP,
        title,
        theme::STRONG,
    );
    painter.galley(pos2(rect.center().x, y + 22.0), text, theme::SOFT);
}

/// Tells screen readers what is painted at `rect` as plain text.
pub fn announce(ui: &Ui, rect: Rect, role: Role, text: &str) {
    let id = ui.scope_id().with(("said", role, text));
    let response = ui.interact(rect, id, Sense::hover());
    response.widget_info(|| WidgetInfo::labeled(role, true, text));
}

/// A small rounded label.
pub fn badge(painter: &Painter, at: Pos2, anchor: Align2, text: &str, color: Color32) -> Rect {
    let galley = theme::line(painter, text, Face::new(11.5, Weight::Medium, color), 200.0);
    let rect = anchor.anchor_size(at, galley.size() + vec2(16.0, 6.0));
    painter.rect_filled(rect, 11, mix(Color32::WHITE, color, 0.13));
    painter.galley(rect.min + vec2(8.0, 3.0), galley, color);
    rect
}
