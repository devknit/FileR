//! User options (edited in the Options palette) and persistent state
//! (bookmarks, recents, last session layout).

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Hash)]
pub enum ViewMode {
    Details,
    Tree,
    List,
    MediumIcons,
    LargeIcons,
    XlIcons,
}

impl ViewMode {
    /// Default content zoom (percent) for the view.
    pub fn default_zoom(self) -> u32 {
        match self {
            ViewMode::Details => 0,
            ViewMode::Tree => 10,
            ViewMode::List => 20,
            ViewMode::MediumIcons => 30,
            ViewMode::LargeIcons => 65,
            ViewMode::XlIcons => 100,
        }
    }

    /// Snaps a zoom value: below 30% the slider stops at 0 / 10 / 20 / 30.
    pub fn snap_zoom(zoom: u32) -> u32 {
        let z = zoom.min(100);
        if z < 30 {
            ((z + 5) / 10) * 10
        } else {
            z
        }
    }

    /// The zoom slider runs seamlessly through every view: 0 details,
    /// 10 tree, 20 list, 30-64 medium, 65-99 large and 100 extra large icons.
    pub fn for_zoom(zoom: u32) -> ViewMode {
        match zoom {
            0..=4 => ViewMode::Details,
            5..=14 => ViewMode::Tree,
            15..=29 => ViewMode::List,
            30..=64 => ViewMode::MediumIcons,
            65..=99 => ViewMode::LargeIcons,
            _ => ViewMode::XlIcons,
        }
    }

    pub fn is_icons(self) -> bool {
        matches!(self, ViewMode::MediumIcons | ViewMode::LargeIcons | ViewMode::XlIcons)
    }

    pub fn label_key(self) -> &'static str {
        match self {
            ViewMode::Details => "view.details",
            ViewMode::Tree => "view.tree",
            ViewMode::List => "view.list",
            ViewMode::MediumIcons => "view.medium",
            ViewMode::LargeIcons => "view.large",
            ViewMode::XlIcons => "view.xl",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum CharKeyAction {
    TypeInFilter,
    JumpToName,
    Ignore,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum NewTabShow {
    Current,
    Home,
    ThisPc,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Startup {
    LastSession,
    Home,
    ThisPc,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum ColorScheme {
    Dark,
    Light,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Options {
    pub language: String,
    pub font_size: f32,
    pub inspector_font_size: f32,
    /// 0.0 = compact, 1.0 = roomy.
    pub spacing: f32,
    pub animations: bool,
    pub round_corners: bool,
    pub follow_system_theme: bool,
    pub color_scheme: ColorScheme,
    pub alternating_rows: bool,
    /// How strongly inactive panels are dimmed (0 = not at all).
    pub inactive_dim: f32,
    pub show_extensions: bool,
    pub show_hidden: bool,
    pub show_system: bool,
    pub path_breadcrumbs: bool,
    pub highlight_recents: bool,
    pub show_tooltips: bool,
    pub folder_sizes: bool,
    pub show_selection_boxes: bool,
    pub single_click_open: bool,
    pub double_click_parent: bool,
    pub char_key_action: CharKeyAction,
    pub new_tab_show: NewTabShow,
    pub startup: Startup,
    pub confirm_delete: bool,
    pub reverse_scroll: bool,
    /// Shell extension DLLs (file names) never loaded into FileR.
    pub ignored_shell_extensions: Vec<String>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            font_size: 9.0,
            inspector_font_size: 10.0,
            spacing: 0.5,
            animations: true,
            round_corners: true,
            follow_system_theme: false,
            color_scheme: ColorScheme::Dark,
            alternating_rows: true,
            inactive_dim: 0.45,
            show_extensions: true,
            show_hidden: false,
            show_system: false,
            path_breadcrumbs: true,
            highlight_recents: false,
            show_tooltips: true,
            folder_sizes: true,
            show_selection_boxes: true,
            single_click_open: false,
            double_click_parent: false,
            char_key_action: CharKeyAction::TypeInFilter,
            new_tab_show: NewTabShow::Current,
            startup: Startup::LastSession,
            confirm_delete: true,
            reverse_scroll: false,
            ignored_shell_extensions: Vec::new(),
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SavedTab {
    pub path: PathBuf,
    pub view: ViewMode,
    pub zoom: u32,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub enum SavedNode {
    Panel { tabs: Vec<SavedTab>, active: usize },
    Split { vertical: bool, ratio: f32, a: Box<SavedNode>, b: Box<SavedNode> },
}

/// A window other than the main one: its panels, place and size (points).
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SavedWindow {
    pub session: SavedNode,
    pub pos: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
}

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct State {
    pub bookmarks: Vec<PathBuf>,
    pub recents: Vec<PathBuf>,
    pub pinned_commands: Vec<String>,
    pub session: Option<SavedNode>,
    /// Windows other than the main one, open at exit.
    pub windows: Vec<SavedWindow>,
    pub sidebar_visible: Option<bool>,
    pub sidebar_width: Option<f32>,
    pub collapsed_sections: Vec<String>,
    /// Context menu items each shell extension class (CLSID) was seen to
    /// add, kept so they can be shown after the extension is ignored.
    pub extension_items: std::collections::BTreeMap<String, Vec<String>>,
    /// Sort order and folder order per folder (lower-case path).
    /// The earlier per-folder sort memory (read once, then carried over).
    pub folder_views: std::collections::BTreeMap<String, crate::tab::FolderView>,
    /// Views saved for folders (key: lower-case path).
    pub saved_views: std::collections::BTreeMap<String, (PathBuf, crate::views::Saved)>,
    /// The view of folders without a saved one ("Set as default").
    pub default_view: Option<crate::views::View>,
    /// Widths of the detail columns after the name (type, modified,
    /// folders, files, size).
    pub column_widths: Option<Vec<f32>>,
    /// Order of the detail columns: 0 = name, 1..=5 = the columns above.
    pub column_order: Option<Vec<usize>>,
}

impl State {
    pub fn touch_recent(&mut self, p: &Path) {
        if p.as_os_str().is_empty() {
            return;
        }
        self.recents.retain(|r| r != p);
        self.recents.insert(0, p.to_path_buf());
        self.recents.truncate(60);
    }
}

pub fn config_dir() -> Option<PathBuf> {
    dirs::config_dir().map(|d| d.join("FileR"))
}

fn load_json<T: for<'de> Deserialize<'de> + Default>(name: &str) -> T {
    config_dir()
        .map(|d| d.join(name))
        .and_then(|f| std::fs::read_to_string(f).ok())
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default()
}

fn save_json<T: Serialize>(name: &str, value: &T) {
    let Some(dir) = config_dir() else { return };
    if std::fs::create_dir_all(&dir).is_err() {
        return;
    }
    let Ok(text) = serde_json::to_string_pretty(value) else { return };
    let file = dir.join(name);
    let tmp = file.with_extension("tmp");
    if std::fs::write(&tmp, text).is_ok() {
        let _ = std::fs::rename(&tmp, &file);
    }
}

impl Options {
    pub fn load() -> Self {
        load_json("options.json")
    }
    pub fn save(&self) {
        save_json("options.json", self);
    }
}

impl State {
    pub fn load() -> Self {
        load_json("state.json")
    }
    pub fn save(&self) {
        save_json("state.json", self);
    }
}
