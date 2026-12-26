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
mod icons;
mod logo;
mod notices;
mod pages;
mod policy;
mod ports;
mod schedule;
mod shot;
#[cfg(test)]
mod tests;
mod theme;
mod time;
mod timeframe;
mod toasts;
mod widgets;
mod win;

use std::path::PathBuf;
use std::sync::Arc;

use raw_window_handle::{HasWindowHandle, RawWindowHandle};

use crate::data::{Backend, Data};
use crate::time::Clock;

fn main() {
    let mut arguments = std::env::args_os().skip(1);
    let mut demo = false;
    let mut page = app::Page::Overview;
    while let Some(argument) = arguments.next() {
        match argument.to_str() {
            Some("--demo") => demo = true,
            Some("--page") => {
                let name = arguments.next().unwrap_or_default();
                page = name.to_str().and_then(app::Page::named).unwrap_or(page);
            }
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
    if let Err(error) = window(demo, page) {
        rfd::MessageDialog::new()
            .set_level(rfd::MessageLevel::Error)
            .set_title("NetSnitch")
            .set_description(format!("NetSnitch could not open its window.\n\n{error}"))
            .show();
        std::process::exit(1);
    }
}

fn window(demo: bool, page: app::Page) -> eframe::Result {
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
            if let Ok(handle) = cc.window_handle()
                && let RawWindowHandle::Win32(handle) = handle.as_raw()
            {
                win::dress_window(handle.hwnd.get());
            }
            if let Some(state) = &cc.wgpu_render_state {
                gpu::install(state);
            }
            let connect: data::Connect = if demo {
                let demo = demo::Demo::new(Clock::System);
                Arc::new(move || Ok(Box::new(demo.clone()) as Box<dyn Backend>))
            } else {
                Arc::new(|| {
                    netsnitch_protocol::Client::connect().map(|c| Box::new(c) as Box<dyn Backend>)
                })
            };
            let wake = cc.egui_ctx.clone();
            let data = Data::spawn(connect, move || wake.request_repaint());
            let mut app = app::App::new(&cc.egui_ctx, data, Clock::System, demo);
            app.page = page;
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
