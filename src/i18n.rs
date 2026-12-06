//! Lightweight localization layer.
//!
//! Catalogs are flat JSON objects (`"key": "translated text"`). Built-in
//! catalogs are embedded at compile time; additional catalogs can be dropped
//! into `<config dir>/locales/<code>.json` to add a language or override
//! strings without rebuilding. Missing keys fall back to English, then to the
//! key itself.

use std::collections::HashMap;
use std::fmt::Display;
use std::path::PathBuf;
use std::sync::RwLock;

const BUILTIN: &[(&str, &str)] = &[
    ("ja", include_str!("../locales/ja.json")),
    ("en", include_str!("../locales/en.json")),
];

struct Catalog {
    code: String,
    name: String,
    strings: HashMap<String, String>,
}

struct State {
    catalogs: Vec<Catalog>,
    current: usize,
    fallback: usize,
}

static STATE: RwLock<Option<State>> = RwLock::new(None);

fn parse(code: &str, text: &str) -> Option<Catalog> {
    let strings: HashMap<String, String> = serde_json::from_str(text).ok()?;
    let name = strings
        .get("_language_name")
        .cloned()
        .unwrap_or_else(|| code.to_string());
    Some(Catalog {
        code: code.to_string(),
        name,
        strings,
    })
}

/// Loads built-in catalogs plus any user catalogs found in `extra_dir`.
pub fn init(extra_dir: Option<PathBuf>) {
    let mut catalogs: Vec<Catalog> = BUILTIN
        .iter()
        .filter_map(|(code, text)| parse(code, text))
        .collect();

    if let Some(dir) = extra_dir {
        if let Ok(read) = std::fs::read_dir(dir) {
            for entry in read.flatten() {
                let path = entry.path();
                if path.extension().and_then(|e| e.to_str()) != Some("json") {
                    continue;
                }
                let Some(code) = path.file_stem().map(|s| s.to_string_lossy().into_owned()) else {
                    continue;
                };
                let Ok(text) = std::fs::read_to_string(&path) else {
                    continue;
                };
                let Some(cat) = parse(&code, text.trim_start_matches('\u{feff}')) else {
                    continue;
                };
                if let Some(existing) = catalogs
                    .iter_mut()
                    .find(|c| c.code.eq_ignore_ascii_case(&code))
                {
                    existing.strings.extend(cat.strings);
                    if let Some(n) = existing.strings.get("_language_name") {
                        existing.name = n.clone();
                    }
                } else {
                    catalogs.push(cat);
                }
            }
        }
    }

    let fallback = catalogs.iter().position(|c| c.code == "en").unwrap_or(0);
    *STATE.write().unwrap() = Some(State {
        catalogs,
        current: fallback,
        fallback,
    });
}

/// `(code, display name)` of every available language.
pub fn languages() -> Vec<(String, String)> {
    let guard = STATE.read().unwrap();
    guard
        .as_ref()
        .map(|s| {
            s.catalogs
                .iter()
                .map(|c| (c.code.clone(), c.name.clone()))
                .collect()
        })
        .unwrap_or_default()
}

fn find(state: &State, code: &str) -> Option<usize> {
    let code = code.replace('_', "-");
    if let Some(i) = state
        .catalogs
        .iter()
        .position(|c| c.code.eq_ignore_ascii_case(&code))
    {
        return Some(i);
    }
    let primary = code.split('-').next().unwrap_or("");
    state.catalogs.iter().position(|c| {
        c.code
            .split('-')
            .next()
            .is_some_and(|p| p.eq_ignore_ascii_case(primary))
    })
}

/// Code of the language the OS is configured for, if we have a catalog for it.
pub fn system_language() -> Option<String> {
    let locale = sys_locale::get_locale()?;
    let guard = STATE.read().unwrap();
    let state = guard.as_ref()?;
    find(state, &locale).map(|i| state.catalogs[i].code.clone())
}

/// `pref` is a language code or `"auto"` to follow the OS.
pub fn set_language(pref: &str) {
    let code = if pref == "auto" {
        system_language().unwrap_or_else(|| "en".to_string())
    } else {
        pref.to_string()
    };
    let mut guard = STATE.write().unwrap();
    if let Some(state) = guard.as_mut() {
        state.current = find(state, &code).unwrap_or(state.fallback);
    }
}

pub fn current() -> String {
    let guard = STATE.read().unwrap();
    guard
        .as_ref()
        .map(|s| s.catalogs[s.current].code.clone())
        .unwrap_or_else(|| "en".to_string())
}

pub fn tr(key: &str) -> String {
    let guard = STATE.read().unwrap();
    if let Some(state) = guard.as_ref() {
        if let Some(s) = state.catalogs[state.current].strings.get(key) {
            return s.clone();
        }
        if let Some(s) = state.catalogs[state.fallback].strings.get(key) {
            return s.clone();
        }
    }
    key.to_string()
}

/// Translates `key` and substitutes `{name}` placeholders.
pub fn trf(key: &str, args: &[(&str, &dyn Display)]) -> String {
    let mut s = tr(key);
    for (name, value) in args {
        s = s.replace(&format!("{{{name}}}"), &value.to_string());
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn keys(text: &str) -> BTreeSet<String> {
        let map: HashMap<String, String> = serde_json::from_str(text).expect("valid JSON");
        map.into_keys().collect()
    }

    #[test]
    fn all_builtin_catalogs_have_the_same_keys() {
        let reference = keys(include_str!("../locales/en.json"));
        for (code, text) in BUILTIN {
            let k = keys(text);
            let missing: Vec<_> = reference.difference(&k).collect();
            let extra: Vec<_> = k.difference(&reference).collect();
            assert!(missing.is_empty(), "{code} is missing {missing:?}");
            assert!(extra.is_empty(), "{code} has unknown keys {extra:?}");
        }
    }

    #[test]
    fn every_key_used_in_source_is_defined() {
        let reference = keys(include_str!("../locales/en.json"));
        let mut sources = Vec::new();
        let mut dirs = vec![PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")];
        while let Some(dir) = dirs.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    dirs.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    sources.push(std::fs::read_to_string(&path).expect("read source"));
                }
            }
        }
        assert!(sources.len() > 40, "only {} source files found", sources.len());
        let prefixes: BTreeSet<String> = reference
            .iter()
            .filter_map(|k| k.split_once('.').map(|(p, _)| format!("{p}.")))
            .collect();
        let not_keys = ["cmd.exe"];
        let mut missing = BTreeSet::new();
        for src in &sources {
            for part in src.split('"') {
                let is_key = prefixes.iter().any(|p| part.starts_with(p.as_str()))
                    && !not_keys.contains(&part)
                    && part.len() > 4
                    && part.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '.' || c == '_');
                if is_key && !reference.contains(part) {
                    missing.insert(part.to_string());
                }
            }
        }
        for src in &sources {
            for call in ["tr(\"", "trf(\""] {
                for (at, _) in src.match_indices(call) {
                    let before = src[..at].chars().next_back();
                    if before.is_some_and(|c| c.is_ascii_alphanumeric() || c == '_') {
                        continue;
                    }
                    let rest = &src[at + call.len()..];
                    let key = &rest[..rest.find('"').expect("closing quote")];
                    if key != "no.such.key" && !reference.contains(key) {
                        missing.insert(key.to_string());
                    }
                }
            }
        }
        for info in crate::commands::ALL {
            for k in [format!("cmd.{}", info.id), format!("cmd.{}.desc", info.id)] {
                if !reference.contains(&k) {
                    missing.insert(k);
                }
            }
        }
        for cat in crate::commands::Cat::ALL {
            if !reference.contains(cat.key()) {
                missing.insert(cat.key().to_string());
            }
        }
        for wd in 0..7 {
            let k = format!("weekday.{wd}");
            if !reference.contains(&k) {
                missing.insert(k);
            }
        }
        assert!(missing.is_empty(), "undefined keys: {missing:?}");
    }

    #[test]
    fn language_switching_and_fallback() {
        let _guard = crate::test_lock();
        init(None);
        set_language("ja");
        assert_eq!(current(), "ja");
        assert_eq!(tr("cmd.copy"), "コピー");
        assert_eq!(trf("status.items", &[("count", &3)]), "3 個の項目");
        set_language("ja-JP");
        assert_eq!(current(), "ja");
        set_language("xx");
        assert_eq!(current(), "en");
        assert_eq!(tr("no.such.key"), "no.such.key");
    }
}
