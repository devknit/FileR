//! Command registry: every action reachable from hotkeys and the command
//! palette, with its category and default key bindings. Names and
//! descriptions are localized via `cmd.<id>` / `cmd.<id>.desc`.

use egui::{Key, Modifiers};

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
    pub keys: &'static [&'static str],
}

macro_rules! c {
    ($cmd:expr, $id:literal, $cat:ident, [$($k:literal),*]) => {
        Info { cmd: $cmd, id: $id, cat: Cat::$cat, keys: &[$($k),*] }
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
    c!(Cmd::Copy, "copy", Folder, ["Ctrl+C"]),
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
    for part in s.split('+') {
        match part {
            "Ctrl" => b.ctrl = true,
            "Shift" => b.shift = true,
            "Alt" => b.alt = true,
            "Comma" => key = Some(Key::Comma),
            "Plus" => key = Some(Key::Plus),
            "Minus" => key = Some(Key::Minus),
            "Equals" => key = Some(Key::Equals),
            "Space" => key = Some(Key::Space),
            "Enter" => key = Some(Key::Enter),
            "Backspace" => key = Some(Key::Backspace),
            "Delete" => key = Some(Key::Delete),
            "Insert" => key = Some(Key::Insert),
            "Tab" => key = Some(Key::Tab),
            "Left" => key = Some(Key::ArrowLeft),
            "Right" => key = Some(Key::ArrowRight),
            "Up" => key = Some(Key::ArrowUp),
            "Down" => key = Some(Key::ArrowDown),
            "PageUp" => key = Some(Key::PageUp),
            "PageDown" => key = Some(Key::PageDown),
            "Home" => key = Some(Key::Home),
            "End" => key = Some(Key::End),
            other => key = Key::from_name(other),
        }
    }
    b.key = key?;
    Some(b)
}

impl Binding {
    pub fn matches(&self, key: Key, m: Modifiers) -> bool {
        // A symbol may need Shift on the keyboard at hand ("=" and "+" on a
        // Japanese one): a binding without Shift accepts it either way.
        let symbol = matches!(key, Key::Equals | Key::Plus | Key::Minus | Key::Comma | Key::Period | Key::Colon | Key::Semicolon | Key::Slash | Key::Backslash | Key::Questionmark);
        let shift_ok = self.shift == m.shift || (symbol && !self.shift);
        self.key == key && self.ctrl == (m.ctrl || m.command) && shift_ok && self.alt == m.alt
    }
}

/// Finds the command bound to a key press.
pub fn lookup(key: Key, m: Modifiers) -> Option<Cmd> {
    ALL.iter()
        .find(|i| {
            i.keys
                .iter()
                .filter_map(|k| parse_binding(k))
                .any(|b| b.matches(key, m))
        })
        .map(|i| i.cmd)
}

/// Localized key chip text ("Ctrl+Shift+S").
pub fn chip(k: &str) -> String {
    k.replace("Comma", ",").replace("Plus", "+").replace("Minus", "-").replace("Equals", "=")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bindings_parse_and_resolve() {
        for i in ALL {
            for k in i.keys {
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
    fn ids_are_unique() {
        let mut ids: Vec<&str> = ALL.iter().map(|i| i.id).collect();
        ids.sort();
        let n = ids.len();
        ids.dedup();
        assert_eq!(ids.len(), n);
    }
}
