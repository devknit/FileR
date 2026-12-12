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

/// Where a click in a row of the details view chooses its item.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum ClickSelect {
    /// The name (and checkbox) column alone: the other columns are like
    /// the empty part of the listing.
    Name,
    /// Anywhere in the row.
    Row,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum CharKeyAction {
    TypeInFilter,
    JumpToName,
    Ignore,
}

/// Where thumbnails are made (File Pilot's Load Thumbnails): making one
/// reads the file, which is slow over a network.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Thumbnails {
    Always,
    LocalDisk,
    Never,
}

/// What becomes of the folders visited (File Pilot's Store Recents).
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug, Default)]
pub enum StoreRecents {
    /// Kept across runs (written to the state file).
    #[default]
    Persistent,
    /// Kept while FileR runs, never written.
    Session,
    /// Not kept at all.
    Off,
}

/// The memory kept for thumbnails, in MiB (File Pilot's Asset Cache Size):
/// from this up to `CACHE_MB_MAX`, doubling.
pub const CACHE_MB_MIN: u32 = 128;
pub const CACHE_MB_MAX: u32 = 4096;

/// The memory a picture drawn in the inspector may take, in MiB (#623):
/// from this up to `PREVIEW_MB_MAX`, doubling (see `render::MEMORY`).
pub const PREVIEW_MB_MIN: u32 = (crate::render::MEMORY_MIN >> 20) as u32;
pub const PREVIEW_MB_MAX: u32 = (crate::render::MEMORY_MAX >> 20) as u32;

/// `mb` MiB in words: in GiB when whole ("1 GiB"), else in MiB ("512 MiB").
pub fn mib_text(mb: u32) -> String {
    match mb % 1024 {
        0 if mb > 0 => format!("{} GiB", mb / 1024),
        _ => format!("{mb} MiB"),
    }
}

/// The version of the options this FileR saves (`Options::migrated`).
const OPTIONS_VERSION: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum NewTabShow {
    Current,
    Home,
    ThisPc,
}

/// Where a window opened from the taskbar starts.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum NewWindowShow {
    ThisPc,
    Home,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub enum Startup {
    LastSession,
    Home,
    ThisPc,
}

#[derive(Clone, PartialEq, Serialize, Deserialize, Debug)]
#[serde(default)]
pub struct Options {
    pub language: String,
    #[serde(deserialize_with = "font_size_in_range")]
    pub font_size: f32,
    #[serde(deserialize_with = "inspector_font_size_in_range")]
    pub inspector_font_size: f32,
    /// Opening the inspector widens the window by it (lengthens, below the
    /// listing) instead of narrowing the panel; closing it narrows the
    /// window again.
    pub inspector_grows_window: bool,
    /// 0.0 = compact, 1.0 = roomy.
    pub spacing: f32,
    pub animations: bool,
    pub round_corners: bool,
    pub follow_system_theme: bool,
    /// Id of a scheme in `scheme` (built-in or a file in the themes folder).
    pub color_scheme: String,
    pub alternating_rows: bool,
    /// How strongly inactive panels are dimmed (0 = not at all).
    pub inactive_dim: f32,
    pub show_extensions: bool,
    pub show_hidden: bool,
    pub show_system: bool,
    pub path_breadcrumbs: bool,
    pub show_tooltips: bool,
    pub folder_sizes: bool,
    pub thumbnails: Thumbnails,
    pub cache_mb: u32,
    /// The memory a picture drawn in the inspector (an SVG, a PDF) may
    /// take, in MiB; taken between `PREVIEW_MB_MIN` and `PREVIEW_MB_MAX`.
    pub preview_mb: u32,
    pub store_recents: StoreRecents,
    pub show_selection_boxes: bool,
    pub single_click_open: bool,
    pub sidebar_single_click_open: bool,
    pub double_click_parent: bool,
    pub click_select: ClickSelect,
    pub char_key_action: CharKeyAction,
    pub new_tab_show: NewTabShow,
    pub new_window_show: NewWindowShow,
    /// "Open in FileR" in the menus of Explorer and the desktop.
    pub explorer_menu: bool,
    pub startup: Startup,
    pub confirm_delete: bool,
    /// Look for a newer release on GitHub at startup.
    pub check_updates: bool,
    /// The listings scroll on past the last item, up to half a view of
    /// empty space (File Pilot's Overscroll).
    pub overscroll: bool,
    pub reverse_scroll: bool,
    /// The wheel scrolls the listings smoothly; off, by whole items (as
    /// Explorer does).
    pub smooth_scroll: bool,
    pub sidebar_smooth_scroll: bool,
    /// Shell extension DLLs (file names) never loaded into FileR.
    pub ignored_shell_extensions: Vec<String>,
    /// Load Windows' Work Folders extension even where Work Folders is not
    /// set up; off, FileR keeps it out there (`shell_block::WORK_FOLDERS`).
    pub load_work_folders_extension: bool,
    /// Id of the theme of the Markdown preview (`markdown::THEMES`).
    pub markdown_theme: String,
    /// Keys set by the user, by command id, in place of the command's own
    /// keyboard keys ("split_right": ["Ctrl+Shift+S", "F6"]).
    #[serde(deserialize_with = "lenient_key_bindings")]
    pub key_bindings: std::collections::BTreeMap<String, Vec<String>>,
    /// What version of the options these are (`OPTIONS_VERSION`); 0 when
    /// saved before there were versions. Older ones are brought up to date
    /// once, at startup (`Options::migrated`).
    #[serde(default)]
    pub options_version: u32,
    /// The memory kept for thumbnails these options had before they were
    /// brought up to date at this startup, lowered (told once, as FileR
    /// starts); not saved.
    #[serde(skip)]
    pub cache_mb_lowered_from: Option<u32>,
}

/// The key bindings as written, or none when they are not a map of lists
/// of text (a mistake made by hand must not take the other options away).
fn lenient_key_bindings<'de, D: serde::Deserializer<'de>>(d: D) -> Result<std::collections::BTreeMap<String, Vec<String>>, D::Error> {
    let v = serde_json::Value::deserialize(d)?;
    let mut out = std::collections::BTreeMap::new();
    if let serde_json::Value::Object(m) = v {
        for (id, list) in m {
            let keys = match list {
                serde_json::Value::Array(a) => a.into_iter().filter_map(|k| k.as_str().map(str::to_string)).collect(),
                serde_json::Value::String(k) => vec![k],
                _ => continue,
            };
            out.insert(id, keys);
        }
    }
    Ok(out)
}

/// The font sizes the options offer (and Ctrl+Plus / Minus go between).
pub const FONT_SIZES: std::ops::RangeInclusive<f32> = 7.0..=20.0;

/// The inspector's font sizes the options offer.
pub const INSPECTOR_FONT_SIZES: std::ops::RangeInclusive<f32> = 7.0..=24.0;

/// The font size as written, brought into `FONT_SIZES`: one written by
/// hand beyond them would cut the text of the bars, tabs and fields, which
/// grow only as far as the largest needs (#544).
fn font_size_in_range<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    Ok(f32::deserialize(d)?.clamp(*FONT_SIZES.start(), *FONT_SIZES.end()))
}

/// The inspector's font size as written, brought into
/// `INSPECTOR_FONT_SIZES` as the font size is (#544).
fn inspector_font_size_in_range<'de, D: serde::Deserializer<'de>>(d: D) -> Result<f32, D::Error> {
    Ok(f32::deserialize(d)?.clamp(*INSPECTOR_FONT_SIZES.start(), *INSPECTOR_FONT_SIZES.end()))
}

impl Default for Options {
    fn default() -> Self {
        Self {
            language: "auto".into(),
            font_size: 10.0,
            inspector_font_size: 10.0,
            inspector_grows_window: false,
            spacing: 0.5,
            animations: true,
            round_corners: true,
            follow_system_theme: false,
            color_scheme: crate::scheme::DEFAULT.into(),
            alternating_rows: true,
            inactive_dim: 0.45,
            show_extensions: true,
            show_hidden: true,
            show_system: false,
            path_breadcrumbs: true,
            show_tooltips: true,
            folder_sizes: true,
            thumbnails: Thumbnails::LocalDisk,
            cache_mb: 256,
            preview_mb: (crate::render::MEMORY >> 20) as u32,
            store_recents: StoreRecents::Persistent,
            show_selection_boxes: true,
            single_click_open: false,
            sidebar_single_click_open: true,
            double_click_parent: true,
            click_select: ClickSelect::Name,
            char_key_action: CharKeyAction::JumpToName,
            new_tab_show: NewTabShow::ThisPc,
            new_window_show: NewWindowShow::ThisPc,
            explorer_menu: false,
            startup: Startup::LastSession,
            confirm_delete: true,
            check_updates: true,
            overscroll: true,
            reverse_scroll: false,
            smooth_scroll: false,
            sidebar_smooth_scroll: true,
            ignored_shell_extensions: Vec::new(),
            load_work_folders_extension: false,
            markdown_theme: "auto".into(),
            key_bindings: std::collections::BTreeMap::new(),
            options_version: OPTIONS_VERSION,
            cache_mb_lowered_from: None,
        }
    }
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SavedTab {
    pub path: PathBuf,
    pub view: ViewMode,
    pub zoom: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub locked: bool,
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub enum SavedNode {
    Panel { tabs: Vec<SavedTab>, active: usize },
    Split { vertical: bool, ratio: f32, a: Box<SavedNode>, b: Box<SavedNode> },
}

/// The sidebar's sections ("recents", "bookmarks", "storage", "places")
/// and items: their order and which are hidden. Items are keyed
/// ("drive:c:\\", "place:this_pc", "place:place.desktop", ...).
#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct SidebarLayout {
    pub order: Vec<String>,
    pub hidden_sections: Vec<String>,
    pub hidden_items: Vec<String>,
    pub item_order: std::collections::BTreeMap<String, Vec<String>>,
}

pub const SIDEBAR_SECTIONS: [&str; 4] = ["recents", "storage", "places", "bookmarks"];

impl SidebarLayout {
    /// The sections in their order (any missing ones at their usual place).
    pub fn sections(&self) -> Vec<&'static str> {
        let mut out: Vec<&'static str> = self.order.iter().filter_map(|k| SIDEBAR_SECTIONS.iter().find(|s| **s == k.as_str()).copied()).collect();
        for s in SIDEBAR_SECTIONS {
            if !out.contains(&s) {
                out.push(s);
            }
        }
        out
    }

    /// Items of a section in their order: `keys` in their usual order,
    /// rearranged as saved.
    pub fn arrange(&self, section: &str, keys: Vec<String>) -> Vec<String> {
        let saved = self.item_order.get(section).cloned().unwrap_or_default();
        let mut out: Vec<String> = saved.into_iter().filter(|k| keys.contains(k)).collect();
        for k in keys {
            if !out.contains(&k) {
                out.push(k);
            }
        }
        out
    }

    pub fn toggle(list: &mut Vec<String>, key: &str) {
        if let Some(i) = list.iter().position(|k| k == key) {
            list.remove(i);
        } else {
            list.push(key.to_string());
        }
    }
}

/// The place and size of a window, and whether it was maximized (then
/// `pos` / `size` are those it goes back to when restored).
///
/// The place is kept in physical pixels (`pos_px`): those are the same on
/// every monitor, while a point is as large as its monitor's scale makes
/// it. `pos` (points of the window's own monitor) is still written for
/// older versions; when `pos_px` is missing (a file saved by one), the
/// window is placed by `pos` as those versions did (see `restore_at`).
#[derive(Clone, Copy, Serialize, Deserialize, Debug, PartialEq)]
pub struct WindowGeometry {
    pub pos: [f32; 2],
    /// Points of the window's own monitor.
    pub size: [f32; 2],
    pub maximized: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos_px: Option<[i32; 2]>,
}

impl WindowGeometry {
    /// Where to put the window back (see `restore_at`).
    pub fn restore_at(&self) -> RestoreAt {
        restore_at(self.pos_px, Some(self.pos)).unwrap_or(RestoreAt::Points(self.pos))
    }
}

/// A window other than the main one: its panels, place and size (see
/// `WindowGeometry`: the place in pixels, `pos` in points for older
/// versions, the size in the window's own points).
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct SavedWindow {
    pub session: SavedNode,
    pub pos: Option<[f32; 2]>,
    pub size: Option<[f32; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pos_px: Option<[i32; 2]>,
    /// Maximized (then the place and size are those it goes back to).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub maximized: bool,
}

impl SavedWindow {
    /// Where to put the window back (see `restore_at`).
    pub fn restore_at(&self) -> Option<RestoreAt> {
        restore_at(self.pos_px, self.pos)
    }
}

/// Where a saved window goes back to: its top-left corner in physical
/// pixels, or, saved by an older version, in points (given to egui as
/// those versions did: what they meant depends on the monitors).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RestoreAt {
    Pixels([i32; 2]),
    Points([f32; 2]),
}

fn restore_at(px: Option<[i32; 2]>, points: Option<[f32; 2]>) -> Option<RestoreAt> {
    px.map(RestoreAt::Pixels).or(points.map(RestoreAt::Points))
}

/// A point in points (at `scale` pixels per point) in physical pixels.
pub fn points_to_px(p: [f32; 2], scale: f32) -> [i32; 2] {
    [(p[0] * scale).round() as i32, (p[1] * scale).round() as i32]
}

/// How many recent places are kept.
pub const RECENTS_MAX: usize = 60;

#[derive(Clone, Serialize, Deserialize, Debug, Default)]
#[serde(default)]
pub struct State {
    /// Every bookmarked path (kept for older versions; the sidebar uses
    /// `bookmark_tree`).
    pub bookmarks: Vec<PathBuf>,
    /// Bookmarks with their folders (None: not made yet, built from
    /// `bookmarks`).
    pub bookmark_tree: Option<Vec<crate::bookmarks::Bm>>,
    /// Which sidebar sections and items show, and in what order.
    pub sidebar: SidebarLayout,
    pub recents: Vec<PathBuf>,
    /// How the recents are kept (from the options).
    #[serde(skip)]
    pub store_recents: StoreRecents,
    pub pinned_commands: Vec<String>,
    /// The quick commands were chosen (pinned or unpinned) at least once:
    /// an empty `pinned_commands` then means none, not the defaults.
    pub pinned_chosen: bool,
    pub session: Option<SavedNode>,
    /// Windows other than the main one, open at exit.
    pub windows: Vec<SavedWindow>,
    /// The windows from the front to the back at exit: 0 is the main one,
    /// `k` is `windows[k - 1]`.
    pub window_order: Vec<usize>,
    /// Where the main window was and how large, when last closed.
    pub window: Option<WindowGeometry>,
    pub sidebar_visible: Option<bool>,
    pub sidebar_width: Option<f32>,
    /// Share of the panel the inspector takes on the right / below.
    pub inspector_width: Option<f32>,
    pub inspector_height: Option<f32>,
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
    /// The commands in the quick category: those pinned, or the defaults
    /// until any is pinned or unpinned.
    pub fn quick_commands(&self) -> Vec<String> {
        if self.pinned_commands.is_empty() && !self.pinned_chosen {
            crate::commands::DEFAULT_QUICK.iter().map(|s| s.to_string()).collect()
        } else {
            self.pinned_commands.clone()
        }
    }

    pub fn touch_recent(&mut self, p: &Path) {
        if p.as_os_str().is_empty() || self.store_recents == StoreRecents::Off {
            return;
        }
        self.recents.retain(|r| r != p);
        self.recents.insert(0, p.to_path_buf());
        self.recents.truncate(RECENTS_MAX);
    }
}

pub fn config_dir() -> Option<PathBuf> {
    // Tests save options and state too: never over the user's own.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("filer_test_config_{}", std::process::id())));
    }
    dirs::config_dir().map(|d| d.join("FileR"))
}

/// What a config file holds.
enum Disk<T> {
    /// Not there yet.
    Missing,
    /// Read (what could not be read set aside in `<name>.bad`).
    Read(T),
    /// Not JSON at all (set aside in `<name>.bad`).
    Broken,
    /// There, but could not be read now (held open by another program...).
    Unreadable,
}

fn read_json<T: for<'de> Deserialize<'de> + Serialize + Default>(name: &str) -> Disk<T> {
    let text = match read_config(name) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Disk::Missing,
        Err(_) => return Disk::Unreadable,
    };
    if let Ok(value) = serde_json::from_str(&text) {
        return Disk::Read(value);
    }
    // Kept for the user to mend, before anything is saved over it.
    write_config(&format!("{name}.bad"), text.clone());
    match read_lenient(&text) {
        Some(value) => Disk::Read(value),
        None => Disk::Broken,
    }
}

/// What can be read of a file written wrong (by hand, or by a later
/// FileR): the entries that read, the others left at their defaults.
fn read_lenient<T: for<'de> Deserialize<'de> + Serialize + Default>(text: &str) -> Option<T> {
    let serde_json::Value::Object(entries) = serde_json::from_str(text).ok()? else { return None };
    // An entry not there means what it does in a file read whole (an
    // older version of the options...).
    let mut read = serde_json::to_value(serde_json::from_str::<T>("{}").unwrap_or_default()).ok()?;
    for (key, value) in entries {
        let mut next = read.clone();
        next.as_object_mut()?.insert(key, value);
        if serde_json::from_value::<T>(next.clone()).is_ok() {
            read = next;
        }
    }
    serde_json::from_value(read).ok()
}

fn load_json<T: for<'de> Deserialize<'de> + Serialize + Default>(name: &str) -> T {
    match read_json(name) {
        Disk::Read(value) => value,
        Disk::Missing | Disk::Broken | Disk::Unreadable => T::default(),
    }
}

/// Saves `mine` with what changed since `base` put over the file, which
/// another FileR may have changed meanwhile (`merge`): what the file holds
/// now, or `None` when the file could not be read or written (nothing
/// saved: what is in the file is never taken for the defaults).
fn save_merged<T: for<'de> Deserialize<'de> + Serialize + Default + Clone>(name: &str, mine: &T, merge: impl FnOnce(&T) -> T, save: impl FnOnce(&T) -> bool) -> Option<T> {
    let merged = match read_json::<T>(name) {
        Disk::Missing => merge(&T::default()),
        Disk::Read(disk) => merge(&disk),
        Disk::Broken => mine.clone(),
        Disk::Unreadable => return None,
    };
    save(&merged).then_some(merged)
}

fn save_json<T: Serialize>(name: &str, value: &T) -> bool {
    let Ok(text) = serde_json::to_string_pretty(value) else { return false };
    write_config(name, text)
}

/// A file of the config folder.
#[cfg(not(test))]
fn read_config(name: &str) -> std::io::Result<String> {
    let dir = config_dir().ok_or(std::io::ErrorKind::NotFound)?;
    std::fs::read_to_string(dir.join(name))
}

/// Writes a file of the config folder (through a temporary one, so that it
/// never holds half of it): whether it was written.
#[cfg(not(test))]
fn write_config(name: &str, text: String) -> bool {
    use std::io::Write;
    let Some(dir) = config_dir() else { return false };
    if std::fs::create_dir_all(&dir).is_err() {
        return false;
    }
    let file = dir.join(name);
    // One of its own for each FileR: two saving at once write a file each.
    let tmp = dir.join(format!("{name}.{}.tmp", std::process::id()));
    let written = std::fs::File::create(&tmp).and_then(|mut f| {
        f.write_all(text.as_bytes())?;
        // On the disk before it takes the file's place: a power cut must
        // not leave an empty file in its stead.
        f.sync_all()
    });
    if written.is_ok() && std::fs::rename(&tmp, &file).is_ok() {
        return true;
    }
    let _ = std::fs::remove_file(&tmp);
    false
}

/// Tests keep the config files in memory: shared by the tests of the
/// process, as a folder of its own would be, and gone with it (a folder
/// would be left behind, as nothing runs after the last test).
#[cfg(test)]
static TEST_CONFIG: std::sync::Mutex<std::collections::BTreeMap<String, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());

#[cfg(test)]
fn read_config(name: &str) -> std::io::Result<String> {
    TEST_CONFIG.lock().unwrap_or_else(|e| e.into_inner()).get(name).cloned().ok_or_else(|| std::io::ErrorKind::NotFound.into())
}

/// Forgets the options and state an app of an earlier test saved: an app
/// saving its own merges in what the file holds (see `save_merged`), so a
/// test would take on another's options (single-click open...).
#[cfg(test)]
pub fn forget_app_config() {
    let mut files = TEST_CONFIG.lock().unwrap_or_else(|e| e.into_inner());
    files.retain(|name, _| !name.starts_with("options.json") && !name.starts_with("state.json"));
}

#[cfg(test)]
fn write_config(name: &str, text: String) -> bool {
    TEST_CONFIG.lock().unwrap_or_else(|e| e.into_inner()).insert(name.to_string(), text);
    true
}

impl Options {
    pub fn load() -> Self {
        Self::load_from("options.json", |o| save_json("options.json", o))
    }

    /// The options saved in `name`, brought up to date and saved (`save`)
    /// so when they are older: what the file holds then (another FileR may
    /// have changed it meanwhile), with the memory kept for thumbnails it
    /// had when that was lowered. Left as they are when that could not be
    /// saved, to be brought up to date the next time: only then is what
    /// the user changes afterwards kept (1024 MiB chosen again...).
    fn load_from(name: &str, save: impl FnOnce(&Options) -> bool) -> Self {
        let read: Options = load_json(name);
        if read.options_version >= OPTIONS_VERSION {
            return read;
        }
        let mut lowered_from = None;
        let bring_up = |disk: &Options| {
            let up = disk.migrated();
            lowered_from = (up.cache_mb < disk.cache_mb).then_some(disk.cache_mb);
            up
        };
        match save_merged(name, &read.migrated(), bring_up, save) {
            Some(saved) => Options { cache_mb_lowered_from: lowered_from, ..saved },
            None => read,
        }
    }

    /// These options brought up to the version this FileR saves. Version 1
    /// lowered the memory kept for thumbnails to the default (#529: with
    /// the OpenGL driver of an AMD Radeon, 1024 MiB of thumbnails took
    /// about 2.1 GB more memory, never given back): more is lowered to it
    /// too, less is kept as chosen.
    fn migrated(&self) -> Options {
        let mut o = self.clone();
        let default_mb = Options::default().cache_mb;
        if o.options_version < 1 && o.cache_mb > default_mb {
            o.cache_mb = default_mb;
        }
        o.options_version = o.options_version.max(OPTIONS_VERSION);
        o
    }
    pub fn save(&self) -> bool {
        save_json("options.json", self)
    }
    /// Saves the options changed since `base` (what this FileR last read
    /// or wrote) over the ones in the file, which another FileR may have
    /// changed meanwhile, and returns what the file holds now (`None`:
    /// nothing saved, see `save_merged`).
    pub fn save_changes(&self, base: &Options) -> Option<Options> {
        save_merged("options.json", self, |disk| merge_changes(disk, self, base), Options::save)
    }
}

/// `disk` with what differs between `mine` and `base` taken from `mine`.
/// Recents changed here go first, followed by those only in the file.
/// Recents kept for the session only are not in the file: this one's stay
/// (and are saved when they come to be kept across runs).
pub fn merge_state(disk: &State, mine: &State, base: &State) -> State {
    let (Ok(mut disk_v), Ok(mine_v), Ok(base_v)) = (serde_json::to_value(disk), serde_json::to_value(mine), serde_json::to_value(base)) else {
        return mine.clone();
    };
    merge_value(&mut disk_v, &mine_v, &base_v);
    let mut merged: State = serde_json::from_value(disk_v).unwrap_or_else(|_| mine.clone());
    let now_in_file = base.store_recents != StoreRecents::Persistent && mine.store_recents == StoreRecents::Persistent;
    if (mine.recents != base.recents || now_in_file) && !mine.recents.is_empty() {
        let mut list = mine.recents.clone();
        for r in &disk.recents {
            if !list.contains(r) {
                list.push(r.clone());
            }
        }
        list.truncate(RECENTS_MAX);
        merged.recents = list;
    } else if mine.store_recents != StoreRecents::Persistent {
        merged.recents = mine.recents.clone();
    }
    merged.store_recents = mine.store_recents;
    merged
}

/// Puts over `disk` what differs between `mine` and `base`: objects key by
/// key (a key gone from `mine` goes from `disk` too), anything else whole.
pub fn merge_value(disk: &mut serde_json::Value, mine: &serde_json::Value, base: &serde_json::Value) {
    use serde_json::Value;
    if mine == base {
        return;
    }
    match (disk, mine, base) {
        (Value::Object(d), Value::Object(m), Value::Object(b)) => {
            for (key, value) in m {
                match (d.get_mut(key), b.get(key)) {
                    (Some(dv), Some(bv)) => merge_value(dv, value, bv),
                    (_, bv) => {
                        if bv != Some(value) {
                            d.insert(key.clone(), value.clone());
                        }
                    }
                }
            }
            for key in b.keys() {
                if !m.contains_key(key) {
                    d.remove(key);
                }
            }
        }
        (d, m, _) => *d = m.clone(),
    }
}

/// `disk` with the options that differ between `mine` and `base` taken
/// from `mine`.
pub fn merge_changes(disk: &Options, mine: &Options, base: &Options) -> Options {
    let (Ok(mut disk_v), Ok(mine_v), Ok(base_v)) = (serde_json::to_value(disk), serde_json::to_value(mine), serde_json::to_value(base)) else {
        return mine.clone();
    };
    if let (Some(d), Some(m), Some(b)) = (disk_v.as_object_mut(), mine_v.as_object(), base_v.as_object()) {
        for (key, value) in m {
            if b.get(key) != Some(value) {
                d.insert(key.clone(), value.clone());
            }
        }
    }
    serde_json::from_value(disk_v).unwrap_or_else(|_| mine.clone())
}

impl State {
    pub fn load() -> Self {
        load_json("state.json")
    }
    /// Saves what changed since `base` (what this FileR last read or
    /// wrote) over the file, which another FileR may have changed
    /// meanwhile, and returns what the file holds now (`None`: nothing
    /// saved, see `save_merged`).
    pub fn save_changes(&self, base: &State) -> Option<State> {
        save_merged("state.json", self, |disk| merge_state(disk, self, base), State::save)
    }
    pub fn save(&self) -> bool {
        if self.store_recents == StoreRecents::Persistent {
            save_json("state.json", self)
        } else {
            let mut s = self.clone();
            s.recents.clear();
            save_json("state.json", &s)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_bindings_written_wrong_keep_the_other_options() {
        let o: Options = serde_json::from_str(r#"{"font_size": 12.0, "key_bindings": {"refresh": ["Ctrl+R", 5], "rename": "F6", "copy": 3}}"#).unwrap();
        assert_eq!(o.font_size, 12.0);
        assert_eq!(o.key_bindings.get("refresh"), Some(&vec!["Ctrl+R".to_string()]));
        assert_eq!(o.key_bindings.get("rename"), Some(&vec!["F6".to_string()]));
        assert!(!o.key_bindings.contains_key("copy"));
        let o: Options = serde_json::from_str(r#"{"font_size": 12.0, "key_bindings": "oops"}"#).unwrap();
        assert_eq!(o.font_size, 12.0);
        assert!(o.key_bindings.is_empty());
        // Options saved before there were key bindings.
        let o: Options = serde_json::from_str(r#"{"font_size": 12.0}"#).unwrap();
        assert!(o.key_bindings.is_empty());
    }

    /// A font size written by hand beyond the ones the options offer is read
    /// as the nearest of them (#544), the inspector's too, the other options
    /// as written; saved so with the next change saved.
    #[test]
    fn a_font_size_written_beyond_the_ones_offered_is_read_as_the_nearest() {
        for (written, read) in [("30", 20.0), ("20.5", 20.0), ("20", 20.0), ("12.5", 12.5), ("7", 7.0), ("6.5", 7.0), ("0", 7.0), ("-3", 7.0)] {
            let o: Options = serde_json::from_str(&format!(r#"{{"font_size": {written}, "show_hidden": false}}"#)).unwrap();
            assert_eq!((o.font_size, o.show_hidden), (read, false), "{written}");
        }
        // The inspector's go up to 24.
        for (written, read) in [("40", 24.0), ("24.5", 24.0), ("24", 24.0), ("21", 21.0), ("12.5", 12.5), ("7", 7.0), ("6.5", 7.0), ("-3", 7.0)] {
            let o: Options = serde_json::from_str(&format!(r#"{{"inspector_font_size": {written}, "show_hidden": false}}"#)).unwrap();
            assert_eq!((o.inspector_font_size, o.show_hidden), (read, false), "inspector {written}");
        }
        // Read at startup (up to date: not saved then)...
        let name = "i544_font_size.json";
        write_config(name, r#"{"font_size": 30.0, "inspector_font_size": 40.0, "show_hidden": false, "options_version": 1}"#.into());
        let base = load_saving(name);
        assert_eq!((base.font_size, base.inspector_font_size, base.show_hidden), (20.0, 24.0, false));
        assert!(read_config(name).unwrap().contains("30.0") && read_config(name).unwrap().contains("40.0"), "the file as it was");
        // ...and saved with another option changed.
        let mine = Options { show_system: true, ..base.clone() };
        save_merged(name, &mine, |disk| merge_changes(disk, &mine, &base), |o| save_json(name, o)).unwrap();
        let saved: Options = load_json(name);
        assert_eq!((saved.font_size, saved.inspector_font_size, saved.show_system), (20.0, 24.0, true));
        let text = read_config(name).unwrap();
        assert!(text.contains("\"font_size\": 20.0") && text.contains("\"inspector_font_size\": 24.0"), "{text}");
    }

    #[test]
    fn only_the_options_changed_here_go_over_the_file() {
        let base = Options::default();
        // Another FileR turned on hidden items meanwhile.
        let disk = Options { show_hidden: true, ..Options::default() };
        // This one went to the parent on a double click only.
        let mine = Options { double_click_parent: true, ..Options::default() };
        let merged = merge_changes(&disk, &mine, &base);
        assert!(merged.show_hidden, "the other's change stays");
        assert!(merged.double_click_parent, "this one's change is saved");
        // Changed back here: saved as well.
        let base = Options { show_hidden: true, ..Options::default() };
        let mine = Options { show_hidden: false, ..base.clone() };
        assert!(!merge_changes(&base, &mine, &base).show_hidden);
        // Nothing changed here: the file stays as it is.
        let disk = Options { font_size: 12.0, ..Options::default() };
        assert_eq!(merge_changes(&disk, &Options::default(), &Options::default()), disk);
    }

    #[test]
    fn unpinning_every_quick_command_leaves_none() {
        let mut state = State::default();
        assert_eq!(state.quick_commands().len(), crate::commands::DEFAULT_QUICK.len(), "the defaults at first");
        state.pinned_commands.clear();
        state.pinned_chosen = true;
        assert!(state.quick_commands().is_empty(), "none once all are unpinned");
        // A file from before the flag (an empty list): the defaults.
        let old: State = serde_json::from_str(r#"{"pinned_commands":[]}"#).unwrap();
        assert_eq!(old.quick_commands().len(), crate::commands::DEFAULT_QUICK.len());
        // Saved and read again, still none.
        let again: State = serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(again.quick_commands().is_empty());
    }

    #[test]
    fn only_the_state_changed_here_goes_over_the_file() {
        use crate::bookmarks::Bm;
        let p = |s: &str| PathBuf::from(s);
        let base = State { recents: vec![p("C:/a")], pinned_commands: vec!["x".into()], ..State::default() };
        // Another FileR added a bookmark, a recent place and a pinned command.
        let mut disk = base.clone();
        disk.bookmark_tree = Some(vec![Bm::Path(crate::bookmarks::Link::new(p("C:/other")))]);
        disk.recents = vec![p("C:/b"), p("C:/a")];
        disk.pinned_commands = vec!["x".into(), "y".into()];
        // This one only went to another folder and moved its window.
        let mut mine = base.clone();
        mine.recents = vec![p("C:/c"), p("C:/a")];
        mine.window = Some(WindowGeometry { pos: [1.0, 2.0], size: [3.0, 4.0], maximized: false, pos_px: None });
        let merged = merge_state(&disk, &mine, &base);
        assert_eq!(merged.bookmark_tree.as_ref().map(|t| t.len()), Some(1), "the other's bookmark stays");
        assert_eq!(merged.pinned_commands, vec!["x".to_string(), "y".to_string()]);
        assert_eq!(merged.recents, vec![p("C:/c"), p("C:/a"), p("C:/b")], "this one's recents first, then the other's");
        assert!(merged.window.is_some(), "this one's window place is saved");
        // Maps go key by key: views saved for different folders both stay.
        let view = crate::views::Saved { view: crate::views::View::default(), recursive: false };
        let mut disk = State::default();
        disk.saved_views.insert("c:/x".into(), (p("C:/x"), view.clone()));
        let mut mine = State::default();
        mine.saved_views.insert("c:/y".into(), (p("C:/y"), view.clone()));
        let merged = merge_state(&disk, &mine, &State::default());
        assert_eq!(merged.saved_views.len(), 2);
        // Removed here: removed from the file too.
        let base = merged.clone();
        let mut mine = merged.clone();
        mine.saved_views.remove("c:/x");
        assert_eq!(merge_state(&base, &mine, &base).saved_views.len(), 1);
    }

    #[test]
    fn recents_kept_for_the_session_stay_after_saves_that_do_not_change_them() {
        let p = |s: &str| PathBuf::from(s);
        // The file never holds them (saved without the recents).
        let disk = State { store_recents: StoreRecents::Session, ..State::default() };
        let base = disk.clone();
        let mut mine = base.clone();
        mine.recents = vec![p("C:/a"), p("C:/b")];
        let merged = merge_state(&disk, &mine, &base);
        assert_eq!(merged.recents, vec![p("C:/a"), p("C:/b")]);
        // Saved again with only a bookmark changed: the recents stay.
        let base = merged.clone();
        let mut mine = merged.clone();
        mine.pinned_commands = vec!["x".into()];
        let merged = merge_state(&disk, &mine, &base);
        assert_eq!(merged.recents, vec![p("C:/a"), p("C:/b")], "the recents of this session stay");
        assert_eq!(merged.pinned_commands, vec!["x".to_string()]);
        // Turned to keep them across runs, without going anywhere: saved.
        let base = merged.clone();
        let mine = State { store_recents: StoreRecents::Persistent, ..merged.clone() };
        let merged = merge_state(&disk, &mine, &base);
        assert_eq!(merged.recents, vec![p("C:/a"), p("C:/b")], "the recents of this session are saved");
    }

    #[test]
    fn a_file_written_wrong_is_kept_and_not_saved_over_with_the_defaults() {
        // Names of their own: the other tests share the files saved.
        let save = |name: &'static str| move |o: &Options| save_json(name, o);
        let base = Options { font_size: 17.0, show_hidden: true, ..Options::default() };
        let mine = Options { double_click_parent: true, ..base.clone() };

        // One entry of the wrong type: the others stay.
        let text = r#"{"font_size": 17.0, "show_hidden": true, "follow_system_theme": 5}"#;
        write_config("wrong_entry.json", text.into());
        let merged = save_merged("wrong_entry.json", &mine, |disk| merge_changes(disk, &mine, &base), save("wrong_entry.json")).unwrap();
        assert_eq!(merged.font_size, 17.0, "the entries that read are kept");
        assert!(merged.show_hidden);
        assert!(merged.double_click_parent, "this one's change is saved");
        assert_eq!(read_config("wrong_entry.json.bad").unwrap(), text, "set aside as it was");

        // Not JSON at all: what this FileR has is saved.
        write_config("not_json.json", "{ oops".into());
        let merged = save_merged("not_json.json", &mine, |disk| merge_changes(disk, &mine, &base), save("not_json.json")).unwrap();
        assert_eq!(merged, mine);
        assert_eq!(read_config("not_json.json.bad").unwrap(), "{ oops");
        let read: Options = load_json("not_json.json");
        assert_eq!(read, mine, "saved over the broken one");

        // Not there yet: the defaults with this one's changes.
        let merged = save_merged("missing.json", &mine, |disk| merge_changes(disk, &mine, &base), save("missing.json")).unwrap();
        assert!(merged.double_click_parent);
        assert!(read_config("missing.json.bad").is_err(), "nothing to set aside");
    }

    /// A picture drawn in the inspector may take 1 GiB unless another is
    /// chosen (the options saved before it was offered have none), told in
    /// GiB when whole (#623).
    #[test]
    fn the_preview_memory_is_a_gib_unless_chosen() {
        assert_eq!(Options::default().preview_mb, 1024);
        let read: Options = serde_json::from_str(r#"{"cache_mb": 512}"#).unwrap();
        assert_eq!(read.preview_mb, 1024);
        let read: Options = serde_json::from_str(r#"{"preview_mb": 4096}"#).unwrap();
        assert_eq!(read.preview_mb, 4096);
        assert_eq!((PREVIEW_MB_MIN, PREVIEW_MB_MAX), (512, 16384));
        assert_eq!([mib_text(512), mib_text(1024), mib_text(16384), mib_text(1536)], ["512 MiB", "1 GiB", "16 GiB", "1536 MiB"]);
    }

    /// The options in `name` as FileR loads them at startup, saved there.
    fn load_saving(name: &str) -> Options {
        Options::load_from(name, |o| save_json(name, o))
    }

    #[test]
    fn the_memory_for_thumbnails_is_256_mib_by_default() {
        assert_eq!(Options::default().cache_mb, 256);
        // Not there yet: the defaults, nothing saved and nothing to tell.
        let loaded = load_saving("i529_missing.json");
        assert_eq!((loaded.cache_mb, loaded.cache_mb_lowered_from), (256, None));
        assert!(read_config("i529_missing.json").is_err());
    }

    #[test]
    fn more_memory_for_thumbnails_than_the_default_is_lowered_once() {
        // Names of their own: the other tests share the files saved.
        // Saved before there were versions: more than 256 MiB lowered to
        // it (what it was kept, to be told), less kept as chosen; the other
        // options kept, and saved so.
        for (mb, to) in [(128, 128), (256, 256), (512, 256), (1024, 256), (2048, 256), (4096, 256)] {
            let name = format!("i529_{mb}.json");
            write_config(&name, format!(r#"{{"font_size": 12.0, "cache_mb": {mb}, "show_hidden": false}}"#));
            let loaded = load_saving(&name);
            assert_eq!(loaded.cache_mb, to, "{mb}");
            assert_eq!(loaded.cache_mb_lowered_from, (to < mb).then_some(mb), "{mb}: told");
            assert_eq!((loaded.font_size, loaded.show_hidden), (12.0, false), "{mb}");
            let saved: Options = load_json(&name);
            assert_eq!(saved, Options { cache_mb_lowered_from: None, ..loaded }, "{mb}: saved as loaded");
            assert!(read_config(&name).unwrap().contains("\"options_version\": 1"), "{mb}");
            // Started again: up to date already, nothing to tell.
            let again = load_saving(&name);
            assert_eq!((again.cache_mb, again.cache_mb_lowered_from), (to, None), "{mb}: started again");
        }

        // More chosen again afterwards, saved as an option changed: kept.
        let base = load_saving("i529_1024.json");
        let mine = Options { cache_mb: 2048, ..base.clone() };
        save_merged("i529_1024.json", &mine, |disk| merge_changes(disk, &mine, &base), |o| save_json("i529_1024.json", o)).unwrap();
        assert_eq!(load_saving("i529_1024.json").cache_mb, 2048);
        assert_eq!(load_saving("i529_1024.json").cache_mb, 2048, "and the next time");

        // Saved by a FileR of a later version: left as it is.
        write_config("i529_later.json", r#"{"cache_mb": 1024, "options_version": 7}"#.into());
        let later = load_saving("i529_later.json");
        assert_eq!((later.cache_mb, later.cache_mb_lowered_from), (1024, None));
        assert_eq!(read_config("i529_later.json").unwrap(), r#"{"cache_mb": 1024, "options_version": 7}"#, "not saved over");
    }

    #[test]
    fn options_saved_by_another_filer_keep_the_memory_for_thumbnails_lowered() {
        // Each FileR saves only what it changed: 1024 MiB chosen again in
        // one stays when another, which lowered it as well at startup,
        // saves another option.
        write_config("i529_two.json", r#"{"cache_mb": 1024}"#.into());
        let lowered = load_saving("i529_two.json");
        assert_eq!(lowered.cache_mb, 256);
        let save = |o: &Options| save_json("i529_two.json", o);
        let chosen = Options { cache_mb: 1024, ..lowered.clone() };
        save_merged("i529_two.json", &chosen, |disk| merge_changes(disk, &chosen, &lowered), save).unwrap();
        let mine = Options { show_hidden: false, ..lowered.clone() };
        let merged = save_merged("i529_two.json", &mine, |disk| merge_changes(disk, &mine, &lowered), save).unwrap();
        assert_eq!((merged.cache_mb, merged.show_hidden), (1024, false));
        let again = load_saving("i529_two.json");
        assert_eq!((again.cache_mb, again.cache_mb_lowered_from), (1024, None), "saved: kept");
    }

    #[test]
    fn options_not_saved_once_brought_up_to_date_are_brought_up_to_date_the_next_time() {
        // Could not be saved: started with them as they were, nothing told
        // (nothing lowered), and the file left for the next time.
        let text = r#"{"cache_mb": 2048}"#;
        write_config("i529_unsaved.json", text.into());
        let loaded = Options::load_from("i529_unsaved.json", |_| false);
        assert_eq!((loaded.cache_mb, loaded.cache_mb_lowered_from, loaded.options_version), (2048, None, 0));
        assert_eq!(read_config("i529_unsaved.json").unwrap(), text, "left as it was");
        let next = load_saving("i529_unsaved.json");
        assert_eq!((next.cache_mb, next.cache_mb_lowered_from), (256, Some(2048)), "saved the next time");
    }

    #[test]
    fn options_written_wrong_are_brought_up_to_date_as_well() {
        // One entry of the wrong type, read entry by entry: an entry not
        // there means what it means in a file read whole.
        write_config("i529_wrong.json", r#"{"cache_mb": 1024, "follow_system_theme": 5}"#.into());
        let loaded = load_saving("i529_wrong.json");
        assert_eq!((loaded.cache_mb, loaded.cache_mb_lowered_from), (256, Some(1024)));
    }

    #[test]
    fn tests_keep_away_from_the_users_settings() {
        let dir = config_dir().unwrap();
        assert!(dir.starts_with(std::env::temp_dir()), "{}", dir.display());
        assert_ne!(Some(dir), dirs::config_dir().map(|d| d.join("FileR")));
    }

    #[test]
    fn tests_save_the_settings_in_memory_and_leave_no_files() {
        // A name of its own: the other tests share the files saved.
        let saved = Options { show_hidden: true, font_size: 17.0, ..Options::default() };
        save_json("probe.json", &saved);
        let read: Options = load_json("probe.json");
        assert_eq!(read, saved, "read back as saved");
        assert!(!config_dir().unwrap().join("probe.json").exists(), "no file written");
    }

    #[test]
    fn a_window_place_is_read_in_pixels_and_from_older_files_in_points() {
        // Saved by an older version: points only, placed by those.
        let old: State = serde_json::from_str(r#"{"window":{"pos":[100.0,-800.0],"size":[1100.0,680.0],"maximized":false},"windows":[{"session":{"Panel":{"tabs":[],"active":0}},"pos":[40.0,-600.0],"size":[900.0,500.0]}]}"#).unwrap();
        let g = old.window.expect("read");
        assert_eq!(g.pos_px, None);
        assert_eq!(g.restore_at(), RestoreAt::Points([100.0, -800.0]));
        assert_eq!(old.windows[0].restore_at(), Some(RestoreAt::Points([40.0, -600.0])));
        // Saved now: the pixels win over the points, and older versions
        // still find the points.
        let g = WindowGeometry { pos: [64.0, -691.2], size: [1100.0, 680.0], maximized: true, pos_px: Some([80, -864]) };
        let text = serde_json::to_string(&g).unwrap();
        let again: WindowGeometry = serde_json::from_str(&text).unwrap();
        assert_eq!(again, g);
        assert_eq!(again.restore_at(), RestoreAt::Pixels([80, -864]));
        #[derive(Deserialize)]
        struct Older {
            pos: [f32; 2],
        }
        assert_eq!(serde_json::from_str::<Older>(&text).unwrap().pos, [64.0, -691.2]);
        let w = SavedWindow { session: SavedNode::Panel { tabs: Vec::new(), active: 0 }, pos: Some([10.0, 20.0]), size: None, pos_px: Some([-5, 7]), maximized: false };
        let w: SavedWindow = serde_json::from_str(&serde_json::to_string(&w).unwrap()).unwrap();
        assert_eq!(w.restore_at(), Some(RestoreAt::Pixels([-5, 7])));
        assert_eq!(SavedWindow { pos: None, pos_px: None, ..w.clone() }.restore_at(), None);
        // Maximized: written only then, and read as not from older files.
        assert!(!serde_json::to_string(&w).unwrap().contains("maximized"));
        let max: SavedWindow = serde_json::from_str(&serde_json::to_string(&SavedWindow { maximized: true, ..w }).unwrap()).unwrap();
        assert!(max.maximized);
        assert!(!old.windows[0].maximized);
        assert_eq!(points_to_px([10.0, -20.0], 1.25), [13, -25]);
    }
}
