//! Line icons, drawn on a 24-point grid, and the icons of other programs.

use std::collections::HashMap;
use std::f32::consts::{PI, TAU};
use std::sync::mpsc::{self, Receiver, Sender};

use egui::{
    Color32, ColorImage, Painter, Pos2, Rect, Stroke, TextureHandle, TextureOptions, pos2, vec2,
};

use crate::theme::{self, Weight};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Icon {
    Overview,
    Apps,
    Connections,
    Networks,
    Analytics,
    Rules,
    Group,
    Clock,
    Pc,
    Plus,
    Edit,
    Trash,
    Back,
    Forward,
    Bell,
    Gear,
    Search,
    Close,
    Minimize,
    Maximize,
    Restore,
    Down,
    Up,
    Gauge,
    Block,
    Wifi,
    Ethernet,
    Cellular,
    Vpn,
    Export,
    Warning,
    Check,
}

pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    let scale = rect.width() / 24.0;
    let stroke = Stroke::new((1.7 * scale).max(1.1), color);
    let at = |x: f32, y: f32| rect.min + vec2(x, y) * scale;
    let line = |points: &[(f32, f32)]| {
        painter.line(points.iter().map(|(x, y)| at(*x, *y)).collect(), stroke);
    };
    let closed = |points: &[(f32, f32)]| {
        let points = points.iter().map(|(x, y)| at(*x, *y)).collect();
        painter.add(egui::Shape::closed_line(points, stroke));
    };
    // Angles in turns, clockwise from three o'clock.
    let arc = |x: f32, y: f32, r: f32, from: f32, to: f32| {
        let steps = ((to - from).abs() * 48.0).ceil().max(4.0) as usize;
        let points = (0..=steps)
            .map(|i| {
                let a = (from + (to - from) * i as f32 / steps as f32) * TAU;
                at(x + r * a.cos(), y + r * a.sin())
            })
            .collect::<Vec<_>>();
        painter.line(points, stroke);
    };
    let ring = |x: f32, y: f32, r: f32| {
        painter.circle_stroke(at(x, y), r * scale, stroke);
    };
    let dot = |x: f32, y: f32, r: f32| {
        painter.circle_filled(at(x, y), r * scale, color);
    };
    let square = |x0: f32, y0: f32, x1: f32, y1: f32, r: f32| {
        let corner = egui::CornerRadius::same((r * scale).round() as u8);
        let rect = Rect::from_min_max(at(x0, y0), at(x1, y1));
        painter.rect_stroke(rect, corner, stroke, egui::StrokeKind::Middle);
    };
    match icon {
        Icon::Overview => {
            for (x, y) in [(7.2, 7.2), (16.8, 7.2), (7.2, 16.8), (16.8, 16.8)] {
                dot(x, y, 3.9);
            }
        }
        Icon::Apps => {
            square(4.0, 4.5, 20.0, 19.5, 3.0);
            line(&[(4.0, 9.3), (20.0, 9.3)]);
            dot(7.2, 6.9, 0.9);
        }
        Icon::Connections => {
            line(&[(4.0, 8.5), (20.0, 8.5), (16.2, 4.7)]);
            line(&[(20.0, 15.5), (4.0, 15.5), (7.8, 19.3)]);
        }
        Icon::Networks => {
            ring(12.0, 12.0, 8.2);
            line(&[(3.8, 12.0), (20.2, 12.0)]);
            let bulge = |side: f32| {
                let points = (0..=16)
                    .map(|i| {
                        let a = i as f32 / 16.0 * PI;
                        at(12.0 + side * 3.9 * a.sin(), 12.0 - 8.2 * a.cos())
                    })
                    .collect::<Vec<_>>();
                painter.line(points, stroke);
            };
            bulge(1.0);
            bulge(-1.0);
        }
        Icon::Analytics => {
            line(&[(4.4, 4.2), (4.4, 19.6), (20.0, 19.6)]);
            for (x, top) in [(8.8, 13.0), (13.2, 7.6), (17.6, 10.6)] {
                line(&[(x, 16.4), (x, top)]);
            }
        }
        Icon::Rules => {
            for (y, knob) in [(6.4, 15.6), (12.0, 8.4), (17.6, 14.0)] {
                line(&[(4.0, y), (knob - 2.4, y)]);
                line(&[(knob + 2.4, y), (20.0, y)]);
                ring(knob, y, 2.2);
            }
        }
        Icon::Pc => {
            square(3.6, 4.8, 20.4, 16.2, 1.8);
            line(&[(12.0, 16.2), (12.0, 19.6)]);
            line(&[(8.2, 19.8), (15.8, 19.8)]);
        }
        Icon::Plus => {
            line(&[(12.0, 5.4), (12.0, 18.6)]);
            line(&[(5.4, 12.0), (18.6, 12.0)]);
        }
        Icon::Edit => {
            closed(&[
                (5.0, 19.0),
                (5.8, 15.2),
                (15.6, 5.4),
                (18.6, 8.4),
                (8.8, 18.2),
            ]);
        }
        Icon::Group => {
            square(3.8, 8.6, 15.4, 20.2, 3.0);
            line(&[
                (8.6, 5.4),
                (10.2, 3.8),
                (18.4, 3.8),
                (20.2, 5.6),
                (20.2, 13.8),
                (18.6, 15.4),
            ]);
        }
        Icon::Clock => {
            ring(12.0, 12.0, 8.2);
            line(&[(12.0, 7.2), (12.0, 12.2), (15.4, 14.2)]);
        }
        Icon::Trash => {
            line(&[(4.8, 7.2), (19.2, 7.2)]);
            line(&[(9.4, 7.2), (9.8, 4.6), (14.2, 4.6), (14.6, 7.2)]);
            line(&[(6.6, 7.2), (7.6, 19.6), (16.4, 19.6), (17.4, 7.2)]);
        }
        Icon::Back => line(&[(14.5, 6.0), (8.5, 12.0), (14.5, 18.0)]),
        Icon::Forward => line(&[(9.5, 6.0), (15.5, 12.0), (9.5, 18.0)]),
        Icon::Bell => {
            let mut points = vec![at(4.8, 17.0), at(6.6, 14.4), at(6.6, 10.4)];
            points.extend((0..=12).map(|i| {
                let a = PI + PI * i as f32 / 12.0;
                at(12.0 + 5.4 * a.cos(), 10.2 + 5.6 * a.sin())
            }));
            points.extend([at(17.4, 14.4), at(19.2, 17.0)]);
            painter.add(egui::Shape::closed_line(points, stroke));
            arc(12.0, 18.4, 2.3, 0.06, 0.44);
        }
        Icon::Gear => {
            ring(12.0, 12.0, 3.0);
            let mut points = Vec::new();
            for tooth in 0..8 {
                let mid = tooth as f32 / 8.0 * TAU;
                for (offset, r) in [(-0.27, 6.6), (-0.17, 8.7), (0.17, 8.7), (0.27, 6.6)] {
                    let a: f32 = mid + offset;
                    points.push(at(12.0 + r * a.cos(), 12.0 + r * a.sin()));
                }
            }
            painter.add(egui::Shape::closed_line(points, stroke));
        }
        Icon::Search => {
            ring(10.8, 10.8, 6.0);
            line(&[(15.3, 15.3), (19.6, 19.6)]);
        }
        Icon::Close => {
            line(&[(6.5, 6.5), (17.5, 17.5)]);
            line(&[(17.5, 6.5), (6.5, 17.5)]);
        }
        Icon::Minimize => line(&[(6.0, 12.5), (18.0, 12.5)]),
        Icon::Maximize => square(6.5, 6.5, 17.5, 17.5, 1.5),
        Icon::Restore => {
            square(5.5, 8.5, 15.5, 18.5, 1.5);
            line(&[(9.0, 5.5), (18.5, 5.5), (18.5, 15.0)]);
        }
        Icon::Down => {
            line(&[(12.0, 5.0), (12.0, 19.0)]);
            line(&[(6.4, 13.4), (12.0, 19.0), (17.6, 13.4)]);
        }
        Icon::Up => {
            line(&[(12.0, 19.0), (12.0, 5.0)]);
            line(&[(6.4, 10.6), (12.0, 5.0), (17.6, 10.6)]);
        }
        Icon::Gauge => {
            arc(12.0, 14.0, 8.0, -0.56, 0.06);
            line(&[(12.0, 14.0), (15.8, 9.4)]);
            dot(12.0, 14.0, 1.6);
        }
        Icon::Block => {
            ring(12.0, 12.0, 7.8);
            line(&[(6.6, 6.6), (17.4, 17.4)]);
        }
        Icon::Wifi => {
            arc(12.0, 18.0, 12.2, -0.375, -0.125);
            arc(12.0, 18.0, 7.6, -0.375, -0.125);
            dot(12.0, 17.4, 1.9);
        }
        Icon::Ethernet => {
            square(9.0, 3.8, 15.0, 8.8, 1.2);
            square(3.6, 15.2, 9.6, 20.2, 1.2);
            square(14.4, 15.2, 20.4, 20.2, 1.2);
            line(&[(12.0, 8.8), (12.0, 12.0)]);
            line(&[(6.6, 15.2), (6.6, 12.0), (17.4, 12.0), (17.4, 15.2)]);
        }
        Icon::Cellular => {
            for (x, top) in [(5.0, 15.5), (9.7, 12.0), (14.4, 8.5), (19.0, 5.0)] {
                line(&[(x, 19.0), (x, top)]);
            }
        }
        Icon::Vpn => {
            closed(&[
                (12.0, 3.4),
                (19.0, 6.2),
                (19.0, 11.8),
                (16.9, 16.6),
                (12.0, 20.6),
                (7.1, 16.6),
                (5.0, 11.8),
                (5.0, 6.2),
            ]);
            line(&[(8.8, 11.8), (11.2, 14.2), (15.4, 9.6)]);
        }
        Icon::Export => {
            line(&[(12.0, 14.8), (12.0, 4.2)]);
            line(&[(7.8, 8.4), (12.0, 4.2), (16.2, 8.4)]);
            line(&[(4.6, 14.2), (4.6, 19.6), (19.4, 19.6), (19.4, 14.2)]);
        }
        Icon::Warning => {
            closed(&[(12.0, 4.2), (20.8, 19.4), (3.2, 19.4)]);
            line(&[(12.0, 10.0), (12.0, 14.2)]);
            dot(12.0, 16.8, 1.0);
        }
        Icon::Check => line(&[(5.0, 12.6), (10.0, 17.4), (19.0, 7.0)]),
    }
}

/// The product mark: three slanted strokes, like speed lines.
pub fn logo(painter: &Painter, at: Pos2, height: f32, color: Color32) {
    for (i, (top, bottom)) in [(0.45, 1.0), (0.2, 0.85), (0.0, 0.7)]
        .into_iter()
        .enumerate()
    {
        let x = at.x + i as f32 * height * 0.56;
        let slant = height * 0.42;
        let points = vec![
            pos2(x + slant * (1.0 - top) + height * 0.02, at.y + top * height),
            pos2(x + slant * (1.0 - top) + height * 0.36, at.y + top * height),
            pos2(
                x + slant * (1.0 - bottom) + height * 0.34,
                at.y + bottom * height,
            ),
            pos2(x + slant * (1.0 - bottom), at.y + bottom * height),
        ];
        painter.add(egui::Shape::convex_polygon(
            points,
            color,
            Stroke::new(0.6, color),
        ));
    }
}

/// Program icons, loaded from executables on a background thread.
pub struct AppIcons {
    textures: HashMap<String, Option<TextureHandle>>,
    wanted: Sender<String>,
    loaded: Receiver<(String, Option<ColorImage>)>,
    pending: usize,
}

impl AppIcons {
    pub fn new(wake: impl Fn() + Send + 'static) -> Self {
        let (wanted, inbox) = mpsc::channel::<String>();
        let (outbox, loaded) = mpsc::channel();
        std::thread::Builder::new()
            .name("app-icons".into())
            .spawn(move || {
                while let Ok(path) = inbox.recv() {
                    let icon = crate::win::program_icon(&path);
                    if outbox.send((path, icon)).is_err() {
                        break;
                    }
                    wake();
                }
            })
            .expect("the system can start a thread");
        Self {
            textures: HashMap::new(),
            wanted,
            loaded,
            pending: 0,
        }
    }

    pub fn pump(&mut self, ctx: &egui::Context) {
        while let Ok((path, image)) = self.loaded.try_recv() {
            self.pending -= 1;
            let options = TextureOptions {
                mipmap_mode: Some(egui::TextureFilter::Linear),
                ..TextureOptions::LINEAR
            };
            let texture = image.map(|image| ctx.load_texture(path.clone(), image, options));
            self.textures.insert(path, texture);
        }
    }

    pub fn busy(&self) -> bool {
        self.pending > 0
    }

    /// Paints a program's icon, or a tile with its initial when it has none.
    pub fn paint(&mut self, painter: &Painter, rect: Rect, path: &str, name: &str) {
        let known = self.textures.get(path);
        if let Some(Some(texture)) = known {
            let uv = Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0));
            painter.image(texture.id(), rect, uv, Color32::WHITE);
            return;
        }
        if known.is_none() {
            self.textures.insert(path.to_owned(), None);
            if path.contains('\\') && self.wanted.send(path.to_owned()).is_ok() {
                self.pending += 1;
            }
        }
        let radius = (rect.width() * 0.28).round() as u8;
        painter.rect_filled(rect, radius, Color32::from_rgb(0xd5, 0xe3, 0xe8));
        let initial = name.chars().find(|c| c.is_alphanumeric()).unwrap_or('?');
        let face = theme::Face::new(rect.width() * 0.5, Weight::Semibold, theme::TEAL);
        let initial = initial.to_uppercase().to_string();
        theme::text(
            painter,
            rect.center(),
            egui::Align2::CENTER_CENTER,
            &initial,
            face,
        );
    }
}
