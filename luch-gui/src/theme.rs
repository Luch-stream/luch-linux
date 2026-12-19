//! The window's own colors (one accent, the amber of Luch's icon), the system's font and Phosphor icons.

use std::sync::Arc;

use eframe::egui::{
    self, epaint::text::FontTweak, vec2, Color32, CornerRadius, FontData, FontDefinitions,
    FontFamily, FontId, Stroke, TextStyle, Theme,
};

/// Code points of the Phosphor font (assets/Phosphor.ttf, MIT: assets/LICENSE-phosphor).
pub mod icon {
    pub const TV: &str = "\u{EAE6}";
    pub const PROJECTOR: &str = "\u{E658}";
    pub const SCREENCAST: &str = "\u{E404}";
    pub const MONITOR: &str = "\u{E32E}";
    pub const WINDOW: &str = "\u{E5DA}";
    pub const SECOND_SCREEN: &str = "\u{ED4A}";
    pub const GEAR: &str = "\u{E270}";
    pub const BACK: &str = "\u{E058}";
    pub const MORE: &str = "\u{E136}";
    pub const LESS: &str = "\u{E13C}";
    pub const SLIDERS: &str = "\u{E434}";
    pub const STOP: &str = "\u{E46C}";
    pub const WARNING: &str = "\u{E4E2}";
    pub const SEARCH: &str = "\u{E30C}";
    pub const PLUGS: &str = "\u{EB56}";
    pub const SUN: &str = "\u{E472}";
    pub const MOON: &str = "\u{E330}";
    pub const DESKTOP: &str = "\u{E560}";
    pub const PLAY: &str = "\u{E3D0}";
    pub const PAUSE: &str = "\u{E39E}";
    pub const REWIND: &str = "\u{E6A8}";
    pub const FAST_FORWARD: &str = "\u{E6A6}";
    pub const REPLAY: &str = "\u{E038}";
    pub const FOLDER_OPEN: &str = "\u{E256}";
    pub const SPEAKER: &str = "\u{E44A}";
    pub const MUTED: &str = "\u{E45C}";
    pub const PRESENTATION: &str = "\u{E654}";
    pub const FORWARD: &str = "\u{E06C}";
    pub const LINK: &str = "\u{E2E2}";
    pub const POWER: &str = "\u{E3DA}";
    pub const TRASH: &str = "\u{E4A6}";
    pub const PLUS: &str = "\u{E3D4}";
    pub const CHECK: &str = "\u{E182}";
    pub const WAITING: &str = "\u{E602}";
    pub const BROADCAST: &str = "\u{E0F2}";
    pub const CAMERA: &str = "\u{E10E}";
}

/// The semibold family of the system's font.
pub fn bold() -> FontFamily {
    FontFamily::Name("bold".into())
}

const fn rgb(v: u32) -> Color32 {
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub bg: Color32,
    pub card: Color32,
    pub control: Color32,
    pub control_hover: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub accent_hover: Color32,
    /// The accent where it is text: darker on light backgrounds, to stay readable.
    pub accent_text: Color32,
    pub accent_wash: Color32,
    pub on_accent: Color32,
    pub danger: Color32,
    pub danger_wash: Color32,
}

impl Palette {
    pub fn of(theme: Theme) -> Self {
        match theme {
            Theme::Dark => Palette {
                bg: rgb(0x12151f),
                card: rgb(0x1a1f2d),
                control: rgb(0x252b3c),
                control_hover: rgb(0x30374c),
                border: rgb(0x2c3347),
                text: rgb(0xeceef5),
                muted: rgb(0x9ba3b8),
                accent: rgb(0xffb547),
                accent_hover: rgb(0xffc66e),
                accent_text: rgb(0xffb547),
                accent_wash: rgb(0x342a1e),
                on_accent: rgb(0x1d1403),
                danger: rgb(0xff8a80),
                danger_wash: rgb(0x352128),
            },
            Theme::Light => Palette {
                bg: rgb(0xf2f3f7),
                card: rgb(0xffffff),
                control: rgb(0xeceef3),
                control_hover: rgb(0xdfe2ea),
                border: rgb(0xdde0e9),
                text: rgb(0x1a2033),
                muted: rgb(0x565e76),
                accent: rgb(0xffb547),
                accent_hover: rgb(0xf5a42a),
                accent_text: rgb(0x865000),
                accent_wash: rgb(0xfff1da),
                on_accent: rgb(0x1d1403),
                danger: rgb(0xa9231c),
                danger_wash: rgb(0xfceae9),
            },
        }
    }
}

fn style(theme: Theme) -> egui::Style {
    let p = Palette::of(theme);
    let mut s = egui::Style {
        visuals: theme.default_visuals(),
        ..Default::default()
    };
    let v = &mut s.visuals;
    v.panel_fill = p.bg;
    v.window_fill = p.card;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.extreme_bg_color = p.control;
    v.selection.bg_fill = p.accent_wash;
    v.selection.stroke = Stroke::new(1.0, p.accent_text);
    let w = &mut v.widgets;
    for (state, fill, line) in [
        (&mut w.noninteractive, p.card, p.border),
        (&mut w.inactive, p.control, Color32::TRANSPARENT),
        (&mut w.hovered, p.control_hover, p.muted),
        (&mut w.active, p.control_hover, p.accent_text),
        (&mut w.open, p.control_hover, p.border),
    ] {
        state.bg_fill = fill;
        state.weak_bg_fill = fill;
        state.bg_stroke = Stroke::new(1.0, line);
        state.fg_stroke = Stroke::new(1.0, p.text);
        state.corner_radius = CornerRadius::same(8);
        state.expansion = 0.0;
    }
    s.spacing.item_spacing = vec2(8.0, 8.0);
    s.spacing.button_padding = vec2(12.0, 6.0);
    s.spacing.interact_size.y = 32.0;
    s.interaction.selectable_labels = false;
    s.text_styles = [
        (TextStyle::Heading, FontId::new(18.0, bold())),
        (TextStyle::Body, FontId::proportional(14.0)),
        (TextStyle::Button, FontId::proportional(14.0)),
        (TextStyle::Small, FontId::proportional(12.0)),
        (TextStyle::Monospace, FontId::monospace(13.0)),
    ]
    .into();
    s
}

/// A font read for the text. Letters go on whole pixels: placed between them, as egui does on its own, their stems
/// spread over two and the text looks soft on a screen at 100%.
fn text_font((bytes, index): (Vec<u8>, u32)) -> Arc<FontData> {
    let mut font = FontData::from_owned(bytes).tweak(FontTweak {
        subpixel_binning: Some(false),
        ..FontTweak::default()
    });
    font.index = index;
    Arc::new(font)
}

/// The system's sans font and the face in its file, as fontconfig picks them. `None` without fontconfig, and for a pick
/// egui cannot read (a bitmap or Type 1 font): egui does not pass over such a font, it panics.
fn system_font(pattern: &str) -> Option<(Vec<u8>, u32)> {
    let out = std::process::Command::new("fc-match")
        .args(["-f", "%{index}\n%{file}", pattern])
        .output()
        .ok()?;
    let out = String::from_utf8(out.stdout).ok()?;
    let (index, file) = out.split_once('\n')?;
    // The upper half names an instance of a variable font, the lower one the face.
    let index = index.parse::<u32>().ok()? & 0xFFFF;
    let bytes = std::fs::read(file).ok()?;
    readable(&bytes, index).then_some((bytes, index))
}

/// Whether egui can read this face: both parsers it uses take it.
fn readable(bytes: &[u8], index: u32) -> bool {
    let data: Arc<dyn AsRef<[u8]> + Send + Sync> = Arc::new(bytes.to_vec());
    let blob = harfrust::font::Blob::from(data);
    harfrust::Font::new(blob, index).is_some() && skrifa::FontRef::from_index(bytes, index).is_ok()
}

fn fonts() -> FontDefinitions {
    let mut f = FontDefinitions::default();
    f.font_data.insert(
        "phosphor".into(),
        Arc::new(FontData::from_static(include_bytes!(
            "../assets/Phosphor.ttf"
        ))),
    );
    let mut regular = f.families[&FontFamily::Proportional].clone();
    // Ahead of egui's emoji fonts, which use some of the same code points.
    regular.insert(0, "phosphor".into());
    let mut strong = regular.clone();
    // `lang=uk` asks for Cyrillic with all of Ukrainian's letters.
    if let Some(font) = system_font("sans-serif:lang=uk") {
        f.font_data.insert("ui".into(), text_font(font));
        regular.insert(0, "ui".into());
        strong.insert(0, "ui".into());
    }
    if let Some(font) = system_font("sans-serif:semibold:lang=uk") {
        f.font_data.insert("ui-bold".into(), text_font(font));
        strong.insert(0, "ui-bold".into());
    }
    f.families.insert(FontFamily::Proportional, regular);
    f.families.insert(bold(), strong);
    f
}

/// Sets up fonts and both themes. The fonts take effect from the next frame.
pub fn install(ctx: &egui::Context) {
    ctx.set_fonts(fonts());
    ctx.set_style_of(Theme::Dark, style(Theme::Dark));
    ctx.set_style_of(Theme::Light, style(Theme::Light));
}

/// Luch's icon (assets/luch.png), for the header and the window.
pub fn icon_data() -> egui::IconData {
    eframe::icon_data::from_png_bytes(include_bytes!("../../assets/luch.png"))
        .expect("the bundled icon is a PNG")
}

pub fn logo(ctx: &egui::Context) -> egui::TextureHandle {
    let png = icon_data();
    let image = egui::ColorImage::from_rgba_unmultiplied(
        [png.width as usize, png.height as usize],
        &png.rgba,
    );
    let options = egui::TextureOptions {
        mipmap_mode: Some(egui::TextureFilter::Linear),
        ..egui::TextureOptions::LINEAR
    };
    ctx.load_texture("luch", image, options)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_font_egui_would_panic_on_is_left_out() {
        let icons = include_bytes!("../assets/Phosphor.ttf");
        assert!(readable(icons, 0));
        assert!(!readable(icons, 7), "no such face");
        assert!(!readable(b"%!PS-AdobeFont-1.0: NimbusSans-Bold", 0));
        assert!(!readable(b"", 0));
    }

    /// WCAG's contrast ratio of two opaque colors.
    fn contrast(a: Color32, b: Color32) -> f32 {
        let light = |c: Color32| {
            let part = |v: u8| {
                let v = f32::from(v) / 255.0;
                if v <= 0.04045 {
                    v / 12.92
                } else {
                    ((v + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * part(c.r()) + 0.7152 * part(c.g()) + 0.0722 * part(c.b())
        };
        let (a, b) = (light(a), light(b));
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn text_is_readable_in_both_themes() {
        for theme in [Theme::Dark, Theme::Light] {
            let p = Palette::of(theme);
            for (what, text, back) in [
                ("text on a card", p.text, p.card),
                ("muted on a card", p.muted, p.card),
                ("muted on the window", p.muted, p.bg),
                ("on the accent", p.on_accent, p.accent),
                ("accent text on a card", p.accent_text, p.card),
                ("accent text on its wash", p.accent_text, p.accent_wash),
                ("danger on its wash", p.danger, p.danger_wash),
                ("text on a control", p.text, p.control),
            ] {
                let ratio = contrast(text, back);
                assert!(ratio >= 4.5, "{theme:?}, {what}: {ratio:.2}");
            }
        }
    }
}
