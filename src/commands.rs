//! Command registry: every action reachable from hotkeys and the command
//! palette, with its category and default key bindings. Names and
//! descriptions are localized via `cmd.<id>` / `cmd.<id>.desc`.

use egui::{Key, Modifiers};
use std::collections::BTreeMap;
use std::sync::RwLock;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cat {
    Quick,
    Folder,
    View,
    Sort,
    Inspector,
    Panels,
    Tabs,
    GoTo,
    Misc,
    Options,
    Scroll,
}

impl Cat {
    pub const ALL: [Cat; 11] = [
        Cat::Quick,
        Cat::Folder,
        Cat::View,
        Cat::Sort,
        Cat::Inspector,
        Cat::Panels,
        Cat::Tabs,
        Cat::GoTo,
        Cat::Misc,
        Cat::Options,
        Cat::Scroll,
    ];

    pub fn key(self) -> &'static str {
        match self {
            Cat::Quick => "cat.quick",
            Cat::Folder => "cat.folder",
            Cat::View => "cat.view",
            Cat::Sort => "cat.sort",
            Cat::Inspector => "cat.inspector",
            Cat::Panels => "cat.panels",
            Cat::Tabs => "cat.tabs",
            Cat::GoTo => "cat.goto",
            Cat::Misc => "cat.misc",
            Cat::Options => "cat.options",
            Cat::Scroll => "cat.scroll",
        }
    }

    pub fn glyph(self) -> char {
        use crate::theme::glyph::*;
        match self {
            Cat::Quick => STAR_FILLED,
            Cat::Folder => FOLDER,
            Cat::View => IMAGE,
            Cat::Sort => SORT,
            Cat::Inspector => INSPECTOR,
            Cat::Panels => SPLIT_RIGHT,
            Cat::Tabs => TABS,
            Cat::GoTo => GOTO,
            Cat::Misc => MISC,
            Cat::Options => SETTINGS,
            Cat::Scroll => SCROLL,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Cmd {
    // Quick
    ToggleSubfolders,
    ToggleInspector,
    SplitRight,
    SplitBottom,
    NewTab,
    CloseTab,
    Options,
    OpenFileExplorer,
    OpenConsole,
    ToggleExtensions,
    ToggleHidden,
    ToggleSystem,
    // Folder
    Activate,
    ToggleCursorSelection,
    OpenInNewTab,
    OpenInRightSplit,
    OpenInBottomSplit,
    OpenInNewWindow,
    TreeOpen,
    TreeClose,
    TreeOpenAll,
    FolderDropdown,
    TypesDropdown,
    Back,
    Forward,
    Up,
    AddressBar,
    Properties,
    ContextMenu,
    Copy,
    Cut,
    Paste,
    Delete,
    DeletePermanently,
    Rename,
    NewFolder,
    SelectAll,
    CopyPath,
    ToggleBookmark,
    BookmarkSelection,
    Refresh,
    // View
    ViewDetails,
    ViewTree,
    ViewList,
    ViewMediumIcons,
    ViewLargeIcons,
    ViewXlIcons,
    ZoomIn,
    ZoomOut,
    // Sort
    SortName,
    SortType,
    SortModified,
    SortSize,
    SortReverse,
    CycleFoldersOrder,
    ToggleFolders,
    ToggleFiles,
    // Inspector
    ToggleInspectorLayout,
    // Panels
    NextPanel,
    PrevPanel,
    PanelLeft,
    PanelRight,
    PanelAbove,
    PanelBelow,
    ClosePanel,
    // Tabs
    NextTab,
    PrevTab,
    ShiftTabLeft,
    ShiftTabRight,
    TabMenu,
    DuplicateTab,
    DuplicateTabNewWindow,
    ToggleTabLock,
    CloseOtherTabs,
    CloseLeftTabs,
    CloseRightTabs,
    CloseAllTabs,
    ReopenClosedTab,
    SelectTab(u8),
    // GoTo
    GoTo,
    Commands,
    // Misc
    NewWindow,
    CloseWindow,
    Quit,
    SizeAllColumnsToFit,
    ResetView,
    SetDefaultView,
    ResetDefaultView,
    ClearFolderViews,
    MinimizeWindow,
    ToggleFullscreen,
    ToggleQuickAccess,
    OpenConfigFolder,
    CheckUpdates,
    GoogleDrive,
    QuitGoogleDrive,
    UninstallGoogleDrive,
    // Options
    ResetFontSize,
    FontSizeUp,
    FontSizeDown,
    // Scroll
    ScrollSelectUp,
    ScrollSelectDown,
    SelectFirst,
    SelectLast,
}

pub struct Info {
    pub cmd: Cmd,
    pub id: &'static str,
    pub cat: Cat,
    /// The keys it has unless the user set others (`keys`).
    pub defaults: &'static [&'static str],
}

macro_rules! c {
    ($cmd:expr, $id:literal, $cat:ident, [$($k:literal),*]) => {
        Info { cmd: $cmd, id: $id, cat: Cat::$cat, defaults: &[$($k),*] }
    };
}

pub static ALL: &[Info] = &[
    c!(Cmd::ToggleSubfolders, "toggle_subfolders", Quick, ["Ctrl+E"]),
    c!(Cmd::ToggleInspector, "toggle_inspector", Quick, ["Space"]),
    c!(Cmd::SplitRight, "split_right", Quick, ["Ctrl+Shift+S"]),
    c!(Cmd::SplitBottom, "split_bottom", Quick, ["Ctrl+S"]),
    c!(Cmd::NewTab, "new_tab", Quick, ["Ctrl+T"]),
    c!(Cmd::CloseTab, "close_tab", Quick, ["Ctrl+W", "Ctrl+F4"]),
    c!(Cmd::Options, "options", Quick, ["Ctrl+Comma"]),
    c!(Cmd::OpenFileExplorer, "open_file_explorer", Quick, []),
    c!(Cmd::OpenConsole, "open_console", Quick, []),
    c!(Cmd::ToggleExtensions, "toggle_extensions", Quick, []),
    c!(Cmd::ToggleHidden, "toggle_hidden", Quick, ["Ctrl+H"]),
    c!(Cmd::ToggleSystem, "toggle_system", Quick, []),
    c!(Cmd::Activate, "activate", Folder, ["Enter"]),
    c!(Cmd::ToggleCursorSelection, "toggle_cursor_selection", Folder, ["Ctrl+Space"]),
    c!(Cmd::OpenInNewTab, "open_in_new_tab", Folder, ["Ctrl+Enter"]),
    c!(Cmd::OpenInRightSplit, "open_in_right_split", Folder, ["Ctrl+Shift+Enter"]),
    c!(Cmd::OpenInBottomSplit, "open_in_bottom_split", Folder, []),
    c!(Cmd::OpenInNewWindow, "open_in_new_window", Folder, []),
    c!(Cmd::TreeOpen, "tree_open", Folder, ["Right"]),
    c!(Cmd::TreeClose, "tree_close", Folder, ["Left"]),
    c!(Cmd::TreeOpenAll, "tree_open_all", Folder, ["Shift+Right"]),
    c!(Cmd::FolderDropdown, "folder_dropdown", Folder, ["Alt+Down"]),
    c!(Cmd::TypesDropdown, "types_dropdown", Folder, ["Alt+T"]),
    c!(Cmd::Back, "back", Folder, ["Alt+Left", "MouseX1"]),
    c!(Cmd::Forward, "forward", Folder, ["Alt+Right", "MouseX2"]),
    c!(Cmd::Up, "up", Folder, ["Alt+Up", "Backspace"]),
    c!(Cmd::AddressBar, "address_bar", Folder, ["Ctrl+L", "Alt+D"]),
    c!(Cmd::Properties, "properties", Folder, ["Alt+Enter"]),
    c!(Cmd::ContextMenu, "context_menu", Folder, ["Shift+F10", "Apps"]),
    c!(Cmd::Copy, "copy", Folder, ["Ctrl+C", "Ctrl+Insert"]),
    c!(Cmd::Cut, "cut", Folder, ["Ctrl+X"]),
    c!(Cmd::Paste, "paste", Folder, ["Ctrl+V", "Shift+Insert"]),
    c!(Cmd::Delete, "delete", Folder, ["Delete"]),
    c!(Cmd::DeletePermanently, "delete_permanently", Folder, ["Shift+Delete"]),
    c!(Cmd::Rename, "rename", Folder, ["F2"]),
    c!(Cmd::NewFolder, "new_folder", Folder, ["Ctrl+Shift+N"]),
    c!(Cmd::SelectAll, "select_all", Folder, ["Ctrl+A"]),
    c!(Cmd::CopyPath, "copy_path", Folder, ["Ctrl+Shift+C"]),
    c!(Cmd::ToggleBookmark, "toggle_bookmark", Folder, []),
    c!(Cmd::BookmarkSelection, "bookmark_selection", Folder, []),
    c!(Cmd::Refresh, "refresh", Folder, ["F5"]),
    c!(Cmd::ViewDetails, "view_details", View, ["Ctrl+Shift+1"]),
    c!(Cmd::ViewTree, "view_tree", View, ["Ctrl+Shift+2"]),
    c!(Cmd::ViewList, "view_list", View, ["Ctrl+Shift+3"]),
    c!(Cmd::ViewMediumIcons, "view_medium_icons", View, ["Ctrl+Shift+4"]),
    c!(Cmd::ViewLargeIcons, "view_large_icons", View, ["Ctrl+Shift+5"]),
    c!(Cmd::ViewXlIcons, "view_xl_icons", View, ["Ctrl+Shift+6"]),
    c!(Cmd::ZoomIn, "zoom_in", View, ["Ctrl+MouseWheelUp"]),
    c!(Cmd::ZoomOut, "zoom_out", View, ["Ctrl+MouseWheelDown"]),
    c!(Cmd::SortName, "sort_name", Sort, []),
    c!(Cmd::SortType, "sort_type", Sort, []),
    c!(Cmd::SortModified, "sort_modified", Sort, []),
    c!(Cmd::SortSize, "sort_size", Sort, []),
    c!(Cmd::SortReverse, "sort_reverse", Sort, []),
    c!(Cmd::CycleFoldersOrder, "cycle_folders_order", Sort, []),
    c!(Cmd::ToggleFolders, "toggle_folders", Folder, []),
    c!(Cmd::ToggleFiles, "toggle_files", Folder, []),
    c!(Cmd::ToggleInspectorLayout, "toggle_inspector_layout", Inspector, ["Shift+Space"]),
    c!(Cmd::NextPanel, "next_panel", Panels, ["Tab"]),
    c!(Cmd::PrevPanel, "prev_panel", Panels, ["Shift+Tab"]),
    c!(Cmd::PanelLeft, "panel_left", Panels, []),
    c!(Cmd::PanelRight, "panel_right", Panels, []),
    c!(Cmd::PanelAbove, "panel_above", Panels, []),
    c!(Cmd::PanelBelow, "panel_below", Panels, []),
    c!(Cmd::ClosePanel, "close_panel", Panels, []),
    c!(Cmd::NextTab, "next_tab", Tabs, ["Ctrl+Tab", "Ctrl+PageDown"]),
    c!(Cmd::PrevTab, "prev_tab", Tabs, ["Ctrl+Shift+Tab", "Ctrl+PageUp"]),
    c!(Cmd::ShiftTabLeft, "shift_tab_left", Tabs, ["Ctrl+Shift+PageUp"]),
    c!(Cmd::ShiftTabRight, "shift_tab_right", Tabs, ["Ctrl+Shift+PageDown"]),
    c!(Cmd::TabMenu, "tab_menu", Tabs, ["Ctrl+Shift+Down", "MouseRight"]),
    c!(Cmd::DuplicateTab, "duplicate_tab", Tabs, []),
    c!(Cmd::DuplicateTabNewWindow, "duplicate_tab_new_window", Tabs, []),
    c!(Cmd::ToggleTabLock, "toggle_tab_lock", Tabs, ["MouseDoubleClick"]),
    c!(Cmd::CloseOtherTabs, "close_other_tabs", Tabs, []),
    c!(Cmd::CloseLeftTabs, "close_left_tabs", Tabs, []),
    c!(Cmd::CloseRightTabs, "close_right_tabs", Tabs, []),
    c!(Cmd::CloseAllTabs, "close_all_tabs", Tabs, ["Ctrl+Shift+W"]),
    c!(Cmd::ReopenClosedTab, "reopen_closed_tab", Tabs, ["Ctrl+Shift+T"]),
    c!(Cmd::SelectTab(1), "select_tab_1", Tabs, ["Ctrl+1"]),
    c!(Cmd::SelectTab(2), "select_tab_2", Tabs, ["Ctrl+2"]),
    c!(Cmd::SelectTab(3), "select_tab_3", Tabs, ["Ctrl+3"]),
    c!(Cmd::SelectTab(4), "select_tab_4", Tabs, ["Ctrl+4"]),
    c!(Cmd::SelectTab(5), "select_tab_5", Tabs, ["Ctrl+5"]),
    c!(Cmd::SelectTab(6), "select_tab_6", Tabs, ["Ctrl+6"]),
    c!(Cmd::SelectTab(7), "select_tab_7", Tabs, ["Ctrl+7"]),
    c!(Cmd::SelectTab(8), "select_tab_8", Tabs, ["Ctrl+8"]),
    c!(Cmd::GoTo, "goto", GoTo, ["Ctrl+P", "F4"]),
    c!(Cmd::Commands, "commands", GoTo, ["Ctrl+Shift+P"]),
    c!(Cmd::NewWindow, "new_window", Misc, ["Ctrl+N"]),
    c!(Cmd::CloseWindow, "close_window", Misc, ["Alt+F4"]),
    c!(Cmd::Quit, "quit", Misc, []),
    c!(Cmd::SizeAllColumnsToFit, "size_all_columns_to_fit", View, ["Ctrl+Equals"]),
    c!(Cmd::ResetView, "reset_view", View, []),
    c!(Cmd::SetDefaultView, "set_default_view", View, []),
    c!(Cmd::ResetDefaultView, "reset_default_view", View, []),
    c!(Cmd::ClearFolderViews, "clear_folder_views", View, []),
    c!(Cmd::MinimizeWindow, "minimize_window", Misc, ["Alt+M"]),
    c!(Cmd::ToggleFullscreen, "toggle_fullscreen", Misc, ["F11"]),
    c!(Cmd::ToggleQuickAccess, "toggle_quick_access", Misc, ["Ctrl+B"]),
    c!(Cmd::OpenConfigFolder, "open_config_folder", Misc, []),
    c!(Cmd::CheckUpdates, "check_updates", Misc, []),
    c!(Cmd::GoogleDrive, "google_drive", Misc, []),
    c!(Cmd::QuitGoogleDrive, "quit_google_drive", Misc, []),
    c!(Cmd::UninstallGoogleDrive, "uninstall_google_drive", Misc, []),
    c!(Cmd::ResetFontSize, "reset_font_size", Options, ["Ctrl+0"]),
    c!(Cmd::FontSizeUp, "font_size_up", Options, ["Ctrl+Plus"]),
    c!(Cmd::FontSizeDown, "font_size_down", Options, ["Ctrl+Minus"]),
    c!(Cmd::ScrollSelectUp, "scroll_select_up", Scroll, ["PageUp", "Ctrl+U"]),
    c!(Cmd::ScrollSelectDown, "scroll_select_down", Scroll, ["PageDown", "Ctrl+D"]),
    c!(Cmd::SelectFirst, "select_first", Scroll, ["Home"]),
    c!(Cmd::SelectLast, "select_last", Scroll, ["End"]),
];

/// Commands shown in the "Quick" section by default.
pub const DEFAULT_QUICK: &[&str] = &[
    "toggle_subfolders",
    "toggle_inspector",
    "split_right",
    "split_bottom",
    "new_tab",
    "close_tab",
    "options",
    "open_file_explorer",
    "open_console",
    "toggle_extensions",
    "toggle_hidden",
    "toggle_system",
];

pub fn info(cmd: Cmd) -> &'static Info {
    ALL.iter().find(|i| i.cmd == cmd).expect("registered command")
}

pub fn by_id(id: &str) -> Option<&'static Info> {
    ALL.iter().find(|i| i.id == id)
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Binding {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: Key,
}

pub fn parse_binding(s: &str) -> Option<Binding> {
    let mut b = Binding {
        ctrl: false,
        shift: false,
        alt: false,
        key: Key::Escape,
    };
    let mut key = None;
    // Modifiers first, then one key (a part that is neither: not a binding).
    for part in s.split('+') {
        if key.is_some() {
            return None;
        }
        if part.eq_ignore_ascii_case("Ctrl") {
            b.ctrl = true;
        } else if part.eq_ignore_ascii_case("Shift") {
            b.shift = true;
        } else if part.eq_ignore_ascii_case("Alt") {
            b.alt = true;
        } else {
            key = Some(Key::from_name(part).or_else(|| Key::ALL.iter().copied().find(|k| k.name().eq_ignore_ascii_case(part)))?);
        }
    }
    b.key = key?;
    Some(b)
}

impl Binding {
    pub fn matches(&self, key: Key, m: Modifiers) -> bool {
        // A symbol may need Shift on the keyboard at hand ("=" and "+" on a
        // Japanese one): a binding without Shift accepts it either way.
        let symbol = is_symbol(key);
        let shift_ok = self.shift == m.shift || (symbol && !self.shift);
        self.key == key && self.ctrl == (m.ctrl || m.command) && shift_ok && self.alt == m.alt
    }
}

/// Finds the command bound to a key press.
pub fn lookup(key: Key, m: Modifiers) -> Option<Cmd> {
    lookup_in(&USER_KEYS.read().unwrap_or_else(|e| e.into_inner()), key, m)
}

/// `lookup` with the keys set in `map`.
fn lookup_in(map: &BTreeMap<String, Vec<String>>, key: Key, m: Modifiers) -> Option<Cmd> {
    ALL.iter().find(|i| keys_in(map, i.cmd).iter().filter_map(|k| parse_binding(k)).any(|b| b.matches(key, m))).map(|i| i.cmd)
}

/// The keys the user set, by command id (`Options::key_bindings`).
static USER_KEYS: RwLock<BTreeMap<String, Vec<String>>> = RwLock::new(BTreeMap::new());

/// Takes on the keys the user set (from the options).
pub fn set_user_keys(map: &BTreeMap<String, Vec<String>>) {
    *USER_KEYS.write().unwrap_or_else(|e| e.into_inner()) = map.clone();
}

/// A key not changed here: mouse buttons, the wheel and the menu key.
pub fn is_fixed(k: &str) -> bool {
    k.contains("Mouse") || k == "Apps"
}

/// The keys of a command: those the user set in place of its keyboard
/// keys (the ones that are keys, each once), then its fixed ones.
pub fn keys(cmd: Cmd) -> Vec<String> {
    keys_in(&USER_KEYS.read().unwrap_or_else(|e| e.into_inner()), cmd)
}

/// `keys` with the keys set in `map`.
fn keys_in(map: &BTreeMap<String, Vec<String>>, cmd: Cmd) -> Vec<String> {
    let i = info(cmd);
    match map.get(i.id) {
        Some(list) => {
            let mut out: Vec<String> = Vec::new();
            for k in list.iter().filter_map(|k| normalize(k)) {
                if !out.contains(&k) {
                    out.push(k);
                }
            }
            out.extend(i.defaults.iter().filter(|k| is_fixed(k)).map(|k| k.to_string()));
            out
        }
        None => i.defaults.iter().map(|k| k.to_string()).collect(),
    }
}

/// The keyboard keys of a command (those that can be changed).
pub fn keyboard_keys(cmd: Cmd) -> Vec<String> {
    keys(cmd).into_iter().filter(|k| !is_fixed(k)).collect()
}

/// The keyboard keys a command has unless the user set others.
pub fn default_keyboard_keys(cmd: Cmd) -> Vec<String> {
    info(cmd).defaults.iter().filter(|k| !is_fixed(k)).map(|k| k.to_string()).collect()
}

/// The key chips of a command, in its order.
pub fn chips(cmd: Cmd) -> Vec<String> {
    keys(cmd).iter().map(|k| chip(k)).collect()
}

/// The first key chip of a command ("" without keys).
pub fn first_chip(cmd: Cmd) -> String {
    keys(cmd).first().map(|k| chip(k)).unwrap_or_default()
}

/// The key list of a command, set by the user: the same as its defaults
/// takes the setting away.
pub fn set_keys(map: &mut BTreeMap<String, Vec<String>>, cmd: Cmd, list: Vec<String>) {
    let id = info(cmd).id;
    if list == default_keyboard_keys(cmd) {
        map.remove(id);
    } else {
        map.insert(id.to_string(), list);
    }
}

/// Takes a key (and any spelled otherwise that the same press runs) from a
/// command.
pub fn remove_key(map: &mut BTreeMap<String, Vec<String>>, cmd: Cmd, k: &str) {
    let Some(b) = parse_binding(k) else { return };
    let list = keys_in(map, cmd).into_iter().filter(|o| !is_fixed(o)).filter(|o| !parse_binding(o).is_some_and(|o| o.same_press(&b))).collect();
    set_keys(map, cmd, list);
}

/// Adds a key to a command.
pub fn add_key(map: &mut BTreeMap<String, Vec<String>>, cmd: Cmd, k: &str) {
    let mut list: Vec<String> = keys_in(map, cmd).into_iter().filter(|o| !is_fixed(o)).collect();
    if !list.iter().any(|o| o == k) {
        list.push(k.to_string());
    }
    set_keys(map, cmd, list);
}

/// A key in one spelling ("Ctrl+Shift+Alt+Key"), or None if it is not one.
pub fn normalize(s: &str) -> Option<String> {
    if is_fixed(s) {
        return None;
    }
    parse_binding(s.trim()).map(|b| b.name())
}

/// The commands other than `cmd` that a key would also run.
pub fn conflicts(k: &str, cmd: Cmd) -> Vec<Cmd> {
    conflicts_in(&USER_KEYS.read().unwrap_or_else(|e| e.into_inner()), k, cmd)
}

/// `conflicts` with the keys set in `map`.
fn conflicts_in(map: &BTreeMap<String, Vec<String>>, k: &str, cmd: Cmd) -> Vec<Cmd> {
    let Some(b) = parse_binding(k) else { return Vec::new() };
    ALL.iter()
        .filter(|i| i.cmd != cmd)
        .filter(|i| keys_in(map, i.cmd).iter().filter_map(|k| parse_binding(k)).any(|o| o.same_press(&b)))
        .map(|i| i.cmd)
        .collect()
}

impl Binding {
    /// "Ctrl+Shift+Alt+Key", as `parse_binding` reads it.
    pub fn name(&self) -> String {
        let mut s = String::new();
        if self.ctrl {
            s.push_str("Ctrl+");
        }
        if self.shift {
            s.push_str("Shift+");
        }
        if self.alt {
            s.push_str("Alt+");
        }
        s.push_str(self.key.name());
        s
    }

    /// Both are matched by the same key press.
    fn same_press(&self, o: &Binding) -> bool {
        let m = Modifiers { ctrl: o.ctrl, shift: o.shift, alt: o.alt, ..Default::default() };
        self.matches(o.key, m) || o.matches(self.key, Modifiers { ctrl: self.ctrl, shift: self.shift, alt: self.alt, ..Default::default() })
    }

    /// A key that types a character: without Ctrl or Alt it goes to the
    /// filter (or the jump to a name), not to a command.
    pub fn types_text(&self) -> bool {
        !self.ctrl && !self.alt && (is_symbol(self.key) || self.key.name().len() == 1)
    }

    /// The listing takes the key itself in some views (moving the cursor,
    /// Escape, F10): a command on it may not run there.
    pub fn taken_by_listing(&self) -> bool {
        let plain = !self.ctrl && !self.shift && !self.alt;
        match self.key {
            Key::ArrowUp | Key::ArrowDown | Key::ArrowLeft | Key::ArrowRight | Key::Home | Key::End => !self.alt,
            Key::PageUp | Key::PageDown => !self.alt && !self.ctrl,
            Key::Escape | Key::F10 => plain,
            _ => false,
        }
    }

    /// The binding of a key press, as the user means it: a symbol typed
    /// with Shift ("+" on a Japanese keyboard) without Shift; a digit or a
    /// letter typed with Shift as the key pressed ("!" is Shift+1).
    pub fn from_press(key: Key, physical: Option<Key>, m: Modifiers) -> Option<Binding> {
        if matches!(key, Key::Escape) && !m.ctrl && !m.alt && !m.shift && !m.command {
            return None;
        }
        let key = match physical {
            Some(p) if p != key && p.name().len() == 1 && m.shift => p,
            _ => key,
        };
        let symbol = is_symbol(key);
        Some(Binding { ctrl: m.ctrl || m.command, shift: m.shift && !symbol, alt: m.alt, key })
    }
}

fn is_symbol(key: Key) -> bool {
    matches!(
        key,
        Key::Equals
            | Key::Plus
            | Key::Minus
            | Key::Comma
            | Key::Period
            | Key::Colon
            | Key::Semicolon
            | Key::Slash
            | Key::Backslash
            | Key::Questionmark
            | Key::Exclamationmark
            | Key::Pipe
            | Key::OpenBracket
            | Key::CloseBracket
            | Key::OpenCurlyBracket
            | Key::CloseCurlyBracket
            | Key::Backtick
            | Key::Quote
    )
}

/// Localized key chip text ("Ctrl+Shift+S", "Ctrl+=").
pub fn chip(k: &str) -> String {
    k.split('+')
        .map(|part| match Key::from_name(part) {
            Some(Key::Minus) => "-".to_string(),
            Some(Key::Quote) => "'".to_string(),
            Some(key) if is_symbol(key) => key.symbol_or_name().to_string(),
            _ => part.to_string(),
        })
        .collect::<Vec<_>>()
        .join("+")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_parse_and_resolve() {
        for i in ALL {
            for k in i.defaults {
                if k.starts_with("Mouse") || k.contains("MouseWheel") || *k == "Apps" {
                    continue;
                }
                assert!(parse_binding(k).is_some(), "cannot parse {k} for {}", i.id);
            }
        }
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Default::default() };
        assert_eq!(lookup(Key::S, ctrl_shift), Some(Cmd::SplitRight));
        let ctrl = Modifiers { ctrl: true, ..Default::default() };
        assert_eq!(lookup(Key::S, ctrl), Some(Cmd::SplitBottom));
        assert_eq!(lookup(Key::Num3, ctrl), Some(Cmd::SelectTab(3)));
        assert_eq!(lookup(Key::Space, Modifiers::NONE), Some(Cmd::ToggleInspector));
        assert_eq!(lookup(Key::Space, Modifiers::SHIFT), Some(Cmd::ToggleInspectorLayout));
    }

    #[test]
    fn symbols_typed_with_shift_still_match() {
        // "=" and "+" need Shift on a Japanese keyboard.
        let ctrl = Modifiers { ctrl: true, ..Default::default() };
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Default::default() };
        assert_eq!(lookup(Key::Equals, ctrl), Some(Cmd::SizeAllColumnsToFit));
        assert_eq!(lookup(Key::Equals, ctrl_shift), Some(Cmd::SizeAllColumnsToFit));
        assert_eq!(lookup(Key::Plus, ctrl_shift), Some(Cmd::FontSizeUp));
        // Letters keep telling Shift apart.
        assert_eq!(lookup(Key::S, ctrl_shift), Some(Cmd::SplitRight));
    }

    #[test]
    fn default_keys_are_spelled_as_they_are_saved() {
        for i in ALL {
            for k in i.defaults.iter().filter(|k| !is_fixed(k)) {
                assert_eq!(normalize(k).as_deref(), Some(*k), "{}", i.id);
            }
        }
        assert_eq!(normalize("shift+ctrl+s").as_deref(), Some("Ctrl+Shift+S"));
        assert_eq!(normalize("Ctrl+S+T"), None);
        assert_eq!(normalize("Shift+Ctrl+S").as_deref(), Some("Ctrl+Shift+S"));
        assert_eq!(normalize("Ctrl+"), None);
        assert_eq!(normalize("Ctrl+MouseX1"), None);
        assert_eq!(normalize("Ctrl+Nothing"), None);
    }

    #[test]
    fn keys_set_by_the_user_replace_the_keyboard_keys_only() {
        let ctrl = Modifiers { ctrl: true, ..Default::default() };
        let mut map = BTreeMap::new();
        // Back: Alt+Left and the mouse's back button by default.
        add_key(&mut map, Cmd::Back, "Ctrl+J");
        assert_eq!(keys_in(&map, Cmd::Back), ["Alt+Left", "Ctrl+J", "MouseX1"]);
        assert_eq!(lookup_in(&map, Key::J, ctrl), Some(Cmd::Back));
        remove_key(&mut map, Cmd::Back, "Alt+Left");
        assert_eq!(keys_in(&map, Cmd::Back), ["Ctrl+J", "MouseX1"]);
        assert_eq!(lookup_in(&map, Key::ArrowLeft, Modifiers::ALT), None);
        // Back to the defaults: nothing kept for it.
        remove_key(&mut map, Cmd::Back, "Ctrl+J");
        add_key(&mut map, Cmd::Back, "Alt+Left");
        assert!(map.is_empty());
        // No keys at all is kept as such.
        remove_key(&mut map, Cmd::Rename, "F2");
        assert_eq!(map.get("rename"), Some(&Vec::new()));
        assert_eq!(lookup_in(&map, Key::F2, Modifiers::NONE), None);
        // Written by hand: keys that are not keys are left out, ids that are
        // not commands do nothing.
        let mut map = BTreeMap::new();
        map.insert("refresh".to_string(), vec!["Ctrl+R".to_string(), "Nonsense".to_string(), "Ctrl+R".to_string()]);
        map.insert("no_such_command".to_string(), vec!["F5".to_string()]);
        assert_eq!(keys_in(&map, Cmd::Refresh), ["Ctrl+R"]);
        assert_eq!(lookup_in(&map, Key::R, ctrl), Some(Cmd::Refresh));
        assert_eq!(lookup_in(&map, Key::F5, Modifiers::NONE), None);
    }

    #[test]
    fn a_key_of_another_command_is_a_conflict() {
        let mut map = BTreeMap::new();
        assert_eq!(conflicts_in(&map, "Ctrl+C", Cmd::Refresh), [Cmd::Copy]);
        assert_eq!(conflicts_in(&map, "Ctrl+C", Cmd::Copy), []);
        // "=" and "+" match with or without Shift.
        assert_eq!(conflicts_in(&map, "Ctrl+Shift+Equals", Cmd::Refresh), [Cmd::SizeAllColumnsToFit]);
        remove_key(&mut map, Cmd::Copy, "Ctrl+C");
        assert!(conflicts_in(&map, "Ctrl+C", Cmd::Refresh).is_empty());
    }

    #[test]
    fn key_presses_become_bindings() {
        let shift = Modifiers::SHIFT;
        let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Default::default() };
        let name = |k, p, m| Binding::from_press(k, p, m).map(|b| b.name());
        assert_eq!(name(Key::S, Some(Key::S), ctrl_shift).as_deref(), Some("Ctrl+Shift+S"));
        // "+" typed with Shift on a Japanese keyboard: without Shift.
        assert_eq!(name(Key::Plus, Some(Key::Semicolon), ctrl_shift).as_deref(), Some("Ctrl+Plus"));
        // "!" is Shift+1: the key pressed.
        assert_eq!(name(Key::Exclamationmark, Some(Key::Num1), ctrl_shift).as_deref(), Some("Ctrl+Shift+1"));
        assert_eq!(name(Key::Escape, None, Modifiers::NONE), None);
        assert_eq!(name(Key::Escape, None, shift).as_deref(), Some("Shift+Escape"));
        let b = |s| parse_binding(s).unwrap();
        assert!(b("J").types_text());
        assert!(b("Shift+J").types_text());
        assert!(!b("Ctrl+J").types_text());
        assert!(!b("F6").types_text());
        assert!(!b("Space").types_text());
        assert!(b("Ctrl+Down").taken_by_listing());
        assert!(!b("Alt+Down").taken_by_listing());
        assert!(!b("Ctrl+PageDown").taken_by_listing());
        assert!(!b("Shift+Escape").taken_by_listing());
    }

    #[test]
    fn chips_show_symbols() {
        assert_eq!(chip("Ctrl+Plus"), "Ctrl++");
        assert_eq!(chip("Ctrl+Minus"), "Ctrl+-");
        assert_eq!(chip("Ctrl+Comma"), "Ctrl+,");
        assert_eq!(chip("Ctrl+Shift+Down"), "Ctrl+Shift+Down");
        assert_eq!(chip("Ctrl+MouseWheelUp"), "Ctrl+MouseWheelUp");
    }

    #[test]
    fn ids_are_unique() {
        let mut ids: Vec<&str> = ALL.iter().map(|i| i.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }
}
