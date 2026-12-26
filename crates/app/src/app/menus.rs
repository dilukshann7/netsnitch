//! The popups behind the bell and the gear in the title bar.

use egui::{Align2, Color32, CursorIcon, Popup, PopupCloseBehavior, Rect, Sense, Ui, pos2, vec2};
use netsnitch_protocol::LimiterState;

use super::{App, Page};
use crate::alerts::Mark;
use crate::icons::{self, Icon};
use crate::prefs::{Kind, Prefs};
use crate::theme;
use crate::widgets::{self, Look};
use crate::win::Setup;
use crate::{allowance, explain, format, time};

impl App {
    pub(super) fn bell(&mut self, ui: &mut Ui, rect: Rect) {
        let week = time::seconds(&self.clock.now()) - 7 * 86_400;
        let since = self.data.status.as_ref().map_or(0, |s| s.recording_since);
        // Everything is new on the first day, which says nothing.
        let mut fresh: Vec<_> = self
            .data
            .catalog
            .apps
            .iter()
            .filter(|a| a.first_seen > week && a.first_seen > since + 3600)
            .cloned()
            .collect();
        fresh.sort_by_key(|a| std::cmp::Reverse(a.first_seen));
        let mut low: Vec<_> = self.data.allowances().to_vec();
        low.retain(|a| Mark::reached(a).is_some());
        let mut marks = low.iter().filter_map(Mark::reached);
        let unread = fresh.first().is_some_and(|a| a.first_seen > self.seen.apps)
            || marks.any(|m| !self.seen.read.contains(&m));
        let response = self.light_icon(ui, rect, Icon::Bell, "News");
        if unread {
            let dot = rect.center() + vec2(5.5, -6.5);
            ui.painter().circle_filled(dot, 4.6, Color32::WHITE);
            ui.painter()
                .circle_filled(dot, 3.4, Color32::from_rgb(0xe0, 0x3e, 0x36));
        }
        if response.clicked() {
            self.bell_open = !self.bell_open;
            if self.bell_open {
                if let Some(newest) = fresh.first() {
                    self.seen.apps = self.seen.apps.max(newest.first_seen);
                }
                self.seen.read.extend(low.iter().filter_map(Mark::reached));
                self.seen.save();
            }
        }
        let cal = self.calendar();
        let mut wanted = None;
        let now = self.clock.now();
        let mut open = self.bell_open;
        let mut picked = None;
        Popup::from_response(&response)
            .open_bool(&mut open)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(8.0)
            .width(330.0)
            .frame(widgets::popup_frame(14))
            .show(|ui| {
                if !low.is_empty() {
                    let (head, _) = ui.allocate_exact_size(vec2(302.0, 24.0), Sense::hover());
                    let title = "Data allowances";
                    theme::text(ui.painter(), head.left_top(), Align2::LEFT_TOP, title, theme::TITLE);
                }
                for state in &low {
                    let (row, response) =
                        ui.allocate_exact_size(vec2(302.0, 46.0), Sense::click());
                    if response.hovered() {
                        let fill = Color32::from_rgb(0xec, 0xf3, 0xf5);
                        ui.painter().rect_filled(row.expand2(vec2(6.0, 0.0)), 10, fill);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let spent = state.is_used_up();
                    let holder = explain::holder(&self.data, state.network);
                    let title = if spent {
                        format!("{holder}: used up")
                    } else {
                        let share = state.used as f64 / state.allowance.bytes.max(1) as f64;
                        format!("{holder}: {:.0}% used", (share * 100.0).floor())
                    };
                    response.widget_info(|| {
                        egui::WidgetInfo::labeled(egui::Role::Button, true, &title)
                    });
                    let color = if spent { theme::BAD } else { theme::WARN };
                    let icon = Rect::from_center_size(row.left_center() + vec2(15.0, 0.0), vec2(20.0, 20.0));
                    icons::paint(ui.painter(), icon, Icon::Warning, color);
                    let x = icon.right() + 15.0;
                    let width = row.right() - x;
                    let at = pos2(x, row.top() + 5.0);
                    theme::fit(ui.painter(), at, Align2::LEFT_TOP, &title, theme::STRONG, width);
                    let detail = format!(
                        "{} of {}, starts over {}",
                        format::bytes(state.used),
                        format::bytes(state.allowance.bytes),
                        allowance::starts_over(state.period_end, &cal)
                    );
                    let at = pos2(x, row.top() + 24.0);
                    theme::fit(ui.painter(), at, Align2::LEFT_TOP, &detail, theme::SMALL, width);
                    if response.clicked() {
                        wanted = Some(Page::Rules);
                    }
                }
                if !low.is_empty() {
                    ui.add_space(8.0);
                }
                let (head, _) = ui.allocate_exact_size(vec2(302.0, 24.0), Sense::hover());
                let title = "Online for the first time";
                theme::text(ui.painter(), head.left_top(), Align2::LEFT_TOP, title, theme::TITLE);
                if fresh.is_empty() {
                    let (rect, _) = ui.allocate_exact_size(vec2(302.0, 48.0), Sense::hover());
                    let text = "No new apps in the last 7 days. They will be listed here when one connects.";
                    let text = theme::paragraph(ui.painter(), text, theme::SMALL, 302.0, 2);
                    ui.painter().galley(rect.min, text, theme::SOFT);
                }
                for app in fresh.iter().take(6) {
                    let (row, response) =
                        ui.allocate_exact_size(vec2(302.0, 46.0), Sense::click());
                    if response.hovered() {
                        let fill = Color32::from_rgb(0xec, 0xf3, 0xf5);
                        ui.painter().rect_filled(row.expand2(vec2(6.0, 0.0)), 10, fill);
                        ui.ctx().set_cursor_icon(CursorIcon::PointingHand);
                    }
                    let icon = Rect::from_center_size(row.left_center() + vec2(15.0, 0.0), vec2(28.0, 28.0));
                    self.icons.paint(ui.painter(), icon, &app.path, &app.name);
                    let x = icon.right() + 11.0;
                    let width = row.right() - x;
                    let at = pos2(x, row.top() + 5.0);
                    theme::fit(ui.painter(), at, Align2::LEFT_TOP, &app.name, theme::STRONG, width);
                    let when = time::friendly(app.first_seen, &now);
                    let at = pos2(x, row.top() + 24.0);
                    theme::fit(ui.painter(), at, Align2::LEFT_TOP, &when, theme::SMALL, width);
                    if response.clicked() {
                        picked = Some(app.id);
                    }
                }
            });
        self.bell_open = open && picked.is_none() && wanted.is_none();
        if let Some(page) = wanted {
            self.page = page;
        }
        if let Some(app) = picked {
            self.open_app(app);
        }
    }

    pub(super) fn settings(&mut self, ui: &mut Ui, rect: Rect) {
        let response = self.light_icon(ui, rect, Icon::Gear, "Settings");
        if response.clicked() {
            self.settings_open = !self.settings_open;
            self.confirm_removal = false;
        }
        let zone = self.clock.now();
        let mut open = self.settings_open;
        let mut remove = false;
        let mut prefs = self.prefs.clone();
        Popup::from_response(&response)
            .open_bool(&mut open)
            .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::BOTTOM_END)
            .gap(8.0)
            .width(320.0)
            .frame(widgets::popup_frame(16))
            .show(|ui| {
                let width = 288.0;
                notifications(ui, width, &mut prefs);
                ui.add_space(8.0);
                let (head, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
                theme::text(ui.painter(), head.left_top(), Align2::LEFT_TOP, "Recording service", theme::TITLE);
                if let Some(status) = &self.data.status {
                    let limiter = match &status.limiter {
                        LimiterState::Idle => "Off, no limits set",
                        LimiterState::Running => "Running",
                        LimiterState::Failed(_) => "Not working",
                    };
                    let since = time::local(status.recording_since, zone.time_zone());
                    let since = since.strftime("%b %-d, %Y").to_string();
                    for (label, value) in [
                        ("Recording since", since.as_str()),
                        ("Speed limiter", limiter),
                        ("Service version", &status.service_version),
                        ("App version", env!("CARGO_PKG_VERSION")),
                    ] {
                        let (row, _) = ui.allocate_exact_size(vec2(width, 22.0), Sense::hover());
                        theme::text(ui.painter(), row.left_center(), Align2::LEFT_CENTER, label, theme::SMALL);
                        theme::text(ui.painter(), row.right_center(), Align2::RIGHT_CENTER, value, theme::SMALL.color(theme::INK));
                    }
                }
                ui.add_space(6.0);
                if self.demo {
                    let text = "This window shows generated data. Start NetSnitch without --demo to see your own.";
                    let text = theme::paragraph(ui.painter(), text, theme::SMALL, width, 3);
                    let (row, _) = ui.allocate_exact_size(text.size(), Sense::hover());
                    ui.painter().galley(row.min, text, theme::SOFT);
                    return;
                }
                let busy = self.setup_running.is_some();
                if self.confirm_removal || busy {
                    let text = if busy {
                        "Removing the service. Windows may ask for permission."
                    } else {
                        "Recording, limits and blocks stop until you set NetSnitch up again. Windows will ask for permission."
                    };
                    let text = theme::paragraph(ui.painter(), text, theme::SMALL, width, 4);
                    let (row, _) = ui.allocate_exact_size(text.size(), Sense::hover());
                    ui.painter().galley(row.min, text, theme::SOFT);
                    ui.add_space(4.0);
                    let (row, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
                    let half = (width - 8.0) / 2.0;
                    let keep = Rect::from_min_size(row.min, vec2(half, 34.0));
                    let go = keep.translate(vec2(half + 8.0, 0.0));
                    if widgets::button(ui, keep, "Keep it", None, Look::Teal, !busy).clicked() {
                        self.confirm_removal = false;
                    }
                    remove = widgets::button(ui, go, "Remove", None, Look::Danger, !busy).clicked();
                } else {
                    let (row, _) = ui.allocate_exact_size(vec2(width, 36.0), Sense::hover());
                    let row = Rect::from_min_size(row.min, vec2(width, 34.0));
                    let label = "Remove the service…";
                    if widgets::button(ui, row, label, None, Look::Danger, true).clicked() {
                        self.confirm_removal = true;
                    }
                }
            });
        self.settings_open = open;
        if prefs.tray != self.prefs.tray {
            self.set_tray(prefs.tray);
        } else if prefs != self.prefs {
            self.prefs = prefs;
            self.save_prefs();
        }
        if remove {
            self.start_setup(ui.ctx(), Setup::Uninstall);
        }
    }
}

/// The tray icon and what it tells about.
fn notifications(ui: &mut Ui, width: f32, prefs: &mut Prefs) {
    let row = |ui: &mut Ui, label: &str, on: bool, enabled: bool| {
        let (row, _) = ui.allocate_exact_size(vec2(width, 28.0), Sense::hover());
        let at = pos2(row.left(), row.center().y - 11.0);
        let switch = widgets::switch(ui, at, label, on, enabled);
        let color = if enabled { theme::INK } else { theme::SOFT };
        let at = pos2(row.left() + 50.0, row.center().y);
        let face = theme::BODY.color(color);
        theme::text(ui.painter(), at, Align2::LEFT_CENTER, label, face);
        switch.clicked()
    };
    let title = |ui: &mut Ui, text: &str| {
        let (head, _) = ui.allocate_exact_size(vec2(width, 26.0), Sense::hover());
        theme::text(
            ui.painter(),
            head.left_top(),
            Align2::LEFT_TOP,
            text,
            theme::TITLE,
        );
    };
    title(ui, "Next to the clock");
    if row(ui, "Show the NetSnitch icon", prefs.tray, true) {
        prefs.tray = !prefs.tray;
    }
    let text = "It starts when you sign in, and is what sends the notifications below.";
    let text = theme::paragraph(ui.painter(), text, theme::SMALL, width - 50.0, 3);
    let (place, _) = ui.allocate_exact_size(vec2(width, text.size().y), Sense::hover());
    ui.painter()
        .galley(place.min + vec2(50.0, 0.0), text, theme::SOFT);
    ui.add_space(8.0);
    title(ui, "Notifications");
    for kind in Kind::ALL {
        let on = prefs.wants(kind);
        if row(ui, kind.label(), on && prefs.tray, prefs.tray) {
            prefs.set(kind, !on);
        }
    }
}
