//! What the window shows while there is no recording service to talk to.

use egui::{Align2, Color32, Rect, Ui, pos2, vec2};

use crate::data::Link;
use crate::gpu;
use crate::icons::{self, Icon};
use crate::theme::{self, Face, Weight};
use crate::widgets::{self, Look};
use crate::win::{Setup, SetupError};

pub enum Action {
    Install,
    Retry,
}

pub fn explain(setup: Setup, error: &SetupError) -> String {
    let what = match setup {
        Setup::Install => "Setup",
        Setup::Uninstall => "Removal",
    };
    match error {
        SetupError::Declined => {
            format!("{what} needs your permission. Choose Yes when Windows asks.")
        }
        SetupError::Missing(path) => format!(
            "{} is missing. Keep it in the same folder as NetSnitch.",
            path.file_name()
                .map_or_else(String::new, |n| n.to_string_lossy().into_owned())
        ),
        SetupError::Unfinished => format!("{what} did not finish."),
        SetupError::Other(error) => format!("{what} could not start: {error}"),
    }
}

pub fn show(
    ui: &mut Ui,
    window: Rect,
    link: &Link,
    running: Option<Setup>,
    error: Option<&(Setup, SetupError)>,
) -> Option<Action> {
    let (title, body, button) = match link {
        Link::Connecting => ("Connecting…", "", None),
        Link::Online | Link::NotRunning => (
            "See what uses your internet.",
            "NetSnitch records how much data each app uses, where it goes and over which network. A small service does this in the background, starting today, even when this window is closed.",
            Some(("Start recording", Action::Install)),
        ),
        Link::Denied => (
            "Set up by another account.",
            "The recording service on this PC only answers to the Windows account that set it up. Setting it up again gives this account access instead.",
            Some(("Set up for me", Action::Install)),
        ),
        Link::WrongVersion => (
            "The service needs an update.",
            "The recording service is from a different version of NetSnitch. Updating it keeps your history.",
            Some(("Update the service", Action::Install)),
        ),
        Link::Lost(_) => (
            "Lost the recording service.",
            "NetSnitch is trying to reach it again. If this does not go away, restart your PC.",
            Some(("Try now", Action::Retry)),
        ),
    };
    let painter = ui.painter().clone();
    let center = window.center();
    if *link == Link::Connecting {
        let face = Face::new(18.0, Weight::Medium, theme::white(0.9));
        theme::text(&painter, center, Align2::CENTER_CENTER, title, face);
        return None;
    }

    let width = 560.0f32.min(window.width() - 80.0);
    let heading = Face::new(38.0, Weight::Medium, Color32::WHITE);
    let text = Face::new(15.5, Weight::Regular, theme::white(0.86));
    let body = theme::centered(&painter, body, text, width - 30.0, 5);
    let mut y = center.y - 150.0;
    theme::fit(
        &painter,
        pos2(center.x, y),
        Align2::CENTER_TOP,
        title,
        heading,
        width + 60.0,
    );
    y += 62.0;
    let height = body.size().y;
    painter.galley(pos2(center.x, y), body, text.color);
    y += height + 26.0;

    let mut clicked = None;
    if let Some((label, action)) = button {
        let busy = running.is_some();
        let label = if busy {
            "Waiting for Windows…"
        } else {
            label
        };
        let size = vec2(widgets::button_width(ui, label, None) + 28.0, 44.0);
        let rect = Align2::CENTER_TOP.anchor_size(pos2(center.x, y), size);
        let needs_admin = matches!(action, Action::Install);
        if widgets::button(ui, rect, label, None, Look::White, !busy).clicked() {
            clicked = Some(action);
        }
        y += 60.0;
        if needs_admin {
            let note = "Windows asks for administrator permission once.";
            let face = Face::new(13.0, Weight::Regular, theme::white(0.84));
            theme::text(&painter, pos2(center.x, y), Align2::CENTER_TOP, note, face);
            y += 32.0;
        }
    }
    if let Some((setup, error)) = error {
        let face = Face::new(13.5, Weight::Medium, theme::WARN);
        let text = theme::paragraph(&painter, &explain(*setup, error), face, width - 60.0, 3);
        let size = text.size() + vec2(58.0, 20.0);
        let rect = Align2::CENTER_TOP.anchor_size(pos2(center.x, y), size);
        let fill = Color32::from_rgb(0xff, 0xf3, 0xe2);
        gpu::panel(
            &painter,
            rect,
            14.0,
            [fill; 2],
            Color32::from_rgb(0xf0, 0xcf, 0x9c),
        );
        let icon = pos2(rect.left() + 22.0, rect.center().y);
        icons::paint(
            &painter,
            Rect::from_center_size(icon, vec2(17.0, 17.0)),
            Icon::Warning,
            theme::WARN,
        );
        painter.galley(rect.min + vec2(40.0, 10.0), text, theme::WARN);
    } else if *link == Link::NotRunning {
        let y = window.bottom() - 74.0;
        let face = Face::new(13.5, Weight::Medium, Color32::WHITE);
        let points = [
            (Icon::Apps, "Usage per app"),
            (Icon::Networks, "Every address contacted"),
            (Icon::Gauge, "Speed limits and blocking"),
        ];
        let step = 210.0;
        for (i, (icon, label)) in points.into_iter().enumerate() {
            let x = center.x + (i as f32 - 1.0) * step;
            let label = theme::line(&painter, label, face, step);
            let start = x - (label.size().x + 24.0) / 2.0;
            let at = Rect::from_center_size(pos2(start + 8.0, y), vec2(17.0, 17.0));
            icons::paint(&painter, at, icon, Color32::WHITE);
            painter.galley(
                pos2(start + 24.0, y - label.size().y / 2.0),
                label,
                face.color,
            );
        }
    }
    clicked
}
