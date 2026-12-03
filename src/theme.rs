//! Colors, fonts and icon glyphs.
//!
//! Line icons come from the Windows system icon font (Segoe Fluent Icons on
//! Windows 11, Segoe MDL2 Assets on Windows 10); no icon assets are bundled.

use egui::{Color32, FontFamily, FontId};
use std::path::PathBuf;
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
pub struct Palette {
    /// Content, toolbar, active tab, header and bottom bar.
    pub bg: Color32,
    /// Title row, sidebar, alternating rows, input boxes.
    pub chrome: Color32,
    pub alt_row: Color32,
    pub accent: Color32,
    pub text: Color32,
    pub text_dim: Color32,
    pub section: Color32,
    pub icon_disabled: Color32,
    pub control: Color32,
    pub hover: Color32,
    pub border: Color32,
    pub danger: Color32,
    pub popup: Color32,
    pub highlight: Color32,
}

impl Palette {
    pub fn dark() -> Self {
        Self {
            bg: Color32::from_rgb(0x16, 0x18, 0x19),
            chrome: Color32::from_rgb(0x23, 0x26, 0x28),
            alt_row: Color32::from_rgb(0x1E, 0x21, 0x23),
            accent: Color32::from_rgb(0x00, 0x79, 0xA6),
            text: Color32::from_rgb(0xE8, 0xE9, 0xEB),
            text_dim: Color32::from_rgb(0x86, 0x8B, 0x93),
            section: Color32::from_rgb(0xB4, 0xB6, 0xB8),
            icon_disabled: Color32::from_rgb(0x4C, 0x50, 0x52),
            control: Color32::from_rgb(0x41, 0x46, 0x48),
            hover: Color32::from_rgb(0x2E, 0x33, 0x36),
            border: Color32::from_rgb(0x3A, 0x3F, 0x42),
            danger: Color32::from_rgb(0xFF, 0x66, 0x66),
            popup: Color32::from_rgb(0x23, 0x26, 0x28),
            highlight: Color32::from_rgb(0x4C, 0xC2, 0xF0),
        }
    }

    /// A lighter, lower-contrast dark gray.
    pub fn dark_soft() -> Self {
        Self {
            bg: Color32::from_rgb(0x2B, 0x2E, 0x32),
            chrome: Color32::from_rgb(0x35, 0x39, 0x3E),
            alt_row: Color32::from_rgb(0x30, 0x33, 0x37),
            accent: Color32::from_rgb(0x2A, 0x84, 0xAE),
            text: Color32::from_rgb(0xD6, 0xD8, 0xDB),
            text_dim: Color32::from_rgb(0x8E, 0x93, 0x9A),
            section: Color32::from_rgb(0xAA, 0xAE, 0xB2),
            icon_disabled: Color32::from_rgb(0x5A, 0x5E, 0x63),
            control: Color32::from_rgb(0x4C, 0x51, 0x57),
            hover: Color32::from_rgb(0x3C, 0x41, 0x46),
            border: Color32::from_rgb(0x46, 0x4B, 0x51),
            danger: Color32::from_rgb(0xF0, 0x72, 0x72),
            popup: Color32::from_rgb(0x35, 0x39, 0x3E),
            highlight: Color32::from_rgb(0x62, 0xC4, 0xEA),
        }
    }

    pub fn light() -> Self {
        Self {
            bg: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            chrome: Color32::from_rgb(0xE8, 0xEB, 0xEE),
            alt_row: Color32::from_rgb(0xF2, 0xF4, 0xF6),
            accent: Color32::from_rgb(0x00, 0x79, 0xA6),
            text: Color32::from_rgb(0x14, 0x16, 0x18),
            text_dim: Color32::from_rgb(0x5E, 0x64, 0x6B),
            section: Color32::from_rgb(0x44, 0x49, 0x4F),
            icon_disabled: Color32::from_rgb(0xAE, 0xB3, 0xB8),
            control: Color32::from_rgb(0xCB, 0xD0, 0xD5),
            hover: Color32::from_rgb(0xDC, 0xE1, 0xE6),
            border: Color32::from_rgb(0xC4, 0xC9, 0xCE),
            danger: Color32::from_rgb(0xD8, 0x36, 0x36),
            popup: Color32::from_rgb(0xFB, 0xFB, 0xFC),
            highlight: Color32::from_rgb(0x00, 0x6E, 0x99),
        }
    }

    /// An off-white with softer text.
    pub fn light_soft() -> Self {
        Self {
            bg: Color32::from_rgb(0xEE, 0xEF, 0xF1),
            chrome: Color32::from_rgb(0xE0, 0xE3, 0xE6),
            alt_row: Color32::from_rgb(0xE7, 0xE9, 0xEC),
            accent: Color32::from_rgb(0x2A, 0x84, 0xAE),
            text: Color32::from_rgb(0x33, 0x37, 0x3B),
            text_dim: Color32::from_rgb(0x74, 0x7A, 0x81),
            section: Color32::from_rgb(0x58, 0x5D, 0x63),
            icon_disabled: Color32::from_rgb(0xB2, 0xB6, 0xBB),
            control: Color32::from_rgb(0xCD, 0xD1, 0xD6),
            hover: Color32::from_rgb(0xD7, 0xDB, 0xE0),
            border: Color32::from_rgb(0xC8, 0xCC, 0xD1),
            danger: Color32::from_rgb(0xCC, 0x46, 0x46),
            popup: Color32::from_rgb(0xF3, 0xF4, 0xF6),
            highlight: Color32::from_rgb(0x1A, 0x78, 0xA2),
        }
    }

    /// Text on top of the accent color.
    pub fn on_accent(&self) -> Color32 {
        Color32::WHITE
    }
}

/// Icon glyphs (Segoe Fluent Icons / Segoe MDL2 Assets code points).
pub mod glyph {
    pub const MENU: char = '\u{E700}';
    pub const PANE: char = '\u{E8A0}';
    pub const BACK: char = '\u{E72B}';
    pub const FORWARD: char = '\u{E72A}';
    pub const UP: char = '\u{E74A}';
    pub const CHEVRON_DOWN: char = '\u{E70D}';
    pub const CHEVRON_RIGHT: char = '\u{E76C}';
    pub const CHEVRON_RIGHT_SMALL: char = '\u{E970}';
    pub const CHEVRON_DOWN_SMALL: char = '\u{E96E}';
    pub const ADD: char = '\u{E710}';
    pub const CLOSE: char = '\u{E711}';
    pub const POWER: char = '\u{E7E8}';
    pub const MINIMIZE: char = '\u{E921}';
    pub const MAXIMIZE: char = '\u{E922}';
    pub const RESTORE: char = '\u{E923}';
    pub const WINDOW_CLOSE: char = '\u{E8BB}';
    pub const SEARCH: char = '\u{E721}';
    pub const FILTER: char = '\u{E71C}';
    pub const STAR: char = '\u{E734}';
    pub const STAR_FILLED: char = '\u{E735}';
    pub const RECENT: char = '\u{E823}';
    pub const DRIVE: char = '\u{EDA2}';
    pub const FOLDER: char = '\u{E8B7}';
    pub const PAGE: char = '\u{E7C3}';
    pub const LIST: char = '\u{E8FD}';
    pub const TREE: char = '\u{E8A9}';
    pub const ACCEPT: char = '\u{E8FB}';
    pub const RETURN: char = '\u{E751}';
    pub const SUBFOLDERS: char = '\u{E8F1}';
    pub const SETTINGS: char = '\u{E713}';
    pub const COMMAND: char = '\u{E756}';
    pub const GOTO: char = '\u{E8AD}';
    pub const SPLIT_RIGHT: char = '\u{E89F}';
    pub const IMAGE: char = '\u{EB9F}';
    pub const ZOOM_FIT: char = '\u{E9A6}';
    pub const ONE_TO_ONE: char = '\u{E71F}';
    pub const SORT: char = '\u{E8CB}';
    pub const INSPECTOR: char = '\u{E7B3}';
    pub const TABS: char = '\u{EC6C}';
    pub const MISC: char = '\u{E712}';
    pub const SCROLL: char = '\u{EC8F}';
    pub const CLEAR_FILTER: char = '\u{E71C}';
    pub const RESET: char = '\u{E72C}';
    pub const PIN: char = '\u{E718}';
    pub const BLOCKED: char = '\u{E733}';
    pub const EYE: char = '\u{E7B3}';
    pub const EXTENSION: char = '\u{E943}';
    pub const HIDDEN: char = '\u{ED1A}';
    pub const SYSTEM: char = '\u{E770}';
    pub const EXPLORER: char = '\u{EC50}';
    pub const DOWNLOAD: char = '\u{E896}';
    pub const CLOUD: char = '\u{E753}';
    pub const LOCK: char = '\u{E72E}';
    pub const KEYBOARD: char = '\u{E765}';
    // Private-use codes drawn by `widgets::paint_glyph`.
    pub const SPLIT_V: char = '\u{F0001}';
    pub const SPLIT_H: char = '\u{F0002}';
    pub const NEW_TAB: char = '\u{F0003}';
    /// « / » and |↔| of the column menu.
    pub const SHIFT_LEFT: char = '\u{F0004}';
    pub const SHIFT_RIGHT: char = '\u{F0005}';
    pub const FIT_WIDTH: char = '\u{F0006}';
}

pub fn icon_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("icons".into()))
}

pub fn mono_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Monospace)
}

const CJK_Y_OFFSET: f32 = 0.4;

fn fonts_dir() -> PathBuf {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    PathBuf::from(windir).join("Fonts")
}

fn load(fonts: &mut egui::FontDefinitions, name: &str, file: &str, index: u32) -> bool {
    load_tweaked(fonts, name, file, index, 0.0)
}

/// `y_offset` (fraction of the font size) aligns fallback fonts whose
/// vertical metrics differ from Segoe UI.
fn load_tweaked(fonts: &mut egui::FontDefinitions, name: &str, file: &str, index: u32, y_offset: f32) -> bool {
    let Ok(bytes) = std::fs::read(fonts_dir().join(file)) else {
        return false;
    };
    let mut data = egui::FontData::from_owned(bytes);
    data.index = index;
    data.tweak.y_offset_factor = y_offset;
    fonts.font_data.insert(name.to_string(), Arc::new(data));
    true
}

/// The family of the Markdown themes set in serif (`install_fonts`).
pub fn serif_font(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("serif".into()))
}

/// Segoe UI for Latin text with CJK fallbacks ordered for the UI language,
/// Consolas for the inspector and the system icon font. `serif` loads
/// Georgia and Yu Mincho for the serif family; without it the family is the
/// proportional one (those fonts are large, loaded only once needed).
pub fn install_fonts(ctx: &egui::Context, lang: &str, serif: bool) {
    let mut fonts = egui::FontDefinitions::default();
    let mut proportional: Vec<String> = Vec::new();
    let mut mono: Vec<String> = Vec::new();

    if load(&mut fonts, "segoe", "segoeui.ttf", 0) {
        proportional.push("segoe".into());
    }
    if load(&mut fonts, "consolas", "consola.ttf", 0) {
        mono.push("consolas".into());
    }

    let ja: &[(&str, &str)] = &[("yugothic", "YuGothM.ttc"), ("meiryo", "meiryo.ttc")];
    let zh: &[(&str, &str)] = &[("yahei", "msyh.ttc")];
    let ko: &[(&str, &str)] = &[("malgun", "malgun.ttf")];
    let groups: Vec<&[(&str, &str)]> = match lang.split('-').next().unwrap_or("") {
        "zh" => vec![zh, ja, ko],
        "ko" => vec![ko, ja, zh],
        _ => vec![ja, zh, ko],
    };
    for group in groups {
        for (name, file) in group {
            if load_tweaked(&mut fonts, name, file, 0, CJK_Y_OFFSET) {
                proportional.push(name.to_string());
                mono.push(name.to_string());
                break;
            }
        }
    }

    let prop = fonts.families.entry(FontFamily::Proportional).or_default();
    for (i, f) in proportional.iter().enumerate() {
        prop.insert(i, f.clone());
    }
    let mon = fonts.families.entry(FontFamily::Monospace).or_default();
    for (i, f) in mono.iter().enumerate() {
        mon.insert(i, f.clone());
    }
    // The last fallback of Segoe UI in Windows' font linking: symbols such
    // as ⧸ (U+29F8, put in file names for /) that the fonts above lack.
    if load(&mut fonts, "symbol", "seguisym.ttf", 0) {
        for family in [FontFamily::Proportional, FontFamily::Monospace] {
            fonts.families.entry(family).or_default().push("symbol".into());
        }
    }

    let icon_loaded = load(&mut fonts, "icons", "SegoeIcons.ttf", 0)
        || load(&mut fonts, "icons", "segmdl2.ttf", 0);
    let mut icon_family = Vec::new();
    if icon_loaded {
        icon_family.push("icons".to_string());
    }
    icon_family.extend(proportional.iter().cloned());
    fonts
        .families
        .insert(FontFamily::Name("icons".into()), icon_family);

    let mut serif_family: Vec<String> = Vec::new();
    if serif {
        if load(&mut fonts, "georgia", "georgia.ttf", 0) {
            serif_family.push("georgia".into());
        }
        if load_tweaked(&mut fonts, "yumincho", "yumin.ttf", 0, CJK_Y_OFFSET) {
            serif_family.push("yumincho".into());
        }
    }
    serif_family.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name("serif".into()), serif_family);

    ctx.set_fonts(fonts);
}

/// Applies colors and metrics. `font_pt` is the UI font size in points
/// (9pt = 12px at 96 DPI), `spacing` scales row heights.
pub fn apply_style(ctx: &egui::Context, p: &Palette, dark: bool, font_pt: f32) {
    let px = font_pt * 96.0 / 72.0;
    let mut style = (*ctx.style()).clone();
    use egui::TextStyle::*;
    style.text_styles = [
        (Heading, FontId::proportional(px * 1.35)),
        (Body, FontId::proportional(px)),
        (Button, FontId::proportional(px)),
        (Small, FontId::proportional(px * 0.9)),
        (Monospace, FontId::monospace(px)),
    ]
    .into();
    let mut v = if dark {
        egui::Visuals::dark()
    } else {
        egui::Visuals::light()
    };
    v.panel_fill = p.bg;
    v.window_fill = p.popup;
    v.extreme_bg_color = p.chrome;
    v.faint_bg_color = p.alt_row;
    v.override_text_color = Some(p.text);
    v.selection.bg_fill = p.accent;
    v.selection.stroke = egui::Stroke::new(1.0_f32, p.on_accent());
    v.hyperlink_color = p.highlight;
    v.window_stroke = egui::Stroke::new(1.0_f32, p.border);
    v.window_shadow = egui::epaint::Shadow {
        offset: [0, 6],
        blur: 18,
        spread: 0,
        color: Color32::from_black_alpha(120),
    };
    v.popup_shadow = v.window_shadow;
    v.widgets.noninteractive.bg_fill = p.bg;
    v.widgets.noninteractive.bg_stroke = egui::Stroke::new(1.0_f32, p.border);
    v.widgets.noninteractive.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
    v.widgets.inactive.bg_fill = p.control;
    v.widgets.inactive.weak_bg_fill = p.chrome;
    v.widgets.inactive.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
    v.widgets.inactive.bg_stroke = egui::Stroke::NONE;
    v.widgets.inactive.corner_radius = egui::CornerRadius::same(6);
    v.widgets.hovered.corner_radius = egui::CornerRadius::same(6);
    v.widgets.active.corner_radius = egui::CornerRadius::same(6);
    v.widgets.hovered.bg_fill = p.hover;
    v.widgets.hovered.weak_bg_fill = p.hover;
    v.widgets.hovered.fg_stroke = egui::Stroke::new(1.0_f32, p.text);
    v.widgets.hovered.bg_stroke = egui::Stroke::NONE;
    v.widgets.active.bg_fill = p.accent;
    v.widgets.active.weak_bg_fill = p.accent;
    v.widgets.active.fg_stroke = egui::Stroke::new(1.0_f32, p.on_accent());
    v.text_cursor.stroke = egui::Stroke::new(1.5_f32, p.text);
    style.visuals = v;
    // Scroll bars: no track, a 12 px pill-shaped thumb in the control color.
    style.spacing.scroll = egui::style::ScrollStyle {
        floating: true,
        bar_width: 12.0,
        floating_width: 12.0,
        floating_allocated_width: 0.0,
        handle_min_length: 22.0,
        bar_inner_margin: 2.0,
        bar_outer_margin: 0.0,
        foreground_color: false,
        dormant_background_opacity: 0.0,
        active_background_opacity: 0.0,
        interact_background_opacity: 0.0,
        dormant_handle_opacity: 1.0,
        active_handle_opacity: 1.0,
        interact_handle_opacity: 1.0,
    };
    style.spacing.item_spacing = egui::vec2(6.0, 2.0);
    style.spacing.button_padding = egui::vec2(6.0, 3.0);
    style.spacing.interact_size.y = (px + 10.0).round();
    style.interaction.selectable_labels = false;
    style.interaction.tooltip_delay = 0.6;
    ctx.set_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_symbol_missing_from_segoe_ui_and_yu_gothic_is_drawn() {
        let ctx = egui::Context::default();
        install_fonts(&ctx, "ja", false);
        let _ = ctx.run(Default::default(), |_| {});
        let name = "【テラリア⧸Terraria】";
        for font in [FontId::proportional(12.0), mono_font(12.0)] {
            assert!(ctx.fonts(|f| f.has_glyphs(&font, name)), "{font:?}");
        }
    }
}
