//! `--shot <dir>`: renders every page without a window and saves PNG files.
//! This is how the UI is checked, so it runs the same code the window does.

use std::io;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use egui::{Pos2, Rect, Vec2, pos2, vec2};
use egui_wgpu::{Renderer, RendererOptions, ScreenDescriptor};
use netsnitch_protocol::{
    Access, Allowance, Counted, Dimension, Filter, OnceUsed, Period, Reach, Request, Response,
    Rule, RuleKey, Schedule, Subject, Target,
};

use crate::app::{App, MIN_SIZE, Page};
use crate::data::{Backend, Connect, Data};
use crate::demo::{Demo, Empty};
use crate::pages::Span;
use crate::pages::dialogs::Dialog;
use crate::pages::networks::Pick;
use crate::time::Clock;
use crate::timeframe::{Calendar, Timeframe};
use crate::win::{Setup, SetupError};
use crate::{gpu, theme};

const FORMAT: wgpu::TextureFormat = wgpu::TextureFormat::Rgba8Unorm;

#[derive(Clone, Copy)]
enum Source {
    Demo,
    Problems,
    /// Demo data on the day ports began to be recorded.
    JustUpdated,
    /// Demo data with rules, blocks or allowances set by a function.
    Tuned(fn(&mut Demo)),
    /// Demo data whose analyses are refused.
    Refusing,
    Empty,
    Fails(io::ErrorKind),
}

struct Scene {
    name: &'static str,
    source: Source,
    size: Vec2,
    scale: f32,
    pointer: Option<Pos2>,
    setup: fn(&mut App),
}

/// Renders the scenes whose name contains `only`.
pub fn run(dir: &Path, only: &str) -> Result<(), String> {
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::DX12,
        ..wgpu::InstanceDescriptor::new_without_display_handle()
    });
    let adapter = pollster::block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        ..Default::default()
    }))
    .map_err(|e| e.to_string())?;
    let (device, queue) = pollster::block_on(adapter.request_device(&Default::default()))
        .map_err(|e| e.to_string())?;
    for scene in scenes().iter().filter(|s| s.name.contains(only)) {
        let image = render(&device, &queue, scene)?;
        let path = dir.join(format!("{}.png", scene.name));
        write_png(&path, &image).map_err(|e| format!("{}: {e}", path.display()))?;
        println!("{}", path.display());
    }
    Ok(())
}

fn scenes() -> Vec<Scene> {
    let normal = vec2(1280.0, 800.0);
    let demo = |name, setup| Scene {
        name,
        source: Source::Demo,
        size: normal,
        scale: 1.0,
        pointer: None,
        setup,
    };
    let fails = |name, kind, setup| Scene {
        source: Source::Fails(kind),
        ..demo(name, setup)
    };
    let overview: fn(&mut App) = |_| {};
    let apps: fn(&mut App) = |a| a.page = Page::Apps;
    let detail: fn(&mut App) = |a| {
        a.page = Page::Apps;
        a.apps.open(5);
    };
    let carrier: fn(&mut App) = |a| {
        a.page = Page::Apps;
        a.apps.open(1);
    };
    let service: fn(&mut App) = |a| {
        a.page = Page::Apps;
        a.apps.open(9);
    };
    let connections: fn(&mut App) = |a| a.page = Page::Connections;
    let networks: fn(&mut App) = |a| a.page = Page::Networks;
    let analytics: fn(&mut App) = |a| a.page = Page::Analytics;
    let mut all = vec![
        demo("overview", overview),
        Scene {
            pointer: Some(pos2(1090.0, 700.0)),
            ..demo("overview-hover-week", overview)
        },
        Scene {
            pointer: Some(pos2(590.0, 380.0)),
            ..demo("overview-hover-hours", overview)
        },
        Scene {
            pointer: Some(pos2(330.0, 270.0)),
            ..demo("overview-hover-live", overview)
        },
        demo("overview-bell", |a| a.bell_open = true),
        demo("overview-settings", |a| a.settings_open = true),
        demo("apps", apps),
        demo("apps-detail", detail),
        demo("apps-carrier", carrier),
        Scene {
            size: vec2(1280.0, 1500.0),
            ..demo("apps-detail-all", detail)
        },
        demo("apps-service", service),
        demo("apps-search-none", |a| {
            a.page = Page::Apps;
            a.apps.search = "zzz".into();
        }),
        demo("connections", connections),
        demo("networks", networks),
        demo("analytics", analytics),
        Scene {
            source: Source::Problems,
            ..demo("overview-problems", overview)
        },
        fails("onboarding", io::ErrorKind::NotFound, overview),
        fails("onboarding-declined", io::ErrorKind::NotFound, |a| {
            a.setup_error = Some((Setup::Install, SetupError::Declined));
        }),
        fails("denied", io::ErrorKind::PermissionDenied, overview),
        fails("wrong-version", io::ErrorKind::Unsupported, overview),
        fails("lost", io::ErrorKind::BrokenPipe, overview),
    ];
    for (name, setup) in [
        ("empty-overview", overview),
        ("empty-apps", apps),
        ("empty-connections", connections),
        ("empty-networks", networks),
        ("empty-analytics", analytics),
    ] {
        all.push(Scene {
            source: Source::Empty,
            ..demo(name, setup)
        });
    }
    for (name, setup) in [
        ("min-overview", overview),
        ("min-apps-detail", detail),
        ("min-connections", connections),
        ("min-networks", networks),
        ("min-analytics", analytics),
    ] {
        all.push(Scene {
            size: MIN_SIZE,
            ..demo(name, setup)
        });
    }
    let problems = Scene {
        source: Source::Problems,
        ..demo("min-problems", overview)
    };
    all.push(Scene {
        size: MIN_SIZE,
        ..problems
    });
    all.extend(analytics_scenes(normal));
    all.extend(rule_scenes(normal));
    all.push(Scene {
        size: vec2(1920.0, 1032.0),
        ..demo("large-overview", overview)
    });
    all.push(Scene {
        scale: 1.5,
        ..demo("scaled-overview", overview)
    });
    all
}

/// Rules, networks, dialogs and notices.
fn rule_scenes(size: Vec2) -> Vec<Scene> {
    let scene = |name, tune: fn(&mut Demo), setup| Scene {
        name,
        source: Source::Tuned(tune),
        size,
        scale: 1.0,
        pointer: None,
        setup,
    };
    fn same(_: &mut Demo) {}
    fn always(target: Target) -> RuleKey {
        RuleKey {
            target,
            schedule: None,
        }
    }
    fn at_times(target: Target, days: u8, from: u16, to: u16) -> RuleKey {
        RuleKey {
            target,
            schedule: Some(Schedule {
                days,
                from: from * 60,
                to: to * 60,
            }),
        }
    }
    fn group(id: u32) -> Target {
        Target {
            subject: Subject::Group(id),
            network: None,
        }
    }
    fn access(access: Access) -> Rule {
        Rule {
            access,
            ..Rule::default()
        }
    }
    fn down(kilobytes: u64) -> Rule {
        Rule {
            down_limit: Some(kilobytes * 1024),
            ..Rule::default()
        }
    }
    const WEEKEND: u8 = 0b110_0000;
    fn block_all(demo: &mut Demo) {
        let everything = always(Target::EVERYTHING);
        demo.rules.push((everything, access(Access::Blocked)));
        let spotify = always(Target::app(4));
        demo.rules.push((spotify, access(Access::Allowed)));
    }
    /// Scheduled rules in all their states on a Saturday afternoon.
    fn schedules(demo: &mut Demo) {
        let steam = Target::app(5);
        demo.rules
            .push((at_times(steam, WEEKEND, 10, 20), down(5120)));
        demo.rules
            .push((at_times(steam, 0b1_0101, 22, 6), down(8192)));
        let home = Target {
            network: Some(1),
            ..Target::EVERYTHING
        };
        demo.rules.push((at_times(home, 127, 12, 16), down(4096)));
        demo.rules.push((always(group(2)), down(256)));
        let night = at_times(Target::EVERYTHING, 0b1_1111, 23, 6);
        demo.rules.push((night, access(Access::Blocked)));
    }
    fn blocked_by_schedule(demo: &mut Demo) {
        let weekend = at_times(Target::EVERYTHING, WEEKEND, 9, 17);
        demo.rules.push((weekend, access(Access::Blocked)));
    }
    /// Blocked, with some hours off that begin in a while.
    fn hours_off(demo: &mut Demo) {
        block_all(demo);
        let evening = at_times(Target::EVERYTHING, 127, 17, 21);
        demo.rules.push((evening, access(Access::Allowed)));
    }
    fn games_blocked(demo: &mut Demo) {
        demo.rules
            .push((at_times(group(1), WEEKEND, 9, 17), access(Access::Blocked)));
        demo.rules.push((always(group(2)), down(256)));
        demo.add_group("Work", &[3, 6, 7, 11, 12, 16]);
    }
    fn alone(demo: &mut Demo) {
        (demo.vpn_up, demo.proxy_up) = (false, false);
    }
    fn stranded(demo: &mut Demo) {
        alone(demo);
        demo.vpn_only = true;
    }
    fn allowances(demo: &mut Demo, once_used: OnceUsed, home: u64) {
        let allowance = |gigabytes: u64, period, once_used| Allowance {
            bytes: gigabytes << 30,
            counted: Counted::Total,
            period,
            once_used,
            already_used: 0,
        };
        demo.allowances = vec![
            (None, allowance(10, Period::Day, OnceUsed::Warn)),
            (
                Some(1),
                allowance(home, Period::Month { day: 1 }, once_used),
            ),
            (
                Some(3),
                allowance(60, Period::Week { starts: 0 }, OnceUsed::Warn),
            ),
        ];
    }
    fn spent(demo: &mut Demo) {
        allowances(demo, OnceUsed::Block, 300);
    }
    fn slowed(demo: &mut Demo) {
        let slow = OnceUsed::Slow {
            down_limit: Some(256 * 1024),
            up_limit: Some(64 * 1024),
        };
        allowances(demo, slow, 300);
    }
    fn low(demo: &mut Demo) {
        allowances(demo, OnceUsed::Block, 400);
    }
    fn everything_wrong(demo: &mut Demo) {
        spent(demo);
        block_all(demo);
        stranded(demo);
    }
    fn nothing(demo: &mut Demo) {
        demo.rules.clear();
        demo.clear_groups();
        demo.blocks.clear();
        demo.allowances.clear();
    }
    let overview: fn(&mut App) = |_| {};
    let rules: fn(&mut App) = |a| a.page = Page::Rules;
    let networks: fn(&mut App) = |a| a.page = Page::Networks;
    let steam: fn(&mut App) = |a| {
        a.page = Page::Apps;
        a.apps.open(5);
    };
    let tall = vec2(1280.0, 1560.0);
    let small = |scene: Scene| Scene {
        size: MIN_SIZE,
        ..scene
    };
    vec![
        scene("rules", same, rules),
        scene("rules-none", nothing, rules),
        scene("rules-blocked", block_all, rules),
        scene("rules-allowances", low, rules),
        scene("rules-vpn-warning", alone, |a| {
            a.page = Page::Rules;
            a.rules.vpn_warning = true;
        }),
        scene("dialog-rule", same, |a| {
            a.page = Page::Rules;
            let teams = Target {
                network: Some(3),
                ..Target::app(7)
            };
            a.dialog = Some(Dialog::add_rule(teams));
        }),
        Scene {
            size: tall,
            ..scene("rules-tall-schedules", schedules, rules)
        },
        Scene {
            size: tall,
            ..scene("rules-tall-groups", games_blocked, rules)
        },
        Scene {
            size: tall,
            ..scene("rules-tall-none", nothing, rules)
        },
        Scene {
            size: vec2(MIN_SIZE.x, tall.y),
            ..scene("rules-tall-narrow", schedules, rules)
        },
        scene("rules-blocked-by-schedule", blocked_by_schedule, rules),
        scene("rules-hours-off", hours_off, rules),
        small(scene("min-blocked-by-schedule", blocked_by_schedule, rules)),
        scene("dialog-rule-times", same, |a| {
            a.page = Page::Rules;
            let key = at_times(group(1), 0b001_1111, 9, 17);
            a.dialog = Some(Dialog::edit_rule(key, access(Access::Blocked)));
        }),
        scene("dialog-rule-choosing", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::add_rule(Target::EVERYTHING).choosing());
        }),
        scene("dialog-rule-whole-pc", same, |a| {
            a.page = Page::Rules;
            let key = at_times(Target::EVERYTHING, 127, 17, 21);
            a.dialog = Some(Dialog::edit_rule(key, access(Access::Allowed)));
        }),
        small(scene("min-dialog-rule-times", same, |a| {
            a.page = Page::Rules;
            let updates = Target {
                network: Some(3),
                ..group(2)
            };
            let rule = Rule {
                down_limit: Some(1 << 20),
                up_limit: Some(1 << 20),
                access: Access::Blocked,
            };
            let key = at_times(updates, 0b101_0101, 22, 6);
            a.dialog = Some(Dialog::edit_rule(key, rule));
        })),
        scene("dialog-group", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::group(Some(2), "Updates", &[9, 10, 13]));
        }),
        small(scene("min-dialog-group-new", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::group(None, "games", &[5]));
        })),
        scene("dialog-group-delete", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::remove_group(1));
        }),
        scene("apps-grouped", games_blocked, steam),
        scene("apps-scheduled", schedules, steam),
        small(scene("min-apps-grouped", games_blocked, steam)),
        Scene {
            size: tall,
            ..scene("networks-tall-schedules", schedules, networks)
        },
        scene("analytics-group", same, |a| {
            let filter = Filter {
                group: Some(2),
                ..Filter::default()
            };
            a.page = Page::Analytics;
            a.analytics.open(Timeframe::Week, filter);
        }),
        scene("dialog-allowance", same, |a| {
            a.page = Page::Rules;
            let known = Allowance {
                bytes: 100 << 30,
                counted: Counted::Total,
                period: Period::Month { day: 31 },
                once_used: OnceUsed::Slow {
                    down_limit: Some(1 << 20),
                    up_limit: None,
                },
                already_used: 0,
            };
            a.dialog = Some(Dialog::allowance(Some(1), Some(known), 0));
        }),
        scene("dialog-block", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::block());
        }),
        scene("networks-vpn", same, |a| {
            a.page = Page::Networks;
            a.networks.picked = Some(Pick::Network(2));
        }),
        scene("networks-proxy", same, |a| {
            a.page = Page::Networks;
            a.networks.picked = Some(Pick::Proxy(1));
        }),
        scene("networks-away", same, |a| {
            a.page = Page::Networks;
            a.networks.span = Span::Month;
            a.networks.picked = Some(Pick::Network(3));
        }),
        scene("networks-spent", spent, networks),
        scene("overview-blocked", block_all, overview),
        scene("overview-spent", spent, overview),
        scene("overview-stranded", stranded, overview),
        scene("overview-bell-allowances", slowed, |a| a.bell_open = true),
        scene("apps-blocked", block_all, steam),
        scene("apps-slowed", slowed, steam),
        small(scene("min-rules", low, rules)),
        small(scene("min-networks-detail", spent, networks)),
        small(scene("min-everything-wrong", everything_wrong, overview)),
        small(scene("min-dialog-allowance", same, |a| {
            a.page = Page::Rules;
            a.dialog = Some(Dialog::allowance(None, None, 0));
        })),
        Scene {
            size: vec2(1920.0, 1032.0),
            ..scene("large-rules", low, rules)
        },
        Scene {
            size: vec2(1920.0, 1032.0),
            ..scene("large-networks", same, networks)
        },
    ]
}

/// The Analytics page in all its states.
fn analytics_scenes(size: Vec2) -> Vec<Scene> {
    let scene = |name, setup| Scene {
        name,
        source: Source::Demo,
        size,
        scale: 1.0,
        pointer: None,
        setup,
    };
    fn open(app: &mut App, timeframe: Timeframe, tab: Dimension) {
        app.page = Page::Analytics;
        app.analytics.open(timeframe, Filter::default());
        app.analytics.tab = tab;
    }
    fn at(text: &str) -> i64 {
        let time = format!("{text}[Asia/Colombo]").parse();
        time.map_or(0, |z| crate::time::seconds(&z))
    }
    let filtered: fn(&mut App) = |a| {
        open(a, Timeframe::Week, Dimension::Address);
        a.analytics.filter.app = Some(5);
        a.analytics.filter.site = Some("steamcontent.com".into());
        a.analytics.filter.network = Some(1);
    };
    let zoomed: fn(&mut App) = |a| {
        open(a, Timeframe::Today, Dimension::App);
        let cal = Calendar {
            now: a.now(),
            first_weekday: jiff::civil::Weekday::Monday,
            since: 0,
        };
        let (from, to) = (at("2026-12-26T09:00"), at("2026-12-26T12:00"));
        a.analytics.zoom(from, to, &cal);
    };
    vec![
        scene("analytics-sites", |a| {
            open(a, Timeframe::Week, Dimension::Site)
        }),
        scene("analytics-addresses", |a| {
            open(a, Timeframe::Today, Dimension::Address)
        }),
        scene("analytics-networks", |a| {
            open(a, Timeframe::Month, Dimension::Network)
        }),
        scene("analytics-ports", |a| {
            open(a, Timeframe::Yesterday, Dimension::Service)
        }),
        scene("analytics-connections", |a| {
            open(a, Timeframe::Today, Dimension::Connection)
        }),
        scene("analytics-connections-week", |a| {
            open(a, Timeframe::Week, Dimension::Connection)
        }),
        scene("analytics-hour", |a| {
            open(a, Timeframe::LastHour, Dimension::App)
        }),
        scene("analytics-weeks", |a| {
            open(a, Timeframe::Weeks, Dimension::App)
        }),
        scene("analytics-year", |a| {
            open(a, Timeframe::Year, Dimension::App)
        }),
        scene("analytics-ever", |a| {
            open(a, Timeframe::Ever, Dimension::Site)
        }),
        scene("analytics-custom", |a| {
            let (from, to) = (at("2026-12-17T08:30"), at("2026-12-18T20:00"));
            open(a, Timeframe::Fixed { from, to }, Dimension::App);
        }),
        scene("analytics-zoomed", zoomed),
        scene("analytics-filtered", filtered),
        scene("analytics-chosen", |a| {
            open(a, Timeframe::Month, Dimension::App);
            a.analytics.chosen = Some((at("2026-12-20T00:00"), at("2026-12-21T00:00")));
        }),
        scene("analytics-nothing", |a| {
            open(a, Timeframe::Today, Dimension::Site);
            a.analytics.filter.app = Some(16);
            a.analytics.filter.reach = Reach::Vpn;
        }),
        scene("analytics-picker", |a| {
            open(a, Timeframe::Week, Dimension::App);
            a.analytics.picker.open = true;
        }),
        Scene {
            pointer: Some(pos2(520.0, 420.0)),
            ..scene("analytics-hover", |a| {
                open(a, Timeframe::Week, Dimension::App)
            })
        },
        Scene {
            pointer: Some(pos2(1150.0, 380.0)),
            ..scene("analytics-hover-week-map", |a| {
                open(a, Timeframe::Month, Dimension::App)
            })
        },
        Scene {
            source: Source::Refusing,
            ..scene("analytics-refused", |a| {
                open(a, Timeframe::Today, Dimension::App)
            })
        },
        Scene {
            source: Source::JustUpdated,
            ..scene("analytics-first-day", |a| {
                open(a, Timeframe::Today, Dimension::Service)
            })
        },
        Scene {
            source: Source::JustUpdated,
            ..scene("analytics-first-day-log", |a| {
                open(a, Timeframe::Today, Dimension::Connection)
            })
        },
        Scene {
            size: MIN_SIZE,
            ..scene("min-analytics-week", |a| {
                open(a, Timeframe::Week, Dimension::App)
            })
        },
        Scene {
            size: MIN_SIZE,
            ..scene("min-analytics-connections", |a| {
                open(a, Timeframe::Week, Dimension::Connection)
            })
        },
        Scene {
            size: MIN_SIZE,
            ..scene("min-analytics-filtered", filtered)
        },
        Scene {
            size: vec2(1920.0, 1032.0),
            ..scene("large-analytics", |a| {
                open(a, Timeframe::Month, Dimension::App)
            })
        },
    ]
}

struct Refusing(Demo);

impl Backend for Refusing {
    fn request(&mut self, request: &Request) -> io::Result<Response> {
        match request {
            Request::Analyze { .. } => Err(io::Error::other("the database is busy")),
            _ => self.0.request(request),
        }
    }
}

fn connect(source: Source, clock: Clock) -> Connect {
    Arc::new(move || -> io::Result<Box<dyn Backend>> {
        match source {
            Source::Demo => Ok(Box::new(Demo::new(clock.clone()))),
            Source::Problems => Ok(Box::new(Demo::with_problems(clock.clone()))),
            Source::JustUpdated => Ok(Box::new(Demo::just_updated(clock.clone()))),
            Source::Refusing => Ok(Box::new(Refusing(Demo::new(clock.clone())))),
            Source::Tuned(tune) => {
                let mut demo = Demo::new(clock.clone());
                tune(&mut demo);
                Ok(Box::new(demo))
            }
            Source::Empty => Ok(Box::new(Empty(clock.clone()))),
            Source::Fails(kind) => Err(io::Error::new(kind, "not available")),
        }
    })
}

struct Image {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

fn render(device: &wgpu::Device, queue: &wgpu::Queue, scene: &Scene) -> Result<Image, String> {
    let clock = Clock::Fixed(
        "2026-12-26T14:42:10[Asia/Colombo]"
            .parse()
            .map_err(|e| format!("{e}"))?,
    );
    let ctx = egui::Context::default();
    let data = Data::spawn(connect(scene.source, clock.clone()), || {});
    let mut app = App::new(&ctx, data, clock, true);
    (scene.setup)(&mut app);
    let mut renderer = Renderer::new(device, FORMAT, RendererOptions::default());
    gpu::install_into(device, FORMAT, &mut renderer);

    let size = [
        (scene.size.x * scene.scale).round() as u32,
        (scene.size.y * scene.scale).round() as u32,
    ];
    let screen = ScreenDescriptor {
        size_in_pixels: size,
        pixels_per_point: scene.scale,
    };
    let target = device.create_texture(&wgpu::TextureDescriptor {
        label: Some("shot"),
        size: wgpu::Extent3d {
            width: size[0],
            height: size[1],
            depth_or_array_layers: 1,
        },
        mip_level_count: 1,
        sample_count: 1,
        dimension: wgpu::TextureDimension::D2,
        format: FORMAT,
        usage: wgpu::TextureUsages::RENDER_ATTACHMENT | wgpu::TextureUsages::COPY_SRC,
        view_formats: &[],
    });
    let view = target.create_view(&Default::default());

    // Run until data and icons are in, then long enough for motion to settle.
    let mut settled = 0;
    let mut frame = 0;
    loop {
        let mut input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, scene.size)),
            time: Some(f64::from(frame) / 60.0),
            predicted_dt: 1.0 / 60.0,
            focused: true,
            ..Default::default()
        };
        if let Some(info) = input.viewports.get_mut(&egui::ViewportId::ROOT) {
            info.native_pixels_per_point = Some(scene.scale);
        }
        if let Some(at) = scene.pointer {
            input.events.push(egui::Event::PointerMoved(at));
        }
        let mut output = ctx.run_ui(input, |ui| app.show(ui));
        settled = if app.settled() { settled + 1 } else { 0 };
        let last = settled > 100;
        let jobs = ctx.tessellate(output.shapes, output.pixels_per_point);
        let mut encoder = device.create_command_encoder(&Default::default());
        for (id, deltas) in output.textures_delta.set.drain() {
            for delta in &deltas {
                renderer.update_texture(device, queue, id, delta);
            }
        }
        let mut buffers = renderer.update_buffers(device, queue, &mut encoder, &jobs, &screen);
        if last {
            let [r, g, b, a] = theme::PAGE.to_array().map(|c| f64::from(c) / 255.0);
            let mut pass = encoder
                .begin_render_pass(&wgpu::RenderPassDescriptor {
                    label: Some("shot"),
                    color_attachments: &[Some(wgpu::RenderPassColorAttachment {
                        view: &view,
                        resolve_target: None,
                        depth_slice: None,
                        ops: wgpu::Operations {
                            load: wgpu::LoadOp::Clear(wgpu::Color { r, g, b, a }),
                            store: wgpu::StoreOp::Store,
                        },
                    })],
                    ..Default::default()
                })
                .forget_lifetime();
            renderer.render(&mut pass, &jobs, &screen);
        }
        buffers.push(encoder.finish());
        queue.submit(buffers);
        for id in output.textures_delta.free.drain() {
            renderer.free_texture(&id);
        }
        if last {
            break;
        }
        frame += 1;
        if settled == 0 {
            if frame > 4000 {
                return Err(format!("{} never finished loading", scene.name));
            }
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    read_back(device, queue, &target, size)
}

fn read_back(
    device: &wgpu::Device,
    queue: &wgpu::Queue,
    texture: &wgpu::Texture,
    [width, height]: [u32; 2],
) -> Result<Image, String> {
    let stride = (width * 4).next_multiple_of(wgpu::COPY_BYTES_PER_ROW_ALIGNMENT);
    let buffer = device.create_buffer(&wgpu::BufferDescriptor {
        label: Some("read back"),
        size: u64::from(stride * height),
        usage: wgpu::BufferUsages::COPY_DST | wgpu::BufferUsages::MAP_READ,
        mapped_at_creation: false,
    });
    let mut encoder = device.create_command_encoder(&Default::default());
    encoder.copy_texture_to_buffer(
        texture.as_image_copy(),
        wgpu::TexelCopyBufferInfo {
            buffer: &buffer,
            layout: wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(stride),
                rows_per_image: None,
            },
        },
        texture.size(),
    );
    queue.submit([encoder.finish()]);
    let slice = buffer.slice(..);
    slice.map_async(wgpu::MapMode::Read, |_| {});
    device
        .poll(wgpu::PollType::wait_indefinitely())
        .map_err(|e| e.to_string())?;
    let mapped = slice.get_mapped_range().map_err(|e| e.to_string())?;
    let rgba = mapped
        .chunks_exact(stride as usize)
        .flat_map(|row| row[..width as usize * 4].iter().copied())
        .collect();
    Ok(Image {
        width,
        height,
        rgba,
    })
}

fn write_png(path: &Path, image: &Image) -> Result<(), Box<dyn std::error::Error>> {
    let file = io::BufWriter::new(std::fs::File::create(path)?);
    let mut encoder = png::Encoder::new(file, image.width, image.height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&image.rgba)?;
    Ok(())
}
