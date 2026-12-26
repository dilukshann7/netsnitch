//! NetSnitch's window. All recording happens in the collector service; this
//! program only shows what the service knows and passes rules on to it.

// Without this, starting the app would also open a console window.
#![windows_subsystem = "windows"]

mod alerts;
mod allowance;
mod app;
mod changes;
mod charts;
mod data;
mod demo;
mod destinations;
mod explain;
mod format;
mod gpu;
mod hidden;
mod icons;
mod logo;
mod notices;
mod pages;
mod policy;
mod ports;
mod prefs;
mod schedule;
mod shot;
#[cfg(test)]
mod tests;
mod theme;
mod time;
mod timeframe;
mod toasts;
mod tray;
mod watch;
mod widgets;
mod win;

use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::data::Data;
use crate::hidden::{Only, Opens};
use crate::time::Clock;

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let mut demo = false;
    let mut tray = false;
    let mut opens = Opens::default();
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--demo") => demo = true,
            Some("--page") => {
                let name = arguments.next().unwrap_or_default();
                opens.page = name.to_str().and_then(app::Page::named).or(opens.page);
            }
            Some("--app") => {
                let id = arguments.next().unwrap_or_default();
                opens.app = id.to_str().and_then(|id| id.parse().ok());
            }
            Some("--tray") => tray = true,
            Some("--shot") => {
                let dir = arguments
                    .next()
                    .map_or_else(|| PathBuf::from("shots"), PathBuf::from);
                let only = arguments.next().unwrap_or_default();
                if let Err(error) = shot::run(&dir, &only.to_string_lossy()) {
                    eprintln!("{error}");
                    std::process::exit(1);
                }
                return;
            }
            _ => {}
        }
    }
    if tray {
        if let Err(error) = tray::run(demo) {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }
    // The demo stands for itself. Otherwise one window is enough.
    let only = (!demo).then(|| Only::new("Window"));
    if let Some(None) = only {
        // The other one may only just have been started.
        for _ in 0..30 {
            if hidden::hand_over(opens) {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    if let Err(error) = window(demo, opens) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("NetSnitch")
            .set_description(format!("NetSnitch could not open its window.\n\n{error}"))
            .show();
        std::process::exit(1);
    }
}

fn window(demo: bool, opens: Opens) -> eframe::Result {
    let mut setup = egui_wgpu::WgpuSetupCreateNew::without_display_handle();
    setup.instance_descriptor.backends = wgpu::Backends::DX12;
    // The integrated GPU is plenty and keeps a laptop's big one asleep.
    setup.power_preference = wgpu::PowerPreference::LowPower;
    // By default wgpu reserves hundreds of megabytes up front, for games.
    let describe = setup.device_descriptor.clone();
    setup.device_descriptor = Arc::new(move |adapter| wgpu::DeviceDescriptor {
        memory_hints: wgpu::MemoryHints::MemoryUsage,
        ..describe(adapter)
    });
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("NetSnitch")
            .with_app_id("NetSnitch")
            .with_decorations(false)
            .with_inner_size([1280.0, 800.0])
            .with_min_inner_size(app::MIN_SIZE)
            .with_icon(Arc::new(window_icon())),
        renderer: eframe::Renderer::Wgpu,
        centered: true,
        wgpu_options: egui_wgpu::WgpuConfiguration {
            wgpu_setup: setup.into(),
            ..Default::default()
        },
        ..Default::default()
    };
    eframe::run_native(
        "NetSnitch",
        options,
        Box::new(move |cc| {
            let mut opened = None;
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
            {
                win::dress_window(handle.hwnd.get());
                if !demo {
                    let (sender, receiver) = mpsc::channel();
                    let wake = cc.egui_ctx.clone();
                    hidden::listen(handle.hwnd.get(), move |opens| {
                        let _ = sender.send(opens);
                        wake.request_repaint();
                    });
                    opened = Some(receiver);
                }
            }
            if let Some(state) = &cc.wgpu_render_state {
                gpu::install(state);
            }
            let wake = cc.egui_ctx.clone();
            let data = Data::spawn(data::source(demo), move || wake.request_repaint());
            let mut app = app::App::new(&cc.egui_ctx, data, Clock::System, demo);
            app.opened = opened;
            app.open(opens);
            Ok(Box::new(app))
        }),
    )
}

fn window_icon() -> egui::IconData {
    const SIZE: u32 = 64;
    egui::IconData {
        rgba: logo::rgba(SIZE),
        width: SIZE,
        height: SIZE,
    }
}
