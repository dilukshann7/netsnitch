//! Colors and type. Teal values are sampled from the reference design.

use std::sync::Arc;

use egui::epaint::text::VariationCoords;
use egui::text::{LayoutJob, TextFormat, TextWrapping};
use egui::{
    Align, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, FontTweak, Galley,
    Painter, Pos2, Rect, Stroke,
};

pub const PAGE: Color32 = Color32::from_rgb(0xf1, 0xf1, 0xf1);
pub const INK: Color32 = Color32::from_rgb(0x0d, 0x1b, 0x21);
/// Secondary text. At least 4.5:1 on every card, tinted ones included.
pub const SOFT: Color32 = Color32::from_rgb(0x3a, 0x4a, 0x52);
pub const FAINT: Color32 = Color32::from_rgb(0x8b, 0x98, 0x9e);
pub const TEAL: Color32 = Color32::from_rgb(0x05, 0x50, 0x6d);
/// Series colors for the two directions. Checked for color-blind separation.
pub const DOWN: Color32 = Color32::from_rgb(0x0f, 0x6a, 0x8a);
pub const UP: Color32 = Color32::from_rgb(0xd9, 0x78, 0x3a);
pub const GOOD: Color32 = Color32::from_rgb(0x1c, 0x78, 0x55);
pub const BAD: Color32 = Color32::from_rgb(0xb8, 0x32, 0x27);
pub const WARN: Color32 = Color32::from_rgb(0x8f, 0x54, 0x00);
/// Unfilled meter segments, empty dots and hairlines.
pub const EMPTY: Color32 = Color32::from_rgb(0xe3, 0xe9, 0xec);
pub const TIP: Color32 = Color32::from_rgb(0x10, 0x14, 0x17);

pub fn white(alpha: f32) -> Color32 {
    Color32::from_white_alpha((alpha * 255.0) as u8)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Weight {
    Regular,
    Medium,
    Semibold,
    /// Medium, with digits that all have the same width. For changing numbers.
    Figures,
}

impl Weight {
    fn family(self) -> FontFamily {
        match self {
            Self::Regular => FontFamily::Proportional,
            Self::Medium => FontFamily::Name("medium".into()),
            Self::Semibold => FontFamily::Name("semibold".into()),
            Self::Figures => FontFamily::Name("figures".into()),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Face {
    pub size: f32,
    pub weight: Weight,
    pub color: Color32,
}

impl Face {
    pub const fn new(size: f32, weight: Weight, color: Color32) -> Self {
        Self {
            size,
            weight,
            color,
        }
    }

    pub const fn color(self, color: Color32) -> Self {
        Self { color, ..self }
    }

    pub fn font(self) -> FontId {
        // Whole pixels at 100% scaling, or every stroke comes out soft.
        FontId::new(self.size.round(), self.weight.family())
    }

    fn format(self) -> TextFormat {
        // Inter Tight is drawn for headlines. At text sizes its letters run
        // into each other on an ordinary screen unless they get some air.
        let tracking = if self.size >= 20.0 { -0.018 } else { 0.018 };
        TextFormat {
            font_id: self.font(),
            color: self.color,
            extra_letter_spacing: self.size * tracking,
            ..Default::default()
        }
    }
}

pub const TITLE: Face = Face::new(15.0, Weight::Medium, INK);
pub const BODY: Face = Face::new(14.0, Weight::Regular, INK);
pub const STRONG: Face = Face::new(14.0, Weight::Medium, INK);
pub const SMALL: Face = Face::new(12.5, Weight::Regular, SOFT);
pub const FIGURE: Face = Face::new(13.5, Weight::Figures, INK);
pub const AXIS: Face = Face::new(11.5, Weight::Regular, SOFT);

pub fn install_fonts(ctx: &egui::Context) {
    use egui::epaint::text::{HintingTarget, SmoothHinting};
    static TEXT: &[u8] = include_bytes!("../assets/fonts/InterTight.ttf");
    static TABULAR: &[u8] = include_bytes!("../assets/fonts/InterTight-Tabular.ttf");
    let face = |bytes: &'static [u8], weight: f32| {
        Arc::new(FontData::from_static(bytes).tweak(FontTweak {
            coords: VariationCoords::new([(b"wght", weight)]),
            // Fits strokes to pixel rows and leaves the spacing alone. Fitting
            // columns as well is crisper still, but the gaps get uneven.
            hinting: Some(true),
            hinting_target: HintingTarget::Smooth(SmoothHinting {
                light: true,
                ..Default::default()
            }),
            ..Default::default()
        }))
    };
    let mut fonts = FontDefinitions::empty();
    let mut family = |family: FontFamily, faces: &[(&str, &'static [u8], f32)]| {
        let names = faces
            .iter()
            .map(|(name, bytes, weight)| {
                fonts.font_data.insert((*name).into(), face(bytes, *weight));
                (*name).into()
            })
            .collect();
        fonts.families.insert(family, names);
    };
    family(Weight::Regular.family(), &[("regular", TEXT, 455.0)]);
    family(FontFamily::Monospace, &[("regular", TEXT, 455.0)]);
    family(Weight::Medium.family(), &[("medium", TEXT, 545.0)]);
    family(Weight::Semibold.family(), &[("semibold", TEXT, 645.0)]);
    let figures = [("tabular", TABULAR, 525.0), ("medium", TEXT, 545.0)];
    family(Weight::Figures.family(), &figures);
    ctx.set_fonts(fonts);
}

pub fn install_style(ctx: &egui::Context) {
    ctx.set_theme(egui::Theme::Light);
    ctx.all_styles_mut(|style| {
        style.interaction.selectable_labels = false;
        style.interaction.tooltip_delay = 0.35;
        style.animation_time = 0.14;
        style.spacing.item_spacing = egui::vec2(8.0, 6.0);
        style.spacing.scroll = egui::style::ScrollStyle::floating();
        let v = &mut style.visuals;
        v.override_text_color = Some(INK);
        v.selection.bg_fill = DOWN.gamma_multiply(0.22);
        v.selection.stroke = Stroke::new(1.0, TEAL);
        v.text_cursor.stroke = Stroke::new(1.5, TEAL);
        v.window_corner_radius = 14.into();
        v.menu_corner_radius = 14.into();
        v.window_fill = Color32::WHITE;
        v.panel_fill = PAGE;
        v.window_stroke = Stroke::new(1.0, Color32::from_black_alpha(14));
        let mut shadow = v.popup_shadow;
        shadow.color = Color32::from_black_alpha(28);
        v.popup_shadow = shadow;
    });
}

fn job(text: &str, face: Face, width: f32, rows: usize) -> LayoutJob {
    let mut job = LayoutJob::single_section(text.to_owned(), face.format());
    job.wrap = TextWrapping {
        max_width: width,
        max_rows: rows,
        break_anywhere: rows == 1,
        overflow_character: Some('…'),
    };
    job
}

/// One line, cut with an ellipsis at `width`.
pub fn line(painter: &Painter, text: &str, face: Face, width: f32) -> Arc<Galley> {
    painter.layout_job(job(text, face, width.max(8.0), 1))
}

/// Wrapped text of at most `rows` lines.
pub fn paragraph(
    painter: &Painter,
    text: &str,
    face: Face,
    width: f32,
    rows: usize,
) -> Arc<Galley> {
    let mut job = job(text, face, width, rows);
    job.break_on_newline = true;
    for section in &mut job.sections {
        section.format.line_height = Some(face.size * 1.42);
    }
    painter.layout_job(job)
}

/// Like [`paragraph`], with every line centered on the galley's origin.
pub fn centered(painter: &Painter, text: &str, face: Face, width: f32, rows: usize) -> Arc<Galley> {
    let mut job = job(text, face, width, rows);
    job.halign = Align::Center;
    for section in &mut job.sections {
        section.format.line_height = Some(face.size * 1.45);
    }
    painter.layout_job(job)
}

/// Paints one line and returns the space it took.
pub fn text(painter: &Painter, at: Pos2, anchor: Align2, text: &str, face: Face) -> Rect {
    fit(painter, at, anchor, text, face, f32::INFINITY)
}

/// Like [`text`], cut with an ellipsis at `width`.
pub fn fit(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    text: &str,
    face: Face,
    width: f32,
) -> Rect {
    let galley = line(painter, text, face, width);
    let rect = anchor.anchor_size(at, galley.size());
    painter.galley(rect.min, galley, face.color);
    rect
}

/// Text made of differently styled runs on one baseline.
pub fn runs(
    painter: &Painter,
    at: Pos2,
    anchor: Align2,
    runs: &[(&str, Face)],
    width: f32,
) -> Rect {
    let mut job = LayoutJob::default();
    for (text, face) in runs {
        job.append(
            text,
            0.0,
            TextFormat {
                valign: Align::BOTTOM,
                ..face.format()
            },
        );
    }
    job.wrap = TextWrapping {
        max_width: width.max(8.0),
        max_rows: 1,
        break_anywhere: true,
        overflow_character: Some('…'),
    };
    let galley = painter.layout_job(job);
    let rect = anchor.anchor_size(at, galley.size());
    painter.galley(rect.min, galley, INK);
    rect
}
