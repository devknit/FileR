//! The view settings of folders: how each folder was last shown (sort,
//! folders first, view and zoom, columns) is remembered for it; folders not
//! shown differently from the default view use the default one. (Views saved
//! for a folder and its subfolders are still honoured when found in the
//! settings.)

use crate::columns;
use crate::settings::ViewMode;
use crate::tab::{FolderOrder, SortKey};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

/// How a folder is shown.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct View {
    pub sort: SortKey,
    pub ascending: bool,
    pub order: FolderOrder,
    pub mode: ViewMode,
    pub zoom: u32,
    /// Detail columns shown, in order (see `columns`).
    pub columns: Vec<usize>,
    /// Width of every detail column by id.
    pub widths: Vec<f32>,
}

impl Default for View {
    /// File Pilot's view out of the box ("factory").
    fn default() -> Self {
        Self {
            sort: SortKey::Name,
            ascending: true,
            order: FolderOrder::FoldersFirst,
            mode: ViewMode::Details,
            zoom: ViewMode::Details.default_zoom(),
            columns: columns::FACTORY.to_vec(),
            widths: columns::FACTORY_WIDTHS.to_vec(),
        }
    }
}

impl View {
    /// The same settings (widths compared to within half a point).
    pub fn same(&self, o: &View) -> bool {
        let w = |v: &View| columns::widths_from(&v.widths);
        self.sort == o.sort
            && self.ascending == o.ascending
            && self.order == o.order
            && self.mode == o.mode
            && self.zoom == o.zoom
            && self.columns == o.columns
            && w(self).iter().zip(w(o).iter()).all(|(a, b)| (a - b).abs() < 0.5)
    }
}

/// A view saved for a folder.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Saved {
    pub view: View,
    /// Also for its subfolders (those without a view of their own).
    pub recursive: bool,
}

/// Where the view of a folder comes from.
#[derive(Clone, Debug, PartialEq)]
pub enum Source {
    Default,
    /// Saved for this folder (and its subfolders when recursive).
    Saved { recursive: bool },
    /// Saved for this parent folder and its subfolders.
    Inherited(PathBuf),
}

struct Store {
    saved: HashMap<String, (PathBuf, Saved)>,
    default: View,
}

fn store() -> &'static Mutex<Store> {
    static S: OnceLock<Mutex<Store>> = OnceLock::new();
    S.get_or_init(|| Mutex::new(Store { saved: HashMap::new(), default: View::default() }))
}

fn key(path: &Path) -> String {
    path.to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase()
}

/// The view a folder opens with and where it comes from.
pub fn resolve(path: &Path) -> (View, Source) {
    let s = store().lock().unwrap();
    if let Some((_, v)) = s.saved.get(&key(path)) {
        return (v.view.clone(), Source::Saved { recursive: v.recursive });
    }
    for a in path.ancestors().skip(1) {
        if let Some((p, v)) = s.saved.get(&key(a)) {
            if v.recursive {
                return (v.view.clone(), Source::Inherited(p.clone()));
            }
        }
    }
    (s.default.clone(), Source::Default)
}

#[cfg(test)]
pub fn save(path: &Path, view: View, recursive: bool) {
    store().lock().unwrap().saved.insert(key(path), (path.to_path_buf(), Saved { view, recursive }));
}

#[cfg(test)]
pub fn remove(path: &Path) {
    store().lock().unwrap().saved.remove(&key(path));
}

/// Forgets the saved views of every folder.
pub fn clear() {
    store().lock().unwrap().saved.clear();
}

pub fn default_view() -> View {
    store().lock().unwrap().default.clone()
}

pub fn set_default(view: View) {
    store().lock().unwrap().default = view;
}

/// Remembers how a folder is shown now (a view like the default one is not
/// kept).
pub fn remember(path: &Path, view: &View) {
    let mut s = store().lock().unwrap();
    if view.same(&s.default) {
        s.saved.remove(&key(path));
    } else {
        s.saved.insert(key(path), (path.to_path_buf(), Saved { view: view.clone(), recursive: false }));
    }
}

/// Loads the saved views (from `state.json`).
pub fn load(saved: &BTreeMap<String, (PathBuf, Saved)>, default: Option<View>) {
    let mut s = store().lock().unwrap();
    s.saved = saved.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
    if let Some(d) = default {
        s.default = d;
    }
}

/// The saved views and the default one, for saving.
pub fn snapshot() -> (BTreeMap<String, (PathBuf, Saved)>, View) {
    let s = store().lock().unwrap();
    (s.saved.iter().map(|(k, v)| (k.clone(), v.clone())).collect(), s.default.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_use_their_own_then_an_inherited_then_the_default_view() {
        let _guard = crate::views_test_lock();
        clear();
        set_default(View::default());
        let base = PathBuf::from(r"C:\views_test");
        let deep = base.join("a").join("b");
        assert_eq!(resolve(&deep).1, Source::Default);

        let mut v = View::default();
        v.sort = SortKey::Size;
        save(&base, v.clone(), true);
        let (got, src) = resolve(&deep);
        assert_eq!(src, Source::Inherited(base.clone()));
        assert_eq!(got.sort, SortKey::Size);

        // A folder of its own wins; one not saved for subfolders is not inherited.
        let mut own = View::default();
        own.sort = SortKey::Modified;
        save(&base.join("a"), own, false);
        assert_eq!(resolve(&base.join("A")).1, Source::Saved { recursive: false });
        assert_eq!(resolve(&deep).1, Source::Inherited(base.clone()), "skips a/ (not for subfolders)");

        remove(&base);
        assert_eq!(resolve(&deep).1, Source::Default);
        clear();
    }

    #[test]
    fn views_compare_widths_loosely() {
        let a = View::default();
        let mut b = View::default();
        b.widths[1] += 0.2;
        assert!(a.same(&b));
        b.widths[1] += 5.0;
        assert!(!a.same(&b));
        let mut c = View::default();
        c.columns.push(columns::CREATED);
        assert!(!a.same(&c));
    }
}
