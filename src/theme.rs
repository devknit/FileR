//! Colors, fonts and icon glyphs.
//!
//! Line icons come from the Windows system icon font (Segoe Fluent Icons on
//! Windows 11, Segoe MDL2 Assets on Windows 10); no icon assets are bundled.

use egui::{Color32, FontFamily, FontId};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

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
    pub const CHEVRON_LEFT: char = '\u{E76B}';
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
    pub const PLAY: char = '\u{E768}';
    pub const PAUSE: char = '\u{E769}';
    pub const STOP: char = '\u{E71A}';
    pub const VOLUME: char = '\u{E767}';
    pub const MUTE: char = '\u{E74F}';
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

/// The CJK fonts with their `y_offset` (`load_tweaked`) after Segoe UI.
/// egui centers the line box of each font (ascent, descent and line gap) on
/// the row of the first font, so fonts of other metrics sit higher or
/// lower: Yu Gothic, with a line gap of half an em, comes out high and is
/// pushed down by 0.4; YaHei and Malgun Gothic, without one, were pushed as
/// far down (#534). With these their ideographs (中国日本語) are drawn as
/// high above the baseline as Yu Gothic's, 0.26 em, in every family
/// (`align_fallbacks`) at any size and scale
/// (`the_fallback_fonts_are_drawn_as_high_in_every_family`).
const JA_FONTS: &[(&str, &str, f32)] = &[("yugothic", "YuGothM.ttc", 0.4), ("meiryo", "meiryo.ttc", 0.144)];
const ZH_FONTS: &[(&str, &str, f32)] = &[("yahei", "msyh.ttc", 0.072)];
const KO_FONTS: &[(&str, &str, f32)] = &[("malgun", "malgun.ttf", 0.073)];
/// Yu Mincho's after Segoe UI as well: 0.348 after Georgia, where it is
/// drawn (`align_fallbacks`).
const YU_MINCHO_Y_OFFSET: f32 = 0.407;

fn fonts_dir() -> PathBuf {
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_string());
    PathBuf::from(windir).join("Fonts")
}

fn load(fonts: &mut egui::FontDefinitions, name: &str, file: &str, index: u32) -> bool {
    load_tweaked(fonts, name, file, index, 0.0)
}

/// `y_offset` (fraction of the font's height, ascent - descent, at the
/// size) aligns fallback fonts whose vertical metrics differ from Segoe UI.
fn load_tweaked(fonts: &mut egui::FontDefinitions, name: &str, file: &str, index: u32, y_offset: f32) -> bool {
    let Some(mut data) = font_data(&fonts_dir().join(file)) else {
        return false;
    };
    data.index = index;
    data.tweak.y_offset_factor = y_offset;
    fonts.font_data.insert(name.to_string(), Arc::new(data));
    true
}

/// Where the baseline of a font is below the middle of its line box
/// (ascent, descent and line gap), and its height (ascent - descent), in
/// ems: the metrics ab_glyph (ttf-parser) gives egui.
fn vertical_metrics(font: &[u8], index: u32) -> Option<(f32, f32)> {
    let read = |at: usize, len: usize| font.get(at..at + len);
    let u16_at = |at: usize| read(at, 2).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let i16_at = |at: usize| read(at, 2).map(|b| i16::from_be_bytes([b[0], b[1]]));
    let u32_at = |at: usize| read(at, 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let start = if read(0, 4)? == b"ttcf" { u32_at(12 + 4 * index as usize)? } else { 0 };
    let table = |tag: &[u8]| {
        (0..usize::from(u16_at(start + 4)?))
            .map(|i| start + 12 + 16 * i)
            .find(|&record| read(record, 4) == Some(tag))
            .and_then(|record| u32_at(record + 8))
    };
    let units = f32::from(u16_at(table(b"head")? + 18).filter(|&units| units != 0)?);
    let hhea = table(b"hhea")?;
    let [ascent, descent, gap] = [4, 6, 8].map(|at| i16_at(hhea + at).unwrap_or(0));
    let os2 = |at: usize| table(b"OS/2").and_then(|os2| i16_at(os2 + at)).unwrap_or(0);
    let [typo_ascent, typo_descent, typo_gap] = [68, 70, 72].map(os2);
    // USE_TYPO_METRICS (from version 4), else hhea, with ttf-parser's
    // fallbacks for zeros.
    let (ascent, descent, gap) = if os2(0) >= 4 && os2(62) & 0x80 != 0 {
        (typo_ascent, typo_descent, typo_gap)
    } else {
        let or = |value: i16, typo: i16, windows: i16| if value != 0 { value } else if typo != 0 { typo } else { windows };
        let typo = (ascent == 0 || descent == 0) && (typo_ascent != 0 || typo_descent != 0);
        (or(ascent, typo_ascent, os2(74)), or(descent, typo_descent, os2(76).saturating_neg()), if typo { typo_gap } else { gap })
    };
    let [ascent, descent, gap] = [ascent, descent, gap].map(|v| f32::from(v) / units);
    Some(((ascent + descent - gap) / 2.0, ascent - descent))
}

/// Moves the fallback fonts of the monospace and serif families to where
/// they are after Segoe UI, the first font of the proportional family, for
/// which their `y_offset` is. egui centers the line box of each font on the
/// row of the first font, so after Consolas, whose baseline is 0.26 em
/// higher in its line box than Segoe UI's, the CJK fonts, Segoe UI Symbol
/// and egui's fonts were drawn 0.26 em lower, and 0.065 em after Georgia
/// (#534). Each is lent to egui again under another name (`name.mono`);
/// a font read into memory (not mapped) is not copied for that, and stays.
fn align_fallbacks(fonts: &mut egui::FontDefinitions) {
    let baseline = |fonts: &egui::FontDefinitions, family: &FontFamily| {
        let data = fonts.font_data.get(fonts.families.get(family)?.first()?)?;
        vertical_metrics(&data.font, data.index).map(|(baseline, _)| baseline)
    };
    let Some(segoe) = baseline(fonts, &FontFamily::Proportional) else {
        return;
    };
    for (family, suffix) in [(FontFamily::Monospace, "mono"), (serif_font(1.0).family, "serif")] {
        let Some(first) = baseline(fonts, &family).filter(|first| *first != segoe) else {
            continue;
        };
        let mut names = fonts.families[&family].clone();
        for name in names.iter_mut().skip(1) {
            let Some(data) = fonts.font_data.get(name.as_str()).filter(|data| matches!(data.font, Cow::Borrowed(_))) else {
                continue;
            };
            let Some((_, height)) = vertical_metrics(&data.font, data.index) else {
                continue;
            };
            let mut data = egui::FontData::clone(data);
            data.tweak.y_offset_factor += (first - segoe) / (height * data.tweak.scale);
            *name = format!("{name}.{suffix}");
            fonts.font_data.insert(name.clone(), Arc::new(data));
        }
        fonts.families.insert(family, names);
    }
}

/// The font file at `path` for egui, lent from a read-only mapping of the
/// file: egui copies the bytes of a font it owns for each pixels_per_point
/// in use (the 49 MB of fonts twice over with one), while it reads lent
/// ones in place, loading only the parts it reads (#527). Read into memory
/// as before when the file cannot be mapped.
fn font_data(path: &Path) -> Option<egui::FontData> {
    Some(match font_bytes(path)? {
        Cow::Borrowed(bytes) => egui::FontData::from_static(bytes),
        Cow::Owned(bytes) => egui::FontData::from_owned(bytes),
    })
}

/// The font files mapped so far. Each is mapped once and stays so: the
/// fonts are installed again (the serif ones, another language) and egui
/// keeps the bytes wherever its font definitions go.
static MAPPED_FONTS: Mutex<BTreeMap<PathBuf, &'static [u8]>> = Mutex::new(BTreeMap::new());

fn font_bytes(path: &Path) -> Option<Cow<'static, [u8]>> {
    let mut mapped = MAPPED_FONTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some(&bytes) = mapped.get(path) {
        return Some(Cow::Borrowed(bytes));
    }
    if let Some(file) = MappedFile::open(path) {
        // Never unmapped or closed, for the bytes to last as long as the process.
        let bytes = Box::leak(Box::new(file)).bytes();
        mapped.insert(path.to_path_buf(), bytes);
        return Some(Cow::Borrowed(bytes));
    }
    drop(mapped);
    std::fs::read(path).ok().map(Cow::Owned)
}

/// A file mapped read-only. The file stays open without sharing write
/// access, so nothing can write to it or cut it short while it is mapped
/// and the bytes stay as they were; it can still be renamed or deleted.
/// A file someone has open for writing is not mapped.
struct MappedFile {
    file: windows_sys::Win32::Foundation::HANDLE,
    view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    len: usize,
}

impl MappedFile {
    fn open(path: &Path) -> Option<Self> {
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, GetFileSizeEx, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_DELETE, FILE_SHARE_READ, OPEN_EXISTING};
        use windows_sys::Win32::System::Memory::{CreateFileMappingW, MapViewOfFile, FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READONLY};
        let name = crate::win::wide(path);
        let file = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ, FILE_SHARE_READ | FILE_SHARE_DELETE, std::ptr::null(), OPEN_EXISTING, FILE_ATTRIBUTE_NORMAL, std::ptr::null_mut()) };
        if file == INVALID_HANDLE_VALUE {
            return None;
        }
        let mut size = 0i64;
        let len = if unsafe { GetFileSizeEx(file, &mut size) } != 0 { usize::try_from(size).unwrap_or(0) } else { 0 };
        // An empty file cannot be mapped.
        let mapping = if len > 0 { unsafe { CreateFileMappingW(file, std::ptr::null(), PAGE_READONLY, 0, 0, std::ptr::null()) } } else { std::ptr::null_mut() };
        let view = if mapping.is_null() {
            MEMORY_MAPPED_VIEW_ADDRESS { Value: std::ptr::null_mut() }
        } else {
            // The view keeps the mapping.
            let view = unsafe { MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 0) };
            unsafe { CloseHandle(mapping) };
            view
        };
        if view.Value.is_null() {
            unsafe { CloseHandle(file) };
            return None;
        }
        Some(Self { file, view, len })
    }

    fn bytes(&self) -> &[u8] {
        // The view spans the whole file, `len` bytes, until `self` is
        // dropped, and nothing can change them meanwhile.
        unsafe { std::slice::from_raw_parts(self.view.Value as *const u8, self.len) }
    }
}

impl Drop for MappedFile {
    fn drop(&mut self) {
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::Memory::UnmapViewOfFile;
        unsafe {
            UnmapViewOfFile(self.view);
            CloseHandle(self.file);
        }
    }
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
    let mut fonts = font_definitions(lang, serif);
    align_fallbacks(&mut fonts);
    ctx.set_fonts(fonts);
}

/// The fonts of `install_fonts` before `align_fallbacks`: each fallback
/// with its offset after Segoe UI.
fn font_definitions(lang: &str, serif: bool) -> egui::FontDefinitions {
    let mut fonts = egui::FontDefinitions::default();
    let mut proportional: Vec<String> = Vec::new();
    let mut mono: Vec<String> = Vec::new();

    if load(&mut fonts, "segoe", "segoeui.ttf", 0) {
        proportional.push("segoe".into());
    }
    if load(&mut fonts, "consolas", "consola.ttf", 0) {
        mono.push("consolas".into());
    }

    let groups: Vec<&[(&str, &str, f32)]> = match lang.split('-').next().unwrap_or("") {
        "zh" => vec![ZH_FONTS, JA_FONTS, KO_FONTS],
        "ko" => vec![KO_FONTS, JA_FONTS, ZH_FONTS],
        _ => vec![JA_FONTS, ZH_FONTS, KO_FONTS],
    };
    for group in groups {
        for (name, file, y_offset) in group {
            if load_tweaked(&mut fonts, name, file, 0, *y_offset) {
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
        if load_tweaked(&mut fonts, "yumincho", "yumin.ttf", 0, YU_MINCHO_Y_OFFSET) {
            serif_family.push("yumincho".into());
        }
    }
    serif_family.extend(fonts.families.get(&FontFamily::Proportional).cloned().unwrap_or_default());
    fonts.families.insert(FontFamily::Name("serif".into()), serif_family);
    fonts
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

    /// The fonts egui uses now, by name: borrowed or not, and where.
    fn installed(ctx: &egui::Context) -> BTreeMap<String, (bool, usize)> {
        let _ = ctx.run(Default::default(), |_| {});
        let defs = ctx.fonts(|f| f.lock().fonts.definitions().clone());
        defs.font_data.iter().map(|(name, data)| (name.clone(), (matches!(data.font, Cow::Borrowed(_)), data.font.as_ptr() as usize))).collect()
    }

    /// Whether one of `files` is in the fonts folder. Said when none is, as
    /// the checks of that font are then skipped: the fonts of a Windows
    /// install vary (the release build is tested on another edition).
    fn font_present(files: &[&str]) -> bool {
        let present = files.iter().any(|f| fonts_dir().join(f).exists());
        if !present {
            eprintln!("skipped: none of {files:?} in {}", fonts_dir().display());
        }
        present
    }

    #[test]
    fn the_fonts_are_lent_to_egui_not_copied_for_each_scale() {
        // egui copies the bytes of an owned font for each pixels_per_point
        // (#527): 2 copies of the 49 MB of fonts with one scale.
        let ctx = egui::Context::default();
        install_fonts(&ctx, "ja", false);
        let first = installed(&ctx);
        for (name, files) in [("segoe", &["segoeui.ttf"][..]), ("icons", &["SegoeIcons.ttf", "segmdl2.ttf"])] {
            if font_present(files) {
                assert!(first.contains_key(name), "{name}: {first:?}");
            }
        }
        for (name, (borrowed, _)) in &first {
            assert!(borrowed, "{name} is owned, copied by egui");
        }
        // The serif fonts loaded for Markdown, and the fonts again for other
        // languages: the same bytes, without more files mapped.
        install_fonts(&ctx, "ja", true);
        let serif = installed(&ctx);
        // Of the files install_fonts reads, as other tests map their own.
        let files: Vec<PathBuf> = ["segoeui.ttf", "consola.ttf", "seguisym.ttf", "SegoeIcons.ttf", "segmdl2.ttf", "georgia.ttf", "yumin.ttf"]
            .into_iter()
            .chain(JA_FONTS.iter().chain(ZH_FONTS).chain(KO_FONTS).map(|(_, file, _)| *file))
            .map(|file| fonts_dir().join(file))
            .collect();
        let mapped = || MAPPED_FONTS.lock().unwrap().keys().filter(|path| files.contains(path)).count();
        let before = mapped();
        for lang in ["zh", "ko", "ja"] {
            install_fonts(&ctx, lang, true);
            assert_eq!(installed(&ctx), serif, "{lang}");
        }
        assert_eq!(mapped(), before);
        if font_present(&["georgia.ttf"]) {
            assert!(serif.contains_key("georgia"), "{serif:?}");
        }
        for (name, (borrowed, at)) in &serif {
            assert!(borrowed, "{name} is owned, copied by egui");
            if let Some((_, before)) = first.get(name) {
                assert_eq!(at, before, "{name} mapped again");
            }
        }
    }

    #[test]
    fn the_mapped_fonts_are_the_files_and_draw_every_script() {
        let ctx = egui::Context::default();
        install_fonts(&ctx, "ja", true);
        let _ = ctx.run(Default::default(), |_| {});
        let files = ["segoeui.ttf", "consola.ttf", "YuGothM.ttc", "msyh.ttc", "malgun.ttf", "seguisym.ttf", "SegoeIcons.ttf", "georgia.ttf", "yumin.ttf"];
        for file in files {
            if !font_present(&[file]) {
                continue;
            }
            let path = fonts_dir().join(file);
            let read = std::fs::read(&path).unwrap();
            let mapped = font_bytes(&path).unwrap();
            assert!(matches!(mapped, Cow::Borrowed(_)), "{file}");
            assert!(*mapped == read[..], "{file}");
        }
        // Each sample, where its font is there: in Korean, Simplified
        // Chinese (not in Japanese fonts), Japanese, symbols and icons.
        let samples = [
            ("malgun.ttf", FontId::proportional(12.0), "한글 파일 이름"),
            ("msyh.ttc", FontId::proportional(12.0), "简体中文们这个说话"),
            ("YuGothM.ttc", mono_font(12.0), "日本語のファイル名"),
            ("seguisym.ttf", FontId::proportional(12.0), "⧸★♪✓⇒∞"),
            ("SegoeIcons.ttf", icon_font(16.0), "\u{E713}\u{E8B7}\u{E721}"),
            ("yumin.ttf", serif_font(14.0), "吾輩は猫である"),
            ("georgia.ttf", serif_font(14.0), "The quick brown fox"),
        ];
        for (file, font, text) in samples {
            if font_present(&[file]) {
                assert!(ctx.fonts(|f| f.has_glyphs(&font, text)), "{text} in {font:?}");
            }
        }
    }

    /// How high each character of `text` is drawn in `font`: the middle of
    /// its ink as epaint paints it (rows of its glyph in the font atlas,
    /// weighed by coverage), in ems above the baseline of an H laid out
    /// before it in the first font of the family.
    fn heights(fonts: &egui::epaint::text::Fonts, font: &FontId, text: &str) -> Vec<(char, f32)> {
        let galley = fonts.layout_no_wrap(format!("H{text}"), font.clone(), Color32::WHITE);
        let atlas = fonts.texture_atlas();
        let atlas = atlas.lock();
        let image = atlas.image();
        let ppp = fonts.pixels_per_point();
        let glyphs = &galley.rows[0].glyphs;
        let baseline = glyphs[0].pos.y;
        glyphs[1..]
            .iter()
            .map(|g| {
                let uv = g.uv_rect;
                let (mut rows, mut ink) = (0.0, 0.0);
                for y in uv.min[1]..uv.max[1] {
                    for x in uv.min[0]..uv.max[0] {
                        let coverage = image.pixels[usize::from(y) * image.size[0] + usize::from(x)];
                        rows += coverage * (f32::from(y - uv.min[1]) + 0.5);
                        ink += coverage;
                    }
                }
                // The glyph is painted from its top rounded to a pixel.
                let top = ((g.pos.y + uv.offset.y) * ppp).round() / ppp;
                (g.chr, (baseline - top - rows / ink / ppp) / font.size)
            })
            .collect()
    }

    fn mean(heights: &[(char, f32)]) -> f32 {
        heights.iter().map(|(_, y)| y).sum::<f32>() / heights.len() as f32
    }

    #[test]
    fn the_fallback_fonts_are_drawn_as_high_in_every_family() {
        // Each CJK font had Yu Gothic's offset (#534): after Segoe UI,
        // YaHei and Malgun Gothic were drawn 0.43 em lower than Yu Gothic;
        // after Consolas (the inspector) every fallback 0.26 em lower than
        // after Segoe UI, and after Georgia (serif Markdown) 0.065 em.
        let files = ["segoeui.ttf", "consola.ttf", "georgia.ttf", "YuGothM.ttc", "msyh.ttc", "malgun.ttf", "seguisym.ttf"];
        if !files.iter().all(|f| font_present(&[f])) {
            return;
        }
        let aligned = |mut fonts: egui::FontDefinitions| {
            align_fallbacks(&mut fonts);
            fonts
        };
        // The characters below in Yu Gothic (or Yu Mincho), in YaHei and
        // in Malgun Gothic (but 国), each first in its language.
        let mut langs: Vec<_> = ["ja", "zh", "ko"].map(|lang| (lang, aligned(font_definitions(lang, true)))).into();
        // And in serif in Yu Gothic, as on a Windows without Yu Mincho.
        let mut no_mincho = font_definitions("ja", true);
        for family in no_mincho.families.values_mut() {
            family.retain(|f| f != "yumincho");
        }
        langs.push(("ja without Yu Mincho", aligned(no_mincho.clone())));
        // And in Meiryo, in place of Yu Gothic as well: read, not mapped, so
        // that the files mapped stay those of install_fonts
        // (`the_fonts_are_lent_to_egui_not_copied_for_each_scale`).
        if font_present(&["meiryo.ttc"]) {
            let [_, (meiryo, file, y_offset)] = JA_FONTS else { unreachable!() };
            let mut fonts = no_mincho;
            let bytes = std::fs::read(fonts_dir().join(file)).unwrap();
            let mut data = egui::FontData::from_static(Box::leak(bytes.into_boxed_slice()));
            data.tweak.y_offset_factor = *y_offset;
            fonts.font_data.insert(meiryo.to_string(), Arc::new(data));
            for family in fonts.families.values_mut() {
                family.iter_mut().filter(|f| *f == "yugothic").for_each(|f| *f = meiryo.to_string());
            }
            langs.push(("ja with Meiryo", aligned(fonts)));
        }
        let shared = "中国日本語";
        // By the same font as in the proportional family: symbols in Segoe
        // UI Symbol, egui's emoji-icon-font and Noto Emoji; ★ in the CJK
        // font (not in serif, where it is Yu Mincho's); Latin that Georgia
        // lacks, in Segoe UI after it.
        let same = |family: &FontFamily| match family {
            FontFamily::Proportional => "",
            FontFamily::Monospace => "⧸⏻⚙♔❤📁★",
            FontFamily::Name(_) => "⧸⏻⚙♔❤📁ƠƯ",
        };
        let mut apart = Vec::new();
        for ppp in [1.0, 1.25, 1.5, 2.0] {
            // The smallest, default and largest font sizes, 7, 10 and 20pt,
            // and, at one scale, one where the pixels hardly round.
            let mut sizes = vec![7.0 * 96.0 / 72.0, 10.0 * 96.0 / 72.0, 20.0 * 96.0 / 72.0];
            if ppp == 1.0 {
                sizes.push(400.0);
            }
            // Japanese in the UI, where it was before #534.
            let japanese: Vec<_> = {
                let fonts = egui::epaint::text::Fonts::new(ppp, 8192, langs[0].1.clone());
                sizes.iter().map(|px| heights(&fonts, &FontId::proportional(*px), shared)).collect()
            };
            // One language at a time, for the memory of the atlas.
            for (lang, defs) in &langs {
                let fonts = egui::epaint::text::Fonts::new(ppp, 8192, defs.clone());
                for (&px, japanese) in sizes.iter().zip(&japanese) {
                    // The designs differ by 0.03 em; egui rounds the baseline
                    // and the offset of each font to pixels on its own, and
                    // the H of each family: 3 pixels at most.
                    let close = |a: f32, b: f32| (a - b).abs() <= 0.03 + 3.0 / (ppp * px);
                    assert!(close(mean(japanese), 0.26), "{:.3} em at {px}px, {ppp}", mean(japanese));
                    let proportional = heights(&fonts, &FontId::proportional(px), "⧸⏻⚙♔❤📁★ƠƯ");
                    for font in [FontId::proportional(px), mono_font(px), serif_font(px)] {
                        let at = format!("in {lang} {:?} {px:.1}px at {ppp}", font.family);
                        for ((c, y), (_, want)) in heights(&fonts, &font, shared).iter().zip(japanese) {
                            if !close(*y, *want) {
                                apart.push(format!("{c} {at}: {y:.3} em, in Japanese {want:.3}"));
                            }
                        }
                        for text in ["们话这说", "한국글"] {
                            let y = mean(&heights(&fonts, &font, text));
                            if !close(y, mean(japanese)) {
                                apart.push(format!("{text} {at}: {y:.3} em, Japanese {:.3}", mean(japanese)));
                            }
                        }
                        for (c, y) in heights(&fonts, &font, same(&font.family)) {
                            let want = proportional.iter().find(|(p, _)| *p == c).map_or(f32::NAN, |(_, want)| *want);
                            if !close(y, want) {
                                apart.push(format!("{c} {at}: {y:.3} em, proportional {want:.3}"));
                            }
                        }
                    }
                }
            }
        }
        assert!(apart.is_empty(), "{} apart:\n{}", apart.len(), apart.join("\n"));
    }

    /// A new, empty folder of the test's own, removed when dropped.
    struct TestDir(PathBuf);

    impl TestDir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("filer_font_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_font_that_cannot_be_mapped_is_read_as_before() {
        let dir = TestDir::new("held");
        let path = dir.0.join("held.ttf");
        // Segoe UI, to be drawn with; other bytes where it is not there.
        let segoe = font_present(&["segoeui.ttf"]);
        let font = if segoe { std::fs::read(fonts_dir().join("segoeui.ttf")).unwrap() } else { b"not a font".to_vec() };
        std::fs::write(&path, &font).unwrap();
        // Open for writing elsewhere, so that its bytes could change.
        let writer = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
        assert!(MappedFile::open(&path).is_none());
        let data = font_data(&path).unwrap();
        assert!(matches!(data.font, Cow::Owned(_)));
        assert!(*data.font == font[..]);
        assert!(!MAPPED_FONTS.lock().unwrap().contains_key(&path));
        if segoe {
            let ctx = egui::Context::default();
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert("held".into(), Arc::new(data));
            fonts.families.insert(FontFamily::Name("held".into()), vec!["held".into()]);
            ctx.set_fonts(fonts);
            let _ = ctx.run(Default::default(), |_| {});
            assert!(ctx.fonts(|f| f.has_glyphs(&FontId::new(12.0, FontFamily::Name("held".into())), "Segoe UI")));
        }
        drop(writer);
        // An empty file cannot be mapped either.
        let empty = dir.0.join("empty.ttf");
        std::fs::write(&empty, b"").unwrap();
        assert!(matches!(font_bytes(&empty), Some(Cow::Owned(v)) if v.is_empty()));
        assert!(font_bytes(&dir.0.join("missing.ttf")).is_none());
    }

    #[test]
    fn a_mapped_file_cannot_be_written_until_unmapped() {
        let dir = TestDir::new("mapped");
        let path = dir.0.join("a.bin");
        std::fs::write(&path, [1u8, 2, 3, 4, 5, 6, 7, 8]).unwrap();
        let mapped = MappedFile::open(&path).unwrap();
        assert_eq!(mapped.bytes(), [1, 2, 3, 4, 5, 6, 7, 8]);
        const ERROR_SHARING_VIOLATION: i32 = 32;
        let refused = std::fs::OpenOptions::new().write(true).open(&path).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(ERROR_SHARING_VIOLATION));
        // Still free to be renamed.
        let moved = dir.0.join("b.bin");
        std::fs::rename(&path, &moved).unwrap();
        assert_eq!(mapped.bytes(), [1, 2, 3, 4, 5, 6, 7, 8]);
        drop(mapped);
        std::fs::OpenOptions::new().write(true).open(&moved).unwrap();
    }
}
