//! Color schemes: the built-in ones plus user files.
//!
//! Like the language catalogs, `<config dir>/themes/<id>.json` adds a scheme
//! (or overrides the colors of a built-in one with the same id) without
//! rebuilding. A file is a flat JSON object: `_name` (shown in the settings;
//! `_name_<language code>` for one language), `_base` (the built-in scheme it starts from, which also decides dark or
//! light) and any of the palette colors as `#RRGGBB` or `#RRGGBBAA`.

use crate::i18n::tr;
use crate::theme::Palette;
use egui::Color32;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::RwLock;

pub const DEFAULT: &str = "Dark";

/// The example written when the themes folder is created; every key in it.
pub const SAMPLE_FILE: &str = "sepia.json";

const SAMPLE: &str = r##"{
  "_name": "Sepia",
  "_name_ja": "セピア",
  "_base": "LightSoft",
  "bg": "#F4ECD8",
  "chrome": "#E6DCC3",
  "alt_row": "#EDE4CD",
  "accent": "#A0522D",
  "text": "#433422",
  "text_dim": "#8A7558",
  "section": "#6B5A42",
  "icon_disabled": "#BFB096",
  "control": "#D6C8A8",
  "hover": "#E0D3B5",
  "border": "#D2C4A5",
  "danger": "#C0392B",
  "popup": "#F8F1E0",
  "highlight": "#8B4513"
}
"##;

#[derive(Clone)]
struct Scheme {
    id: String,
    /// Shown name; `None` for a built-in one, named through the catalogs.
    name: Option<String>,
    /// `_name_<language code>`, by lowercase code.
    names: HashMap<String, String>,
    dark: bool,
    soft: bool,
    palette: Palette,
}

static SCHEMES: RwLock<Option<Vec<Scheme>>> = RwLock::new(None);

fn builtin() -> Vec<Scheme> {
    let b = |id: &str, dark: bool, soft: bool, palette: Palette| Scheme {
        id: id.to_string(),
        name: None,
        names: HashMap::new(),
        dark,
        soft,
        palette,
    };
    vec![
        b("Dark", true, false, Palette::dark()),
        b("DarkSoft", true, true, Palette::dark_soft()),
        b("Light", false, false, Palette::light()),
        b("LightSoft", false, true, Palette::light_soft()),
    ]
}

fn builtin_key(id: &str) -> Option<&'static str> {
    Some(match id {
        "Dark" => "scheme.dark",
        "DarkSoft" => "scheme.dark_soft",
        "Light" => "scheme.light",
        "LightSoft" => "scheme.light_soft",
        _ => return None,
    })
}

fn field_mut<'a>(p: &'a mut Palette, key: &str) -> Option<&'a mut Color32> {
    Some(match key {
        "bg" => &mut p.bg,
        "chrome" => &mut p.chrome,
        "alt_row" => &mut p.alt_row,
        "accent" => &mut p.accent,
        "text" => &mut p.text,
        "text_dim" => &mut p.text_dim,
        "section" => &mut p.section,
        "icon_disabled" => &mut p.icon_disabled,
        "control" => &mut p.control,
        "hover" => &mut p.hover,
        "border" => &mut p.border,
        "danger" => &mut p.danger,
        "popup" => &mut p.popup,
        "highlight" => &mut p.highlight,
        _ => return None,
    })
}

/// `#RRGGBB` or `#RRGGBBAA` (the `#` is optional).
pub fn parse_color(s: &str) -> Option<Color32> {
    let h = s.trim().trim_start_matches('#');
    if (h.len() != 6 && h.len() != 8) || h.chars().any(|c| c.is_ascii_hexdigit() == false) {
        return None;
    }
    let byte = |i: usize| u8::from_str_radix(&h[i..i + 2], 16).ok();
    let (r, g, b) = (byte(0)?, byte(2)?, byte(4)?);
    let a = if h.len() == 8 { byte(6)? } else { 255 };
    // Premultiplied in gamma space, as egui blends.
    Some(Color32::from_rgb(r, g, b).gamma_multiply(a as f32 / 255.0))
}

/// Applies one scheme file to `list`: overrides a scheme with the same id or
/// adds a new one.
fn apply_file(list: &mut Vec<Scheme>, id: &str, text: &str) -> bool {
    let Ok(map) = serde_json::from_str::<HashMap<String, serde_json::Value>>(text) else {
        return false;
    };
    let get = |k: &str| map.get(k).and_then(|v| v.as_str()).map(str::to_string);
    let idx = match list.iter().position(|s| s.id.eq_ignore_ascii_case(id)) {
        Some(i) => i,
        None => {
            let base = get("_base")
                .and_then(|b| list.iter().find(|s| builtin_key(&s.id).is_some() && s.id.eq_ignore_ascii_case(&b)).cloned())
                .unwrap_or_else(|| builtin().swap_remove(0));
            list.push(Scheme {
                id: id.to_string(),
                name: None,
                names: HashMap::new(),
                ..base
            });
            list.len() - 1
        }
    };
    let s = &mut list[idx];
    if let Some(n) = get("_name") {
        s.name = Some(n);
    } else if builtin_key(&s.id).is_none() && s.name.is_none() {
        s.name = Some(id.to_string());
    }
    for (k, v) in &map {
        if let (Some(lang), Some(n)) = (k.strip_prefix("_name_"), v.as_str()) {
            s.names.insert(lang.to_ascii_lowercase(), n.to_string());
        }
    }
    for (k, v) in &map {
        if let (Some(slot), Some(c)) = (field_mut(&mut s.palette, k), v.as_str().and_then(parse_color)) {
            *slot = c;
        }
    }
    true
}

fn json_files(dir: &Path) -> Vec<PathBuf> {
    let Ok(read) = std::fs::read_dir(dir) else { return Vec::new() };
    let mut files: Vec<PathBuf> = read
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("json")))
        .collect();
    files.sort();
    files
}

fn load(dir: Option<&Path>) -> Vec<Scheme> {
    let mut list = builtin();
    let Some(dir) = dir else { return list };
    for path in json_files(dir) {
        let Some(id) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
            continue;
        };
        if let Ok(text) = std::fs::read_to_string(&path) {
            apply_file(&mut list, &id, text.trim_start_matches('\u{feff}'));
        }
    }
    list
}

/// Loads the built-in schemes plus the files in `dir`.
pub fn init(dir: Option<PathBuf>) {
    *SCHEMES.write().unwrap() = Some(load(dir.as_deref()));
}

fn with<R>(f: impl FnOnce(&[Scheme]) -> R) -> R {
    let guard = SCHEMES.read().unwrap();
    match guard.as_ref() {
        Some(list) => f(list),
        None => f(&builtin()),
    }
}

fn name_of(s: &Scheme) -> String {
    let lang = crate::i18n::current().to_ascii_lowercase();
    let primary = lang.split('-').next().unwrap_or("").to_string();
    if let Some(n) = s.names.get(&lang).or_else(|| s.names.get(&primary)) {
        return n.clone();
    }
    match (&s.name, builtin_key(&s.id)) {
        (Some(n), _) => n.clone(),
        (None, Some(k)) => tr(k),
        (None, None) => s.id.clone(),
    }
}

/// `(id, shown name, background)` of every scheme, built-in ones first.
pub fn list() -> Vec<(String, String, Color32)> {
    with(|l| l.iter().map(|s| (s.id.clone(), name_of(s), s.palette.bg)).collect())
}

pub fn display_name(id: &str) -> String {
    with(|l| l.iter().find(|s| s.id.eq_ignore_ascii_case(id)).map(name_of)).unwrap_or_else(|| id.to_string())
}

/// The scheme to use for the chosen `id`: `(id, palette, dark)`. With
/// `system_dark`, a scheme on the other side is replaced by the built-in one
/// of the same softness on the system's side.
pub fn resolve(id: &str, system_dark: Option<bool>) -> (String, Palette, bool) {
    with(|l| {
        let chosen = l.iter().find(|s| s.id.eq_ignore_ascii_case(id)).unwrap_or(&l[0]);
        let s = match system_dark {
            Some(d) if d != chosen.dark => {
                let target = match (d, chosen.soft) {
                    (true, false) => "Dark",
                    (true, true) => "DarkSoft",
                    (false, false) => "Light",
                    (false, true) => "LightSoft",
                };
                l.iter().find(|s| s.id == target).unwrap_or(chosen)
            }
            _ => chosen,
        };
        (s.id.clone(), s.palette, s.dark)
    })
}

/// Creates the themes folder, puts the example in it when it holds no scheme
/// file, and reloads the schemes so that files added since start-up are
/// listed.
pub fn prepare_folder(dir: &Path) {
    if std::fs::create_dir_all(dir).is_ok() && json_files(dir).is_empty() {
        let _ = std::fs::write(dir.join(SAMPLE_FILE), SAMPLE);
    }
    init(Some(dir.to_path_buf()));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_colors() {
        assert_eq!(parse_color("#102030"), Some(Color32::from_rgb(0x10, 0x20, 0x30)));
        assert_eq!(parse_color("10203080"), Some(Color32::from_rgb(0x10, 0x20, 0x30).gamma_multiply(128.0 / 255.0)));
        assert_eq!(parse_color("#12345"), None);
        assert_eq!(parse_color("#GG0000"), None);
    }

    #[test]
    fn user_file_adds_a_scheme_from_its_base() {
        let mut l = builtin();
        assert!(apply_file(&mut l, "mine", r##"{"_name": "Mine", "_base": "light", "bg": "#123456"}"##));
        let s = l.iter().find(|s| s.id == "mine").unwrap();
        assert_eq!(s.name.as_deref(), Some("Mine"));
        assert!(s.dark == false);
        assert_eq!(s.palette.bg, Color32::from_rgb(0x12, 0x34, 0x56));
        assert_eq!(s.palette.text, Palette::light().text);
    }

    #[test]
    fn user_file_overrides_a_builtin_scheme() {
        let mut l = builtin();
        assert!(apply_file(&mut l, "dark", r##"{"text": "#FFFFFF"}"##));
        assert_eq!(l.len(), 4);
        assert_eq!(l[0].palette.text, Color32::WHITE);
        assert!(l[0].name.is_none());
    }

    #[test]
    fn broken_file_is_ignored() {
        let mut l = builtin();
        assert!(apply_file(&mut l, "x", "{ not json") == false);
        assert_eq!(l.len(), 4);
    }

    #[test]
    fn sample_sets_every_color() {
        let map: HashMap<String, String> = serde_json::from_str(SAMPLE).unwrap();
        let mut p = Palette::dark();
        let colors = map.iter().filter(|(k, _)| k.starts_with('_') == false).collect::<Vec<_>>();
        assert_eq!(colors.len(), 14);
        for (k, v) in colors {
            assert!(field_mut(&mut p, k).is_some(), "{k}");
            assert!(parse_color(v).is_some(), "{v}");
        }
        let mut l = builtin();
        assert!(apply_file(&mut l, "sepia", SAMPLE));
        let s = l.iter().find(|s| s.id == "sepia").unwrap();
        assert_eq!((s.dark, s.soft, s.palette.bg), (false, true, Color32::from_rgb(0xF4, 0xEC, 0xD8)));
        assert_eq!((s.name.as_deref(), s.names.get("ja").map(String::as_str)), (Some("Sepia"), Some("セピア")));
    }

    #[test]
    fn following_the_system_keeps_the_softness() {
        let (id, _, dark) = resolve("LightSoft", Some(true));
        assert_eq!((id.as_str(), dark), ("DarkSoft", true));
        let (id, _, _) = resolve("Dark", Some(true));
        assert_eq!(id, "Dark");
        let (id, _, _) = resolve("nonexistent", None);
        assert_eq!(id, "Dark");
    }
}
