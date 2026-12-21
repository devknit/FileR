//! Application state; commands run in `exec`, the keyboard in `input`.
//! Rendering lives in `ui_chrome`, `ui_panel` and `ui_popups`.
//! What the application does to bookmarks, files, the shell's context
//! menu, tabs and panels, closing windows and dragged files is in `app/`.

use crate::commands::{self, Cmd};
use crate::folder_stats::FolderStats;
use crate::fsutil;
#[cfg(test)]
use crate::fsutil::test_dirs as dirs;
use crate::i18n::{self, tr, trf};
use crate::icons::IconCache;
use crate::inspector::Inspector;
use crate::layout::Node;
use crate::ops::{self, Job, OpKind};
use crate::palette::PaletteState;
use crate::platform::{self, DriveInfo};
use crate::settings::{NewTabShow, NewWindowShow, Options, Startup, State, ViewMode};
use crate::widgets;
use crate::shell_menu::{MenuService, Reply, Target};
use crate::tab::{ListOptions, SortKey, Tab};
use crate::theme::{self, Palette};
use egui::{Context, Modifiers, Pos2, Rect};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

mod bookmark_ops;
mod closing;
mod context_menu;
mod drag;
mod file_ops;
mod tabs;

#[cfg(test)]
pub(crate) use context_menu::OWN_MENU;

#[cfg(test)]
pub(crate) use file_ops::CHECKING_AFTER;

pub const TITLE_H: f32 = 36.0;
pub const TOOLBAR_H: f32 = 30.0;
pub const HEADER_H: f32 = 28.0;
pub const BOTTOM_H: f32 = 36.0;
pub const VK_V: i32 = 0x56;
pub const VK_INSERT: i32 = 0x2D;
pub const VK_DELETE: i32 = 0x2E;

pub struct Panel {
    pub id: u64,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub inspector: Option<Inspector>,
    /// The inspector last closed: how it showed files, for when it opens
    /// again.
    closed_inspector: Option<Inspector>,
    /// Where the inspector was (None: closed; else whether below) before it
    /// was last opened, closed or moved, until the window is fitted to it
    /// (see `App::fit_window_to_inspectors`).
    inspector_was: Option<Option<bool>>,
    /// The window grew for the inspector open (see `Grown`).
    grown: Option<Grown>,
    /// Rows per column (list view) / columns per row (icon views) from the last frame.
    pub grid: (usize, usize),
    pub page_rows: usize,
    /// What the pointer does in the listing.
    pub pointer: crate::ui_panel::Pointer,
}

impl Panel {
    pub fn new(tab: Tab) -> Self {
        Self {
            id: crate::tab::next_id(),
            tabs: vec![tab],
            active: 0,
            inspector: None,
            closed_inspector: None,
            inspector_was: None,
            grown: None,
            grid: (1, 1),
            page_rows: 20,
            pointer: Default::default(),
        }
    }

    /// Shows the inspector below the listing or to its right; closes it when
    /// it is there already.
    pub fn toggle_inspector(&mut self, below: bool) {
        self.note_inspector();
        match &mut self.inspector {
            Some(i) if i.below == below => self.close_inspector(),
            Some(i) => i.below = below,
            None => {
                let mut i = self.closed_inspector.take().unwrap_or_else(|| Inspector::new(below));
                i.below = below;
                self.inspector = Some(i);
            }
        }
    }

    /// Closes the inspector wherever it is, or opens it where it was last
    /// (on the right the first time): the panel menu's checkbox.
    pub fn show_or_hide_inspector(&mut self) {
        if self.inspector.is_some() {
            self.close_inspector();
        } else {
            let below = self.closed_inspector.as_ref().is_some_and(|i| i.below);
            self.toggle_inspector(below);
        }
    }

    pub fn close_inspector(&mut self) {
        self.note_inspector();
        if let Some(mut i) = self.inspector.take() {
            i.clear();
            self.closed_inspector = Some(i);
        }
    }

    /// Keeps where the inspector is before it changes (the first change
    /// since the window was last fitted to it).
    fn note_inspector(&mut self) {
        let now = self.inspector.as_ref().map(|i| i.below);
        self.inspector_was.get_or_insert(now);
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len() - 1);
        &mut self.tabs[i]
    }
}

/// How a window grew for a panel's inspector, to narrow it again as it
/// closes: below the listing (taller) or on its right (wider), the
/// window's rectangle (pixels; where it goes back to, maximized or full
/// screen) before and after, the inspector's share of the panel then, the
/// splits changed so that the panel took all of it (`give_growth`), where
/// the growth is, whether the inspector closed in full screen (the
/// window narrowed back once out of it), and, opened again the other way
/// there, the growth this one takes the place of once out of it (`before`
/// and `after` are without it).
#[derive(Clone, Debug, PartialEq)]
pub struct Grown {
    pub below: bool,
    pub before: (i32, i32, i32, i32),
    pub after: (i32, i32, i32, i32),
    pub share: f32,
    pub ratios: Vec<(Vec<bool>, f32, f32)>,
    pub put: Put,
    pub closing: bool,
    pub prior: Option<Box<Grown>>,
}

/// Where a window's growth for an inspector is: on the window (and its
/// splits), on where it goes back to from maximized (the splits once back
/// there), or nowhere yet (full screen: put once out of it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Put {
    Window,
    Back,
    Waiting,
}

pub enum Popup {
    Commands { st: PaletteState, open_cat: Option<commands::Cat> },
    GoTo { st: PaletteState, collapsed: HashSet<&'static str>, nav: GoNav },
    Options { st: PaletteState, choice: Option<(u8, egui::Rect, usize)> },
    IgnoredExtensions { st: PaletteState, probed: bool },
    /// Every command and its keys, to change them.
    KeyList { st: PaletteState },
    /// The keys of one command. `capture`: waiting for the key to add;
    /// `pending`: a key that another command has, to be taken from it or
    /// not; `from_list`: opened from `KeyList` (else from the commands).
    KeyEdit { cmd: commands::Cmd, st: PaletteState, capture: bool, pending: Option<String>, from_list: bool },
    /// Which extension adds a context menu item, and ignoring it.
    IgnoreItem { st: PaletteState, label: String, target: Target, probing: bool, found: Option<Option<String>> },
    Context {
        st: PaletteState,
        token: u64,
        items: Vec<crate::shell::MenuItem>,
        /// Submenus expanded in place (paths of item indices).
        stack: Vec<Vec<usize>>,
        paths: Vec<PathBuf>,
        anchor: Pos2,
        icons: HashMap<Vec<usize>, egui::TextureHandle>,
    },
    /// `sub`: the Google Drive menu beside it is open (its chosen item).
    Hamburger { pos: Pos2, sel: usize, sub: Option<usize> },
    /// `subs`: the menus of the closed tabs and windows open beside it.
    TabMenu { panel: u64, tab: usize, pos: Pos2, sel: usize, subs: Vec<SubMenu> },
    /// The menu of the tab strip's empty space.
    StripMenu { panel: u64, pos: Pos2, sel: usize, subs: Vec<SubMenu> },
    /// The sidebar's menu: what a section shows, and which sections show.
    SidebarMenu { section: Option<&'static str>, pos: Pos2, sel: usize },
    /// The menu of a details column header.
    ColumnMenu { panel: u64, col: usize, pos: Pos2, sel: usize },
    Folder { panel: u64, dir: PathBuf, pos: Pos2, sel: usize, items: Vec<PathBuf> },
    History { panel: u64, pos: Pos2, sel: usize },
    Types { panel: u64, pos: Pos2, sel: usize },
    Recents { pos: Pos2, sel: usize },
    PanelMenu { panel: u64, pos: Pos2, sel: usize },
    ViewMenu { panel: u64, pos: Pos2, sel: usize },
    TabList { panel: u64, pos: Pos2, sel: usize },
    /// How the inspector shows its image (its channels, filter and
    /// outline), opened above the button at `anchor`; `drawn`: its items
    /// are those of a picture drawn (see `Inspector::shows_drawn`).
    InspectorImage { panel: u64, anchor: Pos2, sel: usize, drawn: bool },
    /// The theme of the Markdown preview, opened above the button at `anchor`.
    MarkdownTheme { anchor: Pos2, sel: usize },
    /// Editing a bookmark: the name shown, the path and the arguments.
    BookmarkEdit { at: crate::bookmarks::BmPath, edit: BmEdit },
}

/// A menu opened beside an item of another menu: where, its chosen item,
/// and the item of the menu before it that it opened from.
#[derive(Clone, Copy, Debug)]
pub struct SubMenu {
    pub pos: Pos2,
    pub sel: usize,
    pub from: usize,
}

/// A tab closed, as it was, to open again: where it was (its panel and
/// place) and what it showed.
#[derive(Clone, Debug)]
pub struct ClosedTab {
    pub panel: u64,
    pub index: usize,
    pub path: PathBuf,
    pub view: ViewMode,
    pub zoom: u32,
    pub sort: SortKey,
    pub ascending: bool,
    pub folder_order: crate::tab::FolderOrder,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    pub locked: bool,
}

impl ClosedTab {
    pub(crate) fn of(panel: u64, index: usize, t: &Tab) -> Self {
        Self {
            panel,
            index,
            locked: t.locked,
            path: t.path.clone(),
            view: t.view,
            zoom: t.zoom,
            sort: t.sort,
            ascending: t.ascending,
            folder_order: t.folder_order,
            back: t.back.clone(),
            forward: t.forward.clone(),
        }
    }

    fn open(&self, ctx: &Context) -> Tab {
        let mut t = Tab::new(ctx, self.path.clone(), self.view);
        t.zoom = self.zoom;
        t.sort = self.sort;
        t.ascending = self.ascending;
        t.folder_order = self.folder_order;
        t.back = self.back.clone();
        t.forward = self.forward.clone();
        t.locked = self.locked;
        t
    }

    /// Whether the folder `path` of a closed tab is still there (or it shows
    /// This PC, the network or a server). Asks the file system, which may
    /// wait on the network.
    fn there(path: &Path) -> bool {
        fsutil::is_folder(path)
    }
}

impl Closed {
    /// The folders its tabs showed.
    fn paths(&self) -> Vec<PathBuf> {
        match self {
            Closed::Tab(t) => vec![t.path.clone()],
            Closed::Window(w) => w.panels.iter().flat_map(|p| p.1.iter().map(|t| t.path.clone())).collect(),
        }
    }
}

/// A window closed, as it was, to open again: its panels (by the ids they
/// had) and their tabs, which one was active, and where the window was.
#[derive(Clone, Debug)]
pub struct ClosedWindow {
    pub root: Node,
    /// Each panel of `root`: its id, its tabs and the active one.
    pub panels: Vec<(u64, Vec<ClosedTab>, usize)>,
    pub active_panel: u64,
    /// The window's top-left corner (physical pixels) and its size (its
    /// own points), when known: where it goes back to when not maximized.
    pub pos_px: Option<[i32; 2]>,
    pub size: Option<egui::Vec2>,
    pub maximized: bool,
}

impl ClosedWindow {
    /// Its tabs, in the order of its panels.
    pub fn tabs(&self) -> impl Iterator<Item = &ClosedTab> {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        ids.into_iter().filter_map(|id| self.panels.iter().find(|p| p.0 == id)).flat_map(|p| p.1.iter())
    }

    /// Takes out its `k`-th tab (in the order of `tabs`); a panel left
    /// without tabs leaves the tree. False when the window is left empty.
    pub fn take_tab(&mut self, k: usize) -> Option<(ClosedTab, bool)> {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let mut k = k;
        for id in ids {
            let Some(p) = self.panels.iter_mut().find(|p| p.0 == id) else { continue };
            if k >= p.1.len() {
                k -= p.1.len();
                continue;
            }
            let t = p.1.remove(k);
            if p.2 > k || p.2 >= p.1.len() {
                p.2 = p.2.saturating_sub(1);
            }
            if p.1.is_empty() {
                self.panels.retain(|p| p.0 != id);
                if !self.root.remove(id) {
                    return Some((t, false));
                }
                if self.active_panel == id {
                    let mut left = Vec::new();
                    self.root.leaves(&mut left);
                    self.active_panel = left[0];
                }
            }
            return Some((t, true));
        }
        None
    }
}

/// A tab or a window closed, to open again.
#[derive(Clone, Debug)]
pub enum Closed {
    Tab(ClosedTab),
    Window(ClosedWindow),
}

/// How many closed tabs (and windows) are kept to open again.
const CLOSED_TABS: usize = 25;

/// The fields of the bookmark dialog.
#[derive(Clone, Debug, Default)]
pub struct BmEdit {
    pub name: String,
    pub path: String,
    pub args: String,
    /// Put the keyboard in the first field on the next frame.
    pub focus: bool,
    /// Put the keyboard back in the first field, its text and cursor kept
    /// (the dialog opened again).
    pub refocus: bool,
}

/// A folder listed for the GoTo palette (read on a thread).
pub struct GoList {
    pub dir: PathBuf,
    pub hidden: bool,
    pub slot: std::sync::Arc<std::sync::Mutex<Option<std::sync::Arc<Vec<(PathBuf, bool)>>>>>,
}

/// Where the GoTo palette has been (File Pilot's back / forward / up in the
/// palette): earlier queries.
#[derive(Default)]
pub struct GoNav {
    pub back: Vec<String>,
    pub forward: Vec<String>,
    /// Choose this entry once the listing is built (after "up").
    pub select: Option<PathBuf>,
}

impl GoNav {
    /// Moves the palette to `to`, remembering where it was.
    pub fn go(&mut self, query: &mut String, to: String) {
        if *query != to {
            self.back.push(std::mem::replace(query, to));
            self.forward.clear();
        }
    }
}

/// Changes to the bookmarks (positions are `bookmarks::BmPath`).
pub enum BmOp {
    /// A folder at the top level, or in the folder at the given place.
    NewFolder(Option<crate::bookmarks::BmPath>),
    StartRename(crate::bookmarks::BmPath),
    Rename(crate::bookmarks::BmPath, String),
    Toggle(crate::bookmarks::BmPath),
    /// Removes a bookmark, or a folder with everything in it.
    Remove(crate::bookmarks::BmPath),
    /// Removes a folder, keeping what it holds.
    Unwrap(crate::bookmarks::BmPath),
    Move(crate::bookmarks::BmPath, crate::bookmarks::BmPath, crate::bookmarks::Place),
    /// Folders and files dropped from a listing, at the end or next to a
    /// node.
    AddPaths(Vec<PathBuf>, Option<crate::bookmarks::BmPath>, crate::bookmarks::Place),
    /// Opens the dialog that edits a bookmark's name, path and arguments.
    Edit(crate::bookmarks::BmPath),
    /// What the dialog gives back.
    SetLink(crate::bookmarks::BmPath, crate::bookmarks::Link),
    /// A bookmark clicked: its folder is shown (in a new tab when true),
    /// its file opened.
    Open(crate::bookmarks::Link, bool),
}

/// Deferred UI requests, applied after drawing.
/// How long a file asked of the shell's New menu is waited for.
const NEW_FILE_WAIT: Duration = Duration::from_secs(5);

pub enum Act {
    Cmd(Cmd),
    /// Call off one item of a copy, move or delete.
    CancelBusy(PathBuf),
    /// Files dropped on a file with a drop handler (a program...): hand them
    /// to it.
    DropOnFile(PathBuf, Vec<PathBuf>, egui::Modifiers),
    ActivatePanel(u64),
    ActivateTab(u64, usize),
    CloseTab(u64, usize),
    NewTabIn(u64),
    Navigate(u64, PathBuf),
    NavigateActive(PathBuf),
    NewTabAt(PathBuf),
    OpenEntry(u64, std::sync::Arc<crate::fsutil::Entry>),
    ContextMenu(u64, bool),
    Drop(Vec<PathBuf>, PathBuf, Modifiers),
    Rename(u64, PathBuf, String),
    Popup(Popup),
    StartDrag,
    ToggleMaximize,
    SortBy(u64, SortKey),
    ToggleBookmarkPath(PathBuf),
    Bookmarks(BmOp),
    /// A sidebar item dragged next to another of its section.
    SidebarMove { section: String, from: String, to: String, after: bool },
    /// A sidebar section dragged next to another.
    SidebarSectionMove { from: String, to: String, after: bool },
    ToggleExpand(u64, PathBuf),
    Address(u64),
    DropTab { from: u64, index: usize, to: u64, zone: crate::tab::TabZone, copy: bool },
    TearOffTab {
        from: u64,
        index: usize,
        copy: bool,
    },
}

pub struct Confirm {
    pub paths: Vec<PathBuf>,
    pub permanent: bool,
    /// Removing a bookmark or bookmark folder (not files) instead.
    pub bookmark: Option<crate::bookmarks::BmPath>,
    /// Why the Recycle Bin did not take these (asking to delete them
    /// permanently instead).
    pub not_trashed: Option<String>,
}

pub struct App {
    pub ctx: Context,
    pub hwnd: isize,
    pub opts: Options,
    pub state: State,
    pub pal: Palette,
    pub dark: bool,
    /// The serif fonts of the Markdown themes are loaded.
    pub serif_fonts: bool,
    pub panels: Vec<Panel>,
    pub root: Node,
    pub active_panel: u64,
    pub panel_rects: Vec<(u64, Rect)>,
    pub icons: IconCache,
    pub stats: FolderStats,
    pub menus: MenuService,
    /// Registered shell extensions (looked up when the ignore list is edited).
    pub ext_scan: Option<std::sync::Arc<Vec<crate::shell_block::ExtDll>>>,
    ext_scan_rx: Option<std::sync::mpsc::Receiver<Vec<crate::shell_block::ExtDll>>>,
    /// Results of files opened with their associated application.
    opened: (std::sync::mpsc::Sender<(PathBuf, Result<(), platform::Unopened>)>, std::sync::mpsc::Receiver<(PathBuf, Result<(), platform::Unopened>)>),
    /// Results of drops on files through their drop handler.
    pub dropped: (std::sync::mpsc::Sender<context_menu::Dropped>, std::sync::mpsc::Receiver<context_menu::Dropped>),
    /// Files dropped on the windows by other programs (see
    /// `shell::accept_drops`), taken by each window's frame.
    pub os_drops: crate::shell::DropInbox,
    /// What the frame of a window gathers while a drag from another
    /// program is over it (see `show_drop_places`): none else.
    pub(crate) os_drag: Option<crate::shell::OsDragFrame>,
    /// Context menu items of the handlers are being looked up.
    pub ext_probing: bool,
    /// Name of the item whose context menu the items were taken from.
    pub ext_sample: Option<String>,
    /// Work Folders' extension is kept out unless the options load it
    /// (`shell_block::work_folders_unused`, as FileR started).
    pub work_folders_unused: bool,
    /// Menu being built: token, anchor, target paths, request time.
    /// A shell menu being built: token, anchor, items, when asked, and the
    /// window it opens in.
    pub pending_menu: Option<(u64, Pos2, Vec<PathBuf>, Instant, egui::ViewportId)>,
    /// The "still waiting for the shell" notice was shown for this token.
    menu_wait_noted: u64,
    /// What was asked of the file system off the UI thread (a shortcut's
    /// target, a folder's being there, a drop), to finish once it answers.
    asked: file_ops::Asked,
    /// The drives, looked at every few seconds on a thread of their own.
    /// Read on once a panic poisoned the lock: it holds a whole list (only
    /// compared and replaced under it, #570).
    pub drives: Arc<Mutex<Vec<DriveInfo>>>,
    /// What places drawn every frame are (folder, file, gone).
    pub probe: crate::probe::Probe,
    pub sidebar_visible: bool,
    pub sidebar_w: f32,
    /// Share of the panel the inspector takes on the right / below.
    pub inspector_w: f32,
    pub inspector_h: f32,
    pub sidebar_filter: String,
    pub collapsed: HashSet<String>,
    pub acts: Vec<Act>,
    pub jobs: Vec<Job>,
    pub clipboard: Option<(Vec<PathBuf>, bool)>,
    pub cut_set: HashSet<PathBuf>,
    pub fullscreen: bool,
    /// Whether each window was in full screen last frame, and the frames
    /// left since it went out of it (see `fit_window_to_inspectors`).
    pub fs_seen: HashMap<egui::ViewportId, (bool, u8)>,
    /// The current window went out of full screen a few frames ago.
    pub fs_just_left: bool,
    pub filter_focus: bool,
    /// Width of each detail column by id (see `columns`; the name column
    /// takes the rest).
    pub col_w: [f32; crate::columns::COUNT],
    /// The detail columns shown, in order.
    pub col_order: Vec<usize>,
    /// Keys held and letters typed, as of the last frame.
    pub keys: crate::input::Keys,
    /// Tab strip geometry of each panel from the last frame: (first tab x, tab width, count).
    pub strips: HashMap<u64, (f32, f32, usize)>,
    /// A tab strip too long for its panel scrolls: how far, by panel, with
    /// the active tab and the count it was last fitted to.
    pub tab_scroll: HashMap<u64, (f32, usize, usize)>,
    applied: (String, f32, String),
    /// Round corners, animations, tooltips as last applied to the style.
    applied_misc: Option<(bool, bool, bool)>,
    /// Window corner rounding as last applied (needs the window handle).
    pub applied_corners: Option<bool>,
    /// A drag handed to Windows ate the button release; send egui one.
    inject_release: bool,
    /// Buttons pressed while the left one dragged, one bit each by
    /// `PointerButton`: their presses were dropped, and so are their
    /// releases (see `other_buttons_cancel_drags`).
    swallowed_buttons: u8,
    /// A drag was cancelled while the left button stays held: other buttons
    /// pressed until it is let go are dropped too.
    drag_cancelled: bool,
    /// Requests of FileRs started later (bring forward, new window, open).
    instance_rx: Option<std::sync::mpsc::Receiver<crate::instance::Asked>>,
    /// The pipe they come over, handed over to the new version as an
    /// update restarts FileR (see `poll_update`).
    serving: Option<crate::instance::Serving>,
    /// Those handled (their windows opened), their senders told so on the
    /// main window's next frame, or refused should FileR end meanwhile
    /// (see `take_instance_requests`).
    asked_untold: Vec<crate::instance::Asked>,
    /// Those come as FileR ends, opened should its closing be called off
    /// on its last frame, refused otherwise (see `settle_ending`).
    asked_waiting: Vec<crate::instance::Asked>,
    /// "Open in FileR" in Explorer's menus as last registered (and the
    /// language of its title); None until checked at start.
    explorer_menu_applied: Option<(bool, String)>,
    /// The pointer left the window during a drag: one frame without the
    /// drag card is shown first, since the window is not repainted while
    /// Windows runs the drag. Kept for the window the pointer left: each
    /// window draws the drag in turn.
    handoff_pending: Option<egui::ViewportId>,
    /// A drag handed to Windows came back over the window, or one not
    /// handed left it (of items other programs would take for others,
    /// #596): no new hand-off until egui has seen the pointer inside again.
    drag_returned: bool,
    last_paths: HashMap<u64, PathBuf>,
    /// Every window, the current one and the ones being drawn, and a tab or
    /// files dragged between them (see `wins`).
    pub wins: crate::wins::WinManager,
    /// A bookmark or bookmark folder being renamed in the sidebar of this
    /// window: (where, text, the focus of its field). Its field is drawn
    /// (and given the focus) in this window alone, egui keeping a focus for
    /// each window; one rename at a time, in any window.
    pub bm_renaming: Option<(crate::bookmarks::BmPath, String, crate::widgets::FieldFocus)>,
    /// Whether the sidebar drew the field of `bm_renaming` in this frame.
    pub(crate) bm_field_drawn: bool,
    /// The parts of the window drawn in this frame that work as its title
    /// bar (the empty space dragging it, the window buttons): they take
    /// clicks while a dialog asks too.
    pub(crate) title_rects: Vec<Rect>,
    /// The sidebar row the keys move through (the one last clicked).
    pub side_cursor: Option<crate::ui_chrome::SideKey>,
    /// The sidebar's rows as drawn in the last frame, top to bottom.
    pub side_rows: Vec<crate::ui_chrome::SideRow>,
    /// Scroll the sidebar to its cursor in the next frame.
    pub side_scroll: bool,
    /// Rows the sidebar shows at once (PageUp and PageDown move that far).
    pub side_page: usize,
    /// Where the sidebar's content began in the last frame (the top of its
    /// first row, scrolled): its rows' places in it, for the wheel.
    pub side_origin: f32,
    /// The sidebar has the keys (clicked last, or reached with Tab): F2
    /// renames the chosen bookmark folder.
    pub side_focus: bool,
    /// The inspector of the active panel has the keys (clicked last, or
    /// reached with Tab): they scroll it and copy what is chosen in it.
    pub insp_focus: bool,
    /// Tabs and windows closed, the last closed last (Ctrl+Shift+T opens
    /// it again).
    pub closed_tabs: Vec<Closed>,
    /// The folder the GoTo palette lists (read again each time it opens).
    pub goto_list: Option<GoList>,
    /// The job whose items are listed above its bar in the status bar.
    pub job_list: Option<u64>,
    /// The main window, maximized while hidden: kept from showing until it
    /// has been drawn (see `platform::maximize_hidden`).
    pub held_hidden: isize,
    /// A window drawn in this frame was not minimized (see
    /// `ask_next_frame`).
    window_shown: bool,
    /// The popup, the confirmation, the question about a name already
    /// there and the message shown, and the window each belongs to.
    pub overlay: crate::overlay::Overlay,
    /// The update check and download, and the release offered.
    pub updater: crate::update::Updater,
    /// Google Drive for desktop: installed, running (looked at with the
    /// drives, and read on once poisoned as they are).
    pub gdrive_status: Arc<Mutex<crate::gdrive_desktop::Status>>,
    /// A bookmark being edited when a dialog came: the bookmark as it was,
    /// what was typed, and the window; opened again once the dialogs go.
    pub held_bm_edit: Option<(crate::bookmarks::BmPath, crate::bookmarks::Bm, BmEdit, egui::ViewportId)>,
    /// A window to close on the next frame, and whether its locked tabs go
    /// to another window.
    pub close_request: Option<(egui::ViewportId, bool)>,
    /// Windows asked to close, and when the first asked: a request for
    /// every window at once (the taskbar's "Close all windows") quits,
    /// saving them all, instead of closing them one by one.
    pending_closes: Vec<egui::ViewportId>,
    pending_since: Option<Instant>,
    /// Windows asked to close while another's question about closing was
    /// shown: asked about one by one once it is answered.
    waiting_closes: Vec<egui::ViewportId>,
    /// Saved and closing: the main window's close goes through.
    quitting: bool,
    /// Closing called off once FileR was told to end, something begun
    /// since (see `call_off_close`): the main window's close is cancelled
    /// as eframe asks it.
    quit_called_off: bool,
    /// Windows said the session ends (#540): it ends FileR, which nothing
    /// keeps open then (see `take_instance_requests`).
    session_ending: bool,
    /// The tab clicked last: a double click toggles its lock only when both
    /// clicks were on it.
    pub tab_last_click: Option<u64>,
    /// What this FileR last read or wrote of the options and the state:
    /// only what changed since goes over the files (another FileR may have
    /// saved its own changes, a bookmark say, meanwhile).
    persist: crate::persist::Persist,
    /// The windows brought to the front as FileR closes (see
    /// `bring_forward`), for the tests: their windows are not real ones.
    #[cfg(test)]
    pub(crate) brought_forward: Vec<egui::ViewportId>,
}

/// The height of a line of `font` as egui lays it out (to whole pixels).
pub fn line_h(ctx: &Context, font: &egui::FontId) -> f32 {
    let ppp = ctx.pixels_per_point();
    (ctx.fonts(|f| f.row_height(font)) * ppp).round() / ppp
}

/// How much taller a line of the font of `font_px` is than one at the
/// default font size, in whole points; none with a smaller font. A field
/// or row holding a line grows by it, so that the line stays in it (#544):
/// the line grows faster than the font (by about 1.33 times).
pub fn line_growth(ctx: &Context, font_px: f32) -> f32 {
    let line = |px: f32| line_h(ctx, &egui::FontId::proportional(px));
    (line(font_px) - line(Options::default().font_size * 96.0 / 72.0)).max(0.0).round()
}

/// While a dialog asks, the window behind it takes no clicks but on its
/// title bar (`open`: moved, minimized or closed as ever), and an egui
/// context menu open there closes: the dialog takes the keys, and what is
/// behind would act unasked.
fn block_behind_dialog(ctx: &Context, open: &[Rect]) {
    let screen = ctx.screen_rect();
    // The screen but `open`, in bands between their edges.
    let edges = |a: f32, b: f32, f: &dyn Fn(&Rect) -> [f32; 2]| {
        let mut v: Vec<f32> = open.iter().flat_map(f).map(|x| x.clamp(a, b)).chain([a, b]).collect();
        v.sort_by(f32::total_cmp);
        v.dedup();
        v
    };
    let ys = edges(screen.top(), screen.bottom(), &|r| [r.top(), r.bottom()]);
    let xs = edges(screen.left(), screen.right(), &|r| [r.left(), r.right()]);
    let mut cover = Vec::new();
    for y in ys.windows(2) {
        let mut from: Option<f32> = None;
        for x in xs.windows(2) {
            let cell = Rect::from_min_max(Pos2::new(x[0], y[0]), Pos2::new(x[1], y[1]));
            let hole = open.iter().any(|r| r.contains_rect(cell));
            match (hole, from) {
                (false, None) => from = Some(x[0]),
                (true, Some(f)) => {
                    cover.push(Rect::from_min_max(Pos2::new(f, y[0]), Pos2::new(x[0], y[1])));
                    from = None;
                }
                _ => {}
            }
        }
        if let Some(f) = from {
            cover.push(Rect::from_min_max(Pos2::new(f, y[0]), Pos2::new(screen.right(), y[1])));
        }
    }
    // An area each, kept to its part: egui finds the layer under the
    // pointer by the areas' rectangles (one over the whole screen, or one
    // grown past its part, would cover `open` too).
    for (i, r) in cover.into_iter().enumerate() {
        egui::Area::new(egui::Id::new(("dialog_blocker", i))).order(egui::Order::Middle).fixed_pos(r.min).constrain(false).show(ctx, |ui| {
            ui.set_max_size(r.size());
            ui.allocate_exact_size(r.size(), egui::Sense::click_and_drag());
        });
    }
    // egui keeps its one context menu under this id (`egui::menu`).
    ctx.data_mut(|d| d.remove::<egui::menu::BarState>(egui::Id::new("__egui::context_menu")));
}

/// A dialog over a window, which takes the keys while shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dialog {
    /// Asking whether to close a window with locked tabs.
    Close,
    /// A palette, a menu or the bookmark editor.
    Popup,
    Confirm,
    /// A name already in the target folder.
    Clash,
    /// Asking what to do with the jobs running as FileR closes, or telling
    /// it waits for them (see `overlay::JobsClose`).
    Jobs,
    /// Telling of the copies cut short as FileR last ended (#561).
    Unfinished,
    Update,
    Gdrive,
}

/// What the Google Drive dialog offers.
#[derive(Clone, Debug, PartialEq)]
pub enum GdrivePrompt {
    /// Install the app (winget, or the download page).
    NotInstalled,
    /// Start the installed app.
    NotRunning(PathBuf),
    /// Uninstall the app (asked first: it cannot be undone).
    Uninstall,
}

impl App {
    /// `place`: where the main window goes (pixels) and whether maximized,
    /// when back where it was (see `main`).
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options, state: State, start: Option<PathBuf>, server: Option<crate::instance::Server>, place: (Option<[i32; 2]>, bool)) -> Self {
        let hwnd = window_handle(cc);
        // Still hidden (shown once drawn): moved in pixels and maximized
        // before it shows.
        if let Some(at) = place.0 {
            platform::place_hidden(hwnd, at);
        }
        if place.1 {
            platform::maximize_hidden(hwnd);
        }
        let mut app = Self::with_context(cc.egui_ctx.clone(), hwnd, opts, state, start);
        crate::shell::accept_drops(hwnd, &app.os_drops, &app.ctx, egui::ViewportId::ROOT);
        // For the first right click to have the whole menu (#565).
        app.menus.warm(hwnd);
        if place.1 {
            app.held_hidden = hwnd;
        }
        if let Some(server) = server {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            app.serving = Some(server.serve(tx, move || ctx.request_repaint()));
            app.instance_rx = Some(rx);
        }
        if app.opts.check_updates {
            app.check_for_update(false);
        }
        app.tell_options_brought_up_to_date();
        // What copies cut short as FileR last ended left (#561), told once
        // found.
        app.overlay.unfinished_look = Some(crate::ops::unfinished::look(&app.ctx));
        app
    }

    /// Builds the app on any egui context (used by tests to drive the UI).
    pub fn with_context(ctx: Context, hwnd: isize, opts: Options, state: State, start: Option<PathBuf>) -> Self {
        crate::shell::com_init();
        let lang = i18n::current();
        theme::install_fonts(&ctx, &lang, false);
        // Images in Markdown previews (file:// URIs), decoded with `image`
        // off the UI thread, scaled down to fit a texture.
        crate::markdown::install_image_loaders(&ctx);
        let (scheme, pal, dark) = resolve_scheme(&opts, &ctx);
        theme::apply_style(&ctx, &pal, dark, opts.font_size);

        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
        let more_windows = if start.is_none() && opts.startup == Startup::LastSession { state.windows.clone() } else { Vec::new() };
        let saved_order = if more_windows.is_empty() { Vec::new() } else { state.window_order.clone() };
        let mut panels = Vec::new();
        let root = match (&start, opts.startup, state.session.clone()) {
            (None, Startup::LastSession, Some(saved)) => crate::persist::restore(&ctx, &saved, &mut panels),
            _ => {
                let path = match (start, opts.startup) {
                    (Some(p), _) => p,
                    (None, Startup::ThisPc) => PathBuf::new(),
                    _ => home.clone(),
                };
                let p = Panel::new(Tab::new(&ctx, path, ViewMode::Details));
                let id = p.id;
                panels.push(p);
                Node::Leaf(id)
            }
        };
        let mut app = if panels.is_empty() {
            let p = Panel::new(Tab::new(&ctx, home, ViewMode::Details));
            let id = p.id;
            panels.push(p);
            Self::finish(ctx, hwnd, opts, state, pal, (scheme, dark), panels, Node::Leaf(id), lang)
        } else {
            Self::finish(ctx, hwnd, opts, state, pal, (scheme, dark), panels, root, lang)
        };
        // Saved window k is restored as window restored[k] (0 the main one).
        let mut restored = vec![Some(0)];
        for w in more_windows {
            let mut panels = Vec::new();
            let root = crate::persist::restore(&app.ctx, &w.session, &mut panels);
            if panels.is_empty() {
                restored.push(None);
                continue;
            }
            restored.push(Some(app.wins.list.len()));
            let active = panels[0].id;
            app.panels.extend(panels);
            let size = w.size.map_or(crate::wins::WINDOW_SIZE, |s| egui::Vec2::new(s[0], s[1]));
            let at = w.restore_at().map(|r| match r {
                crate::settings::RestoreAt::Pixels(px) => crate::wins::Spot::At(crate::wins::Place::at(px)),
                crate::settings::RestoreAt::Points(p) => crate::wins::Spot::Points(Pos2::new(p[0], p[1])),
            });
            app.push_window(root, active, at, size, w.maximized, false);
        }
        let order: Vec<usize> = saved_order.iter().filter_map(|k| restored.get(*k).copied().flatten()).collect();
        if order.len() > 1 {
            app.wins.restack = Some(order);
        }
        app
    }

    #[allow(clippy::too_many_arguments)]
    fn finish(
        ctx: Context,
        hwnd: isize,
        opts: Options,
        state: State,
        pal: Palette,
        (scheme, dark): (String, bool),
        panels: Vec<Panel>,
        root: Node,
        lang: String,
    ) -> Self {
        let col_w = crate::columns::widths_from(state.column_widths.as_deref().unwrap_or(&[]));
        // A saved order must hold the name column once and no column twice.
        let col_order = state
            .column_order
            .clone()
            .filter(|o| crate::columns::valid_order(o))
            .unwrap_or_else(|| crate::columns::FACTORY.to_vec());
        let drives = Arc::new(Mutex::new(Vec::new()));
        let gdrive_status = Arc::new(Mutex::new(crate::gdrive_desktop::Status::default()));
        {
            let drives = Arc::downgrade(&drives);
            let gdrive_status = gdrive_status.clone();
            let ctx = ctx.clone();
            // Drawn again only for what shows otherwise: a drive's free
            // space changes all the time.
            std::thread::spawn(move || {
                while let Some(drives) = drives.upgrade() {
                    let list = platform::list_drives();
                    let status = crate::gdrive_desktop::status(&list);
                    let mut changed = {
                        let mut kept = gdrive_status.lock().unwrap_or_else(|e| e.into_inner());
                        let changed = *kept != status;
                        *kept = status;
                        changed
                    };
                    {
                        let mut kept = drives.lock().unwrap_or_else(|e| e.into_inner());
                        changed |= !drives_shown_alike(&kept, &list);
                        *kept = list;
                    }
                    drop(drives);
                    if changed {
                        ctx.request_repaint();
                    }
                    std::thread::sleep(Duration::from_secs(5));
                }
            });
        }
        let active_panel = panels[0].id;
        let sidebar_visible = state.sidebar_visible.unwrap_or(true);
        let sidebar_w = state.sidebar_w_or_default();
        let (inspector_w, inspector_h) = state.inspector_size_or_default();
        let collapsed = state.collapsed_sections.iter().cloned().collect();
        let font = opts.font_size;
        Self {
            icons: IconCache::new(&ctx),
            probe: crate::probe::Probe::new(&ctx),
            stats: FolderStats::new(&ctx),
            menus: MenuService::new(&ctx),
            ext_scan: None,
            ext_scan_rx: None,
            opened: std::sync::mpsc::channel(),
            dropped: std::sync::mpsc::channel(),
            os_drops: Default::default(),
            os_drag: None,
            ext_probing: false,
            ext_sample: None,
            work_folders_unused: crate::shell_block::work_folders_unused(),
            pending_menu: None,
            asked: Default::default(),
            menu_wait_noted: 0,
            ctx,
            hwnd,
            persist: crate::persist::Persist::new(&opts, &state),
            #[cfg(test)]
            brought_forward: Vec::new(),
            opts,
            state,
            pal,
            dark,
            serif_fonts: false,
            panels,
            root,
            active_panel,
            panel_rects: Vec::new(),
            drives,
            sidebar_visible,
            sidebar_w,
            inspector_w,
            inspector_h,
            sidebar_filter: String::new(),
            collapsed,
            acts: Vec::new(),
            jobs: Vec::new(),
            clipboard: None,
            cut_set: HashSet::new(),
            fullscreen: false,
            fs_seen: HashMap::new(),
            fs_just_left: false,
            filter_focus: false,
            col_w,
            col_order,
            keys: crate::input::Keys::new(),
            strips: HashMap::new(),
            tab_scroll: HashMap::new(),
            applied: (lang, font, scheme),
            applied_misc: None,
            applied_corners: None,
            inject_release: false,
            swallowed_buttons: 0,
            drag_cancelled: false,
            instance_rx: None,
            serving: None,
            asked_untold: Vec::new(),
            asked_waiting: Vec::new(),
            explorer_menu_applied: None,
            handoff_pending: None,
            drag_returned: false,
            last_paths: HashMap::new(),
            wins: crate::wins::WinManager::new(),
            bm_renaming: None,
            bm_field_drawn: false,
            title_rects: Vec::new(),
            side_cursor: None,
            side_rows: Vec::new(),
            side_scroll: false,
            side_page: 10,
            side_origin: 0.0,
            side_focus: false,
            insp_focus: false,
            closed_tabs: Vec::new(),
            goto_list: None,
            job_list: None,
            held_hidden: 0,
            window_shown: true,
            overlay: crate::overlay::Overlay::default(),
            updater: crate::update::Updater::default(),
            gdrive_status,
            held_bm_edit: None,
            close_request: None,
            pending_closes: Vec::new(),
            pending_since: None,
            waiting_closes: Vec::new(),
            quitting: false,
            quit_called_off: false,
            session_ending: false,
            tab_last_click: None,
        }
    }

    // ------------------------------------------------------------ access

    pub fn panel(&self, id: u64) -> Option<&Panel> {
        self.panels.iter().find(|p| p.id == id)
    }

    pub fn panel_mut(&mut self, id: u64) -> Option<&mut Panel> {
        self.panels.iter_mut().find(|p| p.id == id)
    }

    pub fn active(&self) -> &Panel {
        self.panel(self.active_panel).unwrap_or(&self.panels[0])
    }

    pub fn active_mut(&mut self) -> &mut Panel {
        let id = self.active_panel;
        let i = self.panels.iter().position(|p| p.id == id).unwrap_or(0);
        &mut self.panels[i]
    }

    pub fn tab(&self) -> &Tab {
        self.active().tab()
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        self.active_mut().tab_mut()
    }

    pub fn list_opts(&self) -> ListOptions {
        ListOptions {
            show_hidden: self.opts.show_hidden,
            show_system: self.opts.show_system,
            folder_sizes: self.opts.folder_sizes,
        }
    }

    pub fn toast(&mut self, msg: String, error: bool) {
        let here = self.here();
        self.overlay.toast(msg, error, here);
        // Shown even when told after its window was drawn.
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// The window a popup, a dialog or a message opened now belongs in: the
    /// one being drawn, or (for what comes from work done in the
    /// background) the one last in the foreground.
    pub fn here(&self) -> egui::ViewportId {
        self.wins.drawing.unwrap_or(self.wins.last_focused)
    }

    pub fn open_popup(&mut self, popup: Popup) {
        let here = self.here();
        self.open_popup_in(popup, here);
    }

    /// Opens `popup` in window `here`.
    pub fn open_popup_in(&mut self, popup: Popup, here: egui::ViewportId) {
        // Not over a dialog asking (as no keys open one then): it would
        // hide the dialog, which takes the keys.
        if self.button_dialog_open() {
            if let Popup::Context { token, .. } = popup {
                self.menus.close(token);
            }
            return;
        }
        // A popup of another window shows only there: one open there (a
        // context menu, say) is replaced without closing, so it is released
        // here (#394); a bookmark being edited there is kept, opened again
        // once it is in front with no popup (#393).
        let was = self.overlay.popup_vid;
        if let Some(old) = self.overlay.open_popup(popup, here) {
            let vid = was.unwrap_or(here);
            if vid != here || matches!(old, Popup::Context { .. }) {
                self.release_popup(old, vid);
            }
        }
    }

    /// Closes the popup open, in whichever window.
    fn close_popup(&mut self) {
        let vid = self.overlay.popup_vid.unwrap_or_else(|| self.here());
        let Some(popup) = self.overlay.popup.take() else { return };
        self.release_popup(popup, vid);
        self.save_options();
    }

    /// A popup closed by other than itself (a dialog over it, its window no
    /// longer in front, another window's popup): a context menu releases
    /// the shell's menu, and a bookmark being edited (in window `vid`) is
    /// kept, opened again as it was (see `reopen_bm_edit`).
    fn release_popup(&mut self, popup: Popup, vid: egui::ViewportId) {
        match popup {
            Popup::Context { token, .. } => self.menus.close(token),
            Popup::BookmarkEdit { at, mut edit } => {
                if let Some(bm) = crate::bookmarks::get(self.bm_tree(), &at).cloned() {
                    edit.refocus = true;
                    self.held_bm_edit = Some((at, bm, edit, vid));
                }
            }
            _ => {}
        }
    }

    pub(crate) fn open_confirm(&mut self, confirm: Confirm) {
        let here = self.here();
        self.overlay.open_confirm(confirm, here);
        self.ctx.request_repaint_of(here);
    }

    pub fn font_px(&self) -> f32 {
        self.opts.font_size * 96.0 / 72.0
    }

    pub fn row_h(&self, icon: f32) -> f32 {
        let text = self.font_px() + 9.0 + self.opts.spacing * 8.0;
        text.max(icon + 8.0).round()
    }

    /// The height of a panel's tab strip (and of the sidebar's top, beside
    /// the strips): `TITLE_H` up to the default font size, higher with a
    /// larger one (#544).
    pub fn title_h(&self) -> f32 {
        TITLE_H + self.bar_growth()
    }

    /// The height of a panel's toolbar (its buttons and crumbs):
    /// `TOOLBAR_H` up to the default font size, higher with a larger one.
    pub fn toolbar_h(&self) -> f32 {
        TOOLBAR_H + self.bar_growth()
    }

    /// The height of the column header of the details: `HEADER_H` up to
    /// the default font size, higher with a larger one.
    pub fn header_h(&self) -> f32 {
        HEADER_H + self.bar_growth()
    }

    /// The height of the active panel's bottom bar: `BOTTOM_H` up to the
    /// default font size, higher with a larger one.
    pub fn bottom_h(&self) -> f32 {
        BOTTOM_H + self.bar_growth()
    }

    /// How much higher than at the default font size a panel's bars are:
    /// as much as the font is larger (as the rows grow), so that their text
    /// is not cut (#538); none with a smaller font.
    pub(crate) fn bar_growth(&self) -> f32 {
        (self.font_px() - Options::default().font_size * 96.0 / 72.0).max(0.0).round()
    }

    /// How much taller a line of the main font is than at the default size
    /// (see `line_growth`).
    pub fn line_growth(&self) -> f32 {
        line_growth(&self.ctx, self.font_px())
    }

    pub(crate) fn new_tab_path(&self) -> PathBuf {
        match self.opts.new_tab_show {
            NewTabShow::Current => self.tab().path.clone(),
            NewTabShow::Home => dirs::home_dir().unwrap_or_default(),
            NewTabShow::ThisPc => PathBuf::new(),
        }
    }

    // ------------------------------------------------------------ frame

    fn poll(&mut self) {
        // What the running jobs work on (shown and kept from other operations).
        crate::ops::set_busy(self.jobs.iter().flat_map(|j| j.busy()).collect());
        let lo = self.list_opts();
        self.stats.poll();
        for p in &mut self.panels {
            let act = p.active;
            for (i, t) in p.tabs.iter_mut().enumerate() {
                t.poll(&lo, i == act, Some(&mut self.stats));
            }
        }
        // Record visited folders as recents.
        let mut visited = Vec::new();
        for p in &self.panels {
            let t = p.tab();
            if t.error.is_none() && self.last_paths.get(&t.id) != Some(&t.path) {
                visited.push((t.id, t.path.clone()));
            }
        }
        // How the recents are kept: a change is written at once (so the
        // recents leave the state file when they are no longer kept there).
        if self.state.store_recents != self.opts.store_recents {
            self.state.store_recents = self.opts.store_recents;
            if self.state.store_recents == crate::settings::StoreRecents::Off {
                self.state.recents.clear();
            }
            self.save_state();
        }
        for (id, path) in visited {
            self.state.touch_recent(&path);
            self.last_paths.insert(id, path);
        }
        self.icons.configure(self.opts.thumbnails, self.opts.cache_mb);
        self.icons.poll(&self.ctx);
        let shown: Vec<&Path> = self.panels.iter().flat_map(|p| p.tabs.iter().map(|t| t.path.as_path())).collect();
        self.stats.keep_below(&shown, Instant::now());
        self.poll_menus();
        self.poll_asked();
        self.poll_jobs();
        self.close_after_jobs();
        // Once the jobs done are taken out: let go of on this frame (another
        // may not come soon).
        self.hold_session_end();
        self.poll_update();
        self.overlay.take_unfinished();
        self.overlay.expire_toast();
    }

    fn poll_jobs(&mut self) {
        let here = self.here();
        let clash_shown = self.overlay.clash_vid.is_some();
        self.overlay.clash_asked(self.jobs.iter().any(|j| j.clash().is_some()), here);
        // FileR closing once the jobs are done: what they ask is seen (the
        // window maybe minimized), or it would wait unseen.
        if let (false, Some(v), Some(_)) = (clash_shown, self.overlay.clash_vid, &self.overlay.jobs_close) {
            self.bring_forward(v);
        }
        let mut finished = Vec::new();
        // What the jobs done changed.
        let mut changed = Vec::new();
        self.jobs.retain(|j| {
            let p = j.lock();
            if p.finished {
                let mut seen = std::collections::HashSet::new();
                let called_off = p.busy.iter().filter(|b| b.cancel && seen.insert(b.item)).count();
                // A source copied is not changed.
                changed.extend(p.busy.iter().filter(|b| b.role != ops::Role::CopyFrom).map(|b| b.path.clone()));
                changed.extend(p.renamed.iter().flat_map(|(s, t)| [s.clone(), t.clone()]));
                finished.push((j.kind, j.count, p.errors.clone(), p.not_trashed.clone(), j.cancel.load(std::sync::atomic::Ordering::Relaxed), called_off, p.skipped));
                false
            } else {
                true
            }
        });
        if finished.is_empty() {
            return;
        }
        for (kind, count, errors, not_trashed, cancelled, called_off, skipped) in finished {
            // FileR closing once the jobs are done: what went wrong is told
            // first (see `close_after_jobs`).
            let closing = self.overlay.jobs_close.as_mut().filter(|c| c.stage != crate::overlay::CloseStage::Cancelling);
            if let Some(c) = closing {
                c.errors.extend(errors.iter().cloned());
                // Not asked about (another question shows): told as errors.
                if self.overlay.confirm.is_some() {
                    c.errors.extend(not_trashed.iter().map(|(p, why)| format!("{}: {why}", p.display())));
                }
            }
            // What the Recycle Bin refused: delete permanently instead? (as
            // Explorer asks)
            if let Some((_, why)) = not_trashed.first() {
                let why = why.clone();
                let paths: Vec<PathBuf> = not_trashed.into_iter().map(|(p, _)| p).collect();
                if self.overlay.confirm.is_none() {
                    self.open_confirm(Confirm { paths, permanent: true, bookmark: None, not_trashed: Some(why) });
                    if let (Some(v), Some(_)) = (self.overlay.confirm_vid, &self.overlay.jobs_close) {
                        self.bring_forward(v);
                    }
                    continue;
                }
                let first = format!("{}: {why}", paths[0].display());
                self.toast(trf("job.errors", &[("count", &paths.len()), ("first", &first)]), true);
                continue;
            }
            if let Some(first) = errors.first() {
                self.toast(trf("job.errors", &[("count", &errors.len()), ("first", first)]), true);
            } else if cancelled || called_off >= count {
                self.toast(tr("job.cancelled"), false);
            } else if skipped > 0 && called_off + skipped >= count {
                self.toast(trf("job.skipped", &[("count", &skipped)]), false);
            } else {
                // Items called off one by one are not counted as done.
                let key = match kind {
                    OpKind::Copy => "job.copied",
                    OpKind::Move => "job.moved",
                    OpKind::Trash => "job.trashed",
                    OpKind::Delete => "job.deleted",
                };
                let mut msg = trf(key, &[("count", &(count - called_off - skipped))]);
                if called_off > 0 {
                    msg.push_str(&trf("job.and_cancelled", &[("count", &called_off)]));
                }
                if skipped > 0 {
                    msg.push_str(&trf("job.and_skipped", &[("count", &skipped)]));
                }
                self.toast(msg, false);
            }
        }
        for p in &mut self.panels {
            for t in &mut p.tabs {
                t.refresh();
            }
        }
        self.stats.forget_changed(&changed);
    }

    /// Looks for a newer release in the background. A check asked for tells
    /// its outcome; the one at startup speaks only of a newer release.
    pub fn check_for_update(&mut self, manual: bool) {
        if let Some((msg, error)) = self.updater.check(&self.ctx, manual) {
            self.toast(msg, error);
        }
    }

    /// Downloads the offered release and puts it in place.
    pub fn start_update(&mut self, rel: crate::update::Release) {
        if let Some((msg, error)) = self.updater.start(&self.ctx, rel) {
            self.toast(msg, error);
        }
    }

    /// The Google Drive item clicked while it has no drive: offers to
    /// install or start the app (or tells it is still getting ready).
    pub fn open_gdrive_prompt(&mut self) {
        let status = self.gdrive_status_now();
        let prompt = match (status.exe, status.running) {
            (None, _) => GdrivePrompt::NotInstalled,
            (Some(exe), false) => GdrivePrompt::NotRunning(exe),
            (Some(_), true) => {
                self.toast(tr("gdrive.no_drive"), false);
                return;
            }
        };
        self.overlay.gdrive_prompt = Some((prompt, self.ctx.viewport_id()));
    }

    /// The menu's Google Drive: opens Google Drive for desktop, or offers to
    /// install it.
    pub fn google_drive(&mut self) {
        match self.gdrive_status_now().exe {
            None => self.overlay.gdrive_prompt = Some((GdrivePrompt::NotInstalled, self.ctx.viewport_id())),
            Some(exe) => match crate::gdrive_desktop::launch(&exe) {
                Ok(()) => self.toast(tr("gdrive.opened"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
        }
    }

    /// Asks Google Drive for desktop to quit (when it runs).
    pub fn quit_google_drive(&mut self) {
        let status = self.gdrive_status_now();
        match (status.exe, status.running) {
            (Some(exe), true) => match crate::gdrive_desktop::quit(&exe) {
                Ok(()) => self.toast(tr("gdrive.quitting"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            (None, _) => self.toast(tr("gdrive.not_installed_short"), false),
            (Some(_), false) => self.toast(tr("gdrive.not_running_short"), false),
        }
    }

    /// The state of Google Drive for desktop looked at now (the one kept is
    /// up to five seconds old: just after the app quits it can still look
    /// running).
    pub(crate) fn gdrive_status_now(&mut self) -> crate::gdrive_desktop::Status {
        let drives = self.drives.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let status = crate::gdrive_desktop::status(&drives);
        *self.gdrive_status.lock().unwrap_or_else(|e| e.into_inner()) = status.clone();
        status
    }

    /// Registers "Open in FileR" in Explorer's menus, or removes it, as
    /// the option says (at start too: the executable may have moved).
    fn apply_explorer_menu(&mut self) {
        let want = (self.opts.explorer_menu, i18n::current());
        if self.explorer_menu_applied.as_ref() == Some(&want) {
            return;
        }
        let first = self.explorer_menu_applied.is_none();
        self.explorer_menu_applied = Some(want.clone());
        if let Err(e) = crate::explorer_menu::apply(want.0, &tr("explorer_menu.label")) {
            self.toast(trf("explorer_menu.failed", &[("error", &e)]), true);
        } else if !first {
            self.toast(tr(if want.0 { "explorer_menu.added" } else { "explorer_menu.removed" }), false);
        }
    }

    /// Where a new window starts (the option).
    pub fn new_window_path(&self) -> PathBuf {
        match self.opts.new_window_show {
            NewWindowShow::ThisPc => PathBuf::new(),
            NewWindowShow::Home => dirs::home_dir().unwrap_or_default(),
        }
    }

    /// Takes the requests of FileRs started later from `rx`, as from the
    /// pipe (see `App::new`).
    #[cfg(test)]
    pub fn take_requests_from(&mut self, rx: std::sync::mpsc::Receiver<crate::instance::Asked>) {
        self.instance_rx = Some(rx);
    }

    /// Handles what FileRs started later asked of this one, before anything
    /// on the frame decides to close (see `frame`): a window opened keeps
    /// FileR open as one opened a moment before does (#569). Each sender is
    /// told on the main window's next frame, once FileR did not come to end
    /// on this one (the quit command, another window). Told to end, FileR
    /// tells none, nor opens what comes: on its last frame, once every
    /// window is drawn, it refuses them (the other FileR opening the window
    /// itself once this one is gone), or, its closing called off on that
    /// frame (a job begun), takes them (see `settle_ending`). Told the
    /// window was taken, it would close with FileR; refused, it would open
    /// it in a FileR of its own as this one stays, which takes no more
    /// requests once it refused one (see `instance::Server::serve`). As the
    /// session ends, they do not keep FileR open as Windows closes it (they
    /// wait for it to decide), and those opened are saved with the windows,
    /// to open again at the next start, their senders told at once: Windows
    /// ends FileR at any moment (refused then, another FileR would start as
    /// the session ends, and save its window alone).
    fn take_instance_requests(&mut self) {
        let Some(rx) = &self.instance_rx else { return };
        if self.quitting && !self.quit_called_off {
            self.asked_waiting.extend(rx.try_iter());
            return;
        }
        for a in std::mem::take(&mut self.asked_untold) {
            a.done();
        }
        if self.session_ending && self.pending_since.is_some() {
            return;
        }
        let asked: Vec<crate::instance::Asked> = rx.try_iter().collect();
        if asked.is_empty() {
            return;
        }
        for a in &asked {
            self.open_as_asked(&a.request);
        }
        if self.session_ending {
            self.save_all();
            asked.into_iter().for_each(crate::instance::Asked::done);
            return;
        }
        self.asked_untold.extend(asked);
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// Opens the window another FileR asked for. FileR closing (waiting for
    /// its jobs), it stays open for it (#553): the window would close with
    /// it, and would take nothing, behind the dialog shown in another.
    pub(crate) fn open_as_asked(&mut self, request: &crate::instance::Request) {
        use crate::instance::Request;
        let path = match request {
            Request::NewWindow => self.new_window_path(),
            Request::Open(path) => path.clone(),
        };
        let vid = self.open_window(path);
        self.call_off_close(vid);
    }

    /// FileR may restart for the update put in place: no job runs, and it
    /// is not closing (asking about the jobs, waiting for them or for what
    /// they asked, or ending now: it would open again, closed as asked). It
    /// starts the new version the next time (#553). Nor before the FileRs
    /// whose windows it opened are told so (on the next frame): refused as
    /// it ends, they would open them themselves as the new version starts,
    /// which opens them again, saved (#569). Nor while what was asked off
    /// the UI thread is not finished (a shortcut opened, read): it would
    /// end before opening it (#578).
    pub(crate) fn may_restart_for_update(&self) -> bool {
        self.jobs.is_empty() && self.overlay.jobs_close.is_none() && !self.quitting && self.asked_untold.is_empty() && !self.asking()
    }

    /// Takes no more requests of FileRs started later, as FileR restarts for
    /// an update (the new version started). Those that came meanwhile (the
    /// UI held up saving and starting it, up to a second for an executable
    /// just written: their senders may have been told they were taken) are
    /// opened, and saved with the windows for the new version to open, then
    /// their senders told so; those that come after are refused at once,
    /// and ask the new version (#578).
    pub(crate) fn take_last_requests(&mut self) {
        let Some(rx) = self.instance_rx.take() else { return };
        let asked: Vec<crate::instance::Asked> = rx.try_iter().collect();
        drop(rx);
        if asked.is_empty() {
            return;
        }
        for a in &asked {
            self.open_as_asked(&a.request);
        }
        self.save_all();
        asked.into_iter().for_each(crate::instance::Asked::done);
    }

    fn poll_update(&mut self) {
        if let Some(exe) = self.updater.restart_due(self.may_restart_for_update()) {
            self.save_all();
            // The new version takes the pipe over: the FileRs asking as this
            // one ends wait for it, refused (this one takes no more
            // requests), instead of one becoming the running FileR (#578).
            match crate::instance::start_taking_over(&exe, self.serving.as_ref()) {
                Ok(()) => {
                    self.take_last_requests();
                    platform::hide_thread_windows();
                    if let Some(serving) = &self.serving {
                        serving.wait_idle(Duration::from_secs(1));
                    }
                    platform::end_drive_asks();
                    std::process::exit(0)
                }
                Err(e) => self.toast(trf("update.restart_failed", &[("error", &e)]), true),
            }
        }
        if let Some((msg, error)) = self.updater.poll(self.jobs.is_empty()) {
            self.toast(msg, error);
        }
    }

    fn apply_appearance(&mut self) {
        let lang = i18n::current();
        let (scheme, pal, dark) = resolve_scheme(&self.opts, &self.ctx);
        if lang != self.applied.0 {
            theme::install_fonts(&self.ctx, &lang, self.serif_fonts);
        }
        if lang != self.applied.0 || (self.opts.font_size - self.applied.1).abs() > 0.01 || scheme != self.applied.2 {
            self.pal = pal;
            self.dark = dark;
            theme::apply_style(&self.ctx, &self.pal, self.dark, self.opts.font_size);
            self.applied = (lang, self.opts.font_size, scheme);
            self.applied_misc = None;
        }
        let misc = (self.opts.round_corners, self.opts.animations, self.opts.show_tooltips);
        if self.applied_misc != Some(misc) {
            self.applied_misc = Some(misc);
            widgets::set_round(misc.0);
            let r = egui::CornerRadius::same(if misc.0 { 6 } else { 0 });
            self.ctx.style_mut(|s| {
                let w = &mut s.visuals.widgets;
                for v in [&mut w.noninteractive, &mut w.inactive, &mut w.hovered, &mut w.active, &mut w.open] {
                    v.corner_radius = r;
                }
                s.visuals.window_corner_radius = r;
                s.visuals.menu_corner_radius = r;
                s.animation_time = if misc.1 { 1.0 / 12.0 } else { 0.0 };
                s.interaction.tooltip_delay = if misc.2 { 0.5 } else { f32::INFINITY };
            });
        }
        if self.opts.reverse_scroll {
            self.ctx.input_mut(|i| {
                i.smooth_scroll_delta = -i.smooth_scroll_delta;
                i.raw_scroll_delta = -i.raw_scroll_delta;
            });
        }
    }

    /// File Pilot's address bar: the GoTo palette, filled with the current
    /// folder and selected so typing replaces it.
    pub fn open_address(&mut self, panel: u64) {
        self.active_panel = panel;
        let path = self.tab().path.clone();
        let mut st = PaletteState::default();
        if !fsutil::is_this_pc(&path) {
            st.query = format!("{}\\", path.display().to_string().trim_end_matches('\\'));
            st.select_all = true;
        }
        self.goto_list = None;
        self.open_popup(Popup::GoTo { st, collapsed: HashSet::new(), nav: GoNav::default() });
    }

    pub fn save_all(&mut self) {
        self.store_views();
        {
            let prev = self.wins.cur;
            self.activate(0);
            // Each window's place in pixels, its size in its own points (it
            // is shown at its monitor's scale), where it goes back to when
            // maximized, minimized or full screen.
            let ppp = self.ppp_of(&self.ctx, 0);
            let (place, root) = self.window_to_keep(0);
            if let Some(p) = place {
                let size = p.size(ppp);
                let pos_px = p.pos_px();
                self.state.window = Some(crate::settings::WindowGeometry { pos: [pos_px[0] as f32 / ppp, pos_px[1] as f32 / ppp], size: [size.x, size.y], maximized: p.maximized, pos_px: Some(pos_px) });
            }
            self.state.session = Some(crate::persist::save_node(&root, &self.panels));
            let handles: Vec<isize> = (0..self.wins.list.len()).map(|i| self.hwnd_of(i)).collect();
            self.state.window_order = platform::front_to_back(&handles);
            self.state.windows = (1..self.wins.list.len())
                .map(|i| {
                    let ppp = self.ppp_of(&self.ctx, i);
                    let (place, root) = self.window_to_keep(i);
                    crate::settings::SavedWindow {
                        session: crate::persist::save_node(&root, &self.panels),
                        pos: place.map(|p| [p.rect.0 as f32 / ppp, p.rect.1 as f32 / ppp]),
                        size: place.map(|p| p.size(ppp)).map(|s| [s.x, s.y]),
                        pos_px: place.map(|p| p.pos_px()),
                        maximized: place.is_some_and(|p| p.maximized),
                    }
                })
                .collect();
            self.activate(prev);
        }
        self.state.sidebar_visible = Some(self.sidebar_visible);
        self.state.sidebar_width = Some(self.sidebar_w);
        self.state.inspector_width = Some(self.inspector_w);
        self.state.inspector_height = Some(self.inspector_h);
        self.state.collapsed_sections = self.collapsed.iter().cloned().collect();
        self.save_state();
        self.save_options();
    }

    /// Saves the options changed in this FileR, keeping the ones another
    /// FileR saved meanwhile (and taking those on).
    /// Not saved (the file could not be read or written): kept as changed,
    /// to be saved again a moment later.
    pub fn save_options(&mut self) {
        if self.persist.save_options(&mut self.opts) {
            commands::set_user_keys(&self.opts.key_bindings);
        }
        // What changes before the next save is due (or what could not be
        // saved) is saved on a frame a moment later.
        self.ctx.request_repaint_after_for(BUSY_FRAME_EVERY, egui::ViewportId::ROOT);
    }

    /// Saves what changed in this FileR's state (the folder views
    /// remembered so far too), keeping what another FileR saved meanwhile
    /// and taking that on.
    pub fn save_state(&mut self) {
        self.store_views();
        self.persist.save_state(&mut self.state);
    }

    // ------------------------------------------------------------ input

    /// Tab (and Ctrl+Tab) also moves egui's keyboard focus to the next
    /// widget, a tab or a sidebar row; while a widget has it, egui reports
    /// that it wants the keys and none reach the listing. Only a text field
    /// keeps the focus (dialogs keep theirs).
    fn drop_widget_focus(&mut self, ctx: &Context) {
        // A dialog of buttons keeps its own focus: egui's would take Enter
        // and Space to a widget behind it.
        if self.button_dialog_open() {
            if let Some(id) = ctx.memory(|m| m.focused()) {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
            return;
        }
        if self.dialog_open() {
            return;
        }
        if let Some(id) = ctx.memory(|m| m.focused()) {
            if egui::TextEdit::load_state(ctx, id).is_none() {
                ctx.memory_mut(|m| m.surrender_focus(id));
            }
        }
    }

    /// A dialog or a popup shows: the keys go to it, not to the window.
    pub(crate) fn dialog_open(&self) -> bool {
        self.front_dialog().is_some()
    }

    /// A dialog asking shows (not a popup): it keeps its button's focus.
    fn button_dialog_open(&self) -> bool {
        self.front_dialog().is_some_and(|d| d != Dialog::Popup)
    }

    /// The dialog shown of those asking (in its own window): one at a time,
    /// as each takes Enter and Escape and keeps its button's focus, so the
    /// keys go to the one seen. The others wait, not drawn. A popup shows
    /// only with none of them (see `close_popup_under_dialog`). FileR
    /// closing while jobs run asks what to do with them before anything
    /// else (but a window's locked tabs); then, closing once they are done,
    /// it waits behind what they ask (a name already there). Asking whether
    /// to close now, or closing now, it stays in front of what they ask:
    /// a click meant for it would answer that (#560). What copies cut short
    /// as FileR last ended left (#561) is told before an update is offered.
    pub(crate) fn front_dialog(&self) -> Option<Dialog> {
        use crate::overlay::CloseStage;
        let jobs_asked = self.overlay.jobs_close.as_ref().map(|c| matches!(c.stage, CloseStage::Asked | CloseStage::Ending) || c.now_asked);
        if self.overlay.close_prompt.is_some() {
            Some(Dialog::Close)
        } else if jobs_asked == Some(true) {
            Some(Dialog::Jobs)
        } else if self.overlay.confirm.is_some() {
            Some(Dialog::Confirm)
        } else if self.overlay.clash_vid.is_some() {
            Some(Dialog::Clash)
        } else if jobs_asked == Some(false) {
            Some(Dialog::Jobs)
        } else if self.overlay.unfinished.is_some() {
            Some(Dialog::Unfinished)
        } else if self.updater.offer.is_some() {
            Some(Dialog::Update)
        } else if self.overlay.gdrive_prompt.is_some() {
            Some(Dialog::Gdrive)
        } else if self.overlay.popup.is_some() {
            Some(Dialog::Popup)
        } else {
            None
        }
    }

    /// A dialog asking (a name already there, from a job in the background,
    /// say) closes the popup open, as Escape would: shown over it, the
    /// dialog takes the keys, and the popup would hide it. A bookmark being
    /// edited is kept, and opened again as it was once the dialogs go (in
    /// the same window, the bookmark still there, once it is in front:
    /// window `vid` is drawn, `focused` or not).
    fn close_popup_under_dialog(&mut self, vid: egui::ViewportId, focused: bool) {
        if !self.button_dialog_open() {
            if focused {
                self.reopen_bm_edit(vid);
            }
            return;
        }
        self.close_popup();
    }

    /// The bookmark held being edited opens again in its window once that
    /// is `here` (drawn and in front) with no popup; its window gone, or the
    /// bookmark changed meanwhile, it is dropped.
    fn reopen_bm_edit(&mut self, here: egui::ViewportId) {
        let Some(vid) = self.held_bm_edit.as_ref().map(|h| h.3) else { return };
        let window = self.wins.list.iter().any(|w| w.vid == vid && !w.closing);
        if window && (vid != here || self.overlay.popup.is_some()) {
            return;
        }
        let Some((at, bm, edit, vid)) = self.held_bm_edit.take() else { return };
        let same = crate::bookmarks::get(self.bm_tree(), &at) == Some(&bm);
        if window && same {
            let _ = self.overlay.open_popup(Popup::BookmarkEdit { at, edit }, vid);
            self.ctx.request_repaint_of(vid);
        }
    }

    // ------------------------------------------------------------ commands


    pub(crate) fn sort_by(&mut self, key: SortKey) {
        let t = self.tab_mut();
        let asc = if t.sort == key { !t.ascending } else { true };
        t.set_sort(key, asc);
    }

    pub fn panel_rect(&self, id: u64) -> Rect {
        self.panel_rects
            .iter()
            .find(|(p, _)| *p == id)
            .map(|(_, r)| *r)
            .unwrap_or_else(|| self.ctx.screen_rect())
    }

    pub(crate) fn activate_targets(&mut self) {
        // Shortcuts to folders go to their folders, as the folders do.
        let targets = self.tab().target_entries().iter().map(|e| (e.path.clone(), e.is_dir)).collect();
        self.open_targets(targets);
    }

    /// Puts the saved folder views into the state (the earlier per-folder
    /// sort memory has been carried over into them).
    pub fn store_views(&mut self) {
        let (saved, default) = crate::views::snapshot();
        self.state.saved_views = saved;
        self.state.default_view = default;
        self.state.folder_views.clear();
    }

    /// Swaps the detail columns of a panel's tab with the working copy in
    /// `col_order` / `col_w` (drawing, the column menu and fitting use it).
    pub fn swap_columns(&mut self, panel: u64) {
        let App { panels, col_order, col_w, .. } = self;
        if let Some(p) = panels.iter_mut().find(|p| p.id == panel) {
            let t = p.tab_mut();
            std::mem::swap(col_order, &mut t.columns);
            std::mem::swap(col_w, &mut t.col_widths);
        }
    }

    pub fn open_folder_dropdown(&mut self, panel: u64, dir: PathBuf, pos: Pos2) {
        let items = if fsutil::is_this_pc(&dir) {
            platform::drive_roots()
        } else {
            fsutil::list_subdirs(&dir, self.opts.show_hidden)
        };
        self.open_popup(Popup::Folder { panel, dir, pos, sel: 0, items });
    }

    // ------------------------------------------------------------ acts

    fn apply_acts(&mut self) {
        let acts = std::mem::take(&mut self.acts);
        for a in acts {
            match a {
                Act::Cmd(c) => self.exec(c),
                Act::ActivatePanel(id) => self.active_panel = id,
                Act::ActivateTab(id, i) => {
                    self.active_panel = id;
                    if let Some(p) = self.panel_mut(id) {
                        p.active = i.min(p.tabs.len() - 1);
                    }
                }
                Act::CloseTab(id, i) => self.close_tab(id, i),
                Act::NewTabIn(id) => {
                    self.active_panel = id;
                    self.exec(Cmd::NewTab);
                }
                Act::Navigate(id, path) => {
                    self.active_panel = id;
                    if let Some(p) = self.panel_mut(id) {
                        p.tab_mut().navigate(path);
                    }
                }
                Act::NavigateActive(path) => self.tab_mut().navigate(path),
                Act::NewTabAt(path) => self.open_tab_in(self.active_panel, path),
                Act::OpenEntry(id, e) => {
                    self.active_panel = id;
                    if e.is_dir {
                        self.tab_mut().navigate(e.path.clone());
                    } else {
                        self.open_file(&e.path);
                    }
                }
                Act::ContextMenu(id, bg) => self.open_context_menu(id, bg),
                Act::DropOnFile(target, files, _) if !self.shell_may_take(files.iter().chain([&target]).map(PathBuf::as_path)) => {}
                Act::DropOnFile(target, files, mods) => {
                    // On a thread of its own (a shell extension does the
                    // work and can take a while), kept a little for handlers
                    // that finish their work through messages.
                    let (tx, ctx) = (self.dropped.0.clone(), self.ctx.clone());
                    crate::shell::spawn_sta(Duration::from_secs(10), move || {
                        let r = crate::shell::drop_on(&target, &files, mods.ctrl || mods.command, mods.shift, mods.alt).map_err(|e| e.message());
                        let _ = tx.send((target, r));
                        ctx.request_repaint();
                    });
                }
                Act::CancelBusy(p) => {
                    for j in &self.jobs {
                        if j.cancel_item(&p) {
                            break;
                        }
                    }
                }
                Act::Drop(paths, dest, mods) => self.drop_paths(paths, dest, mods),
                Act::Rename(id, old, name) => self.rename(id, old, name),
                Act::Popup(p) => self.open_popup(p),
                Act::StartDrag => self.ctx.send_viewport_cmd(egui::ViewportCommand::StartDrag),
                Act::ToggleMaximize => {
                    let max = self.ctx.input(|i| i.viewport().maximized.unwrap_or(false));
                    self.ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(!max));
                }
                Act::SortBy(id, key) => {
                    self.active_panel = id;
                    self.sort_by(key);
                }
                Act::ToggleBookmarkPath(p) => self.toggle_bookmark(p),
                Act::Bookmarks(BmOp::Remove(at)) => self.ask_remove_bookmark(at),
                Act::Bookmarks(op) => self.bookmark_op(op),
                Act::SidebarMove { section, from, to, after } => {
                    // Starts from the order shown now (every item, hidden ones too).
                    let now: Vec<String> = self.sidebar_items(&section).into_iter().map(|e| e.key).collect();
                    let order = self.state.sidebar.item_order.entry(section).or_default();
                    *order = now;
                    if let Some(i) = order.iter().position(|k| *k == from) {
                        let k = order.remove(i);
                        let j = order.iter().position(|x| *x == to).map_or(order.len(), |j| j + usize::from(after));
                        order.insert(j.min(order.len()), k);
                    }
                    self.save_state();
                }
                Act::SidebarSectionMove { from, to, after } => {
                    let mut order: Vec<String> = self.state.sidebar.sections().iter().map(|s| s.to_string()).collect();
                    if let Some(i) = order.iter().position(|k| *k == from) {
                        let k = order.remove(i);
                        let j = order.iter().position(|x| *x == to).map_or(order.len(), |j| j + usize::from(after));
                        order.insert(j.min(order.len()), k);
                    }
                    self.state.sidebar.order = order;
                    self.save_state();
                }
                Act::ToggleExpand(id, path) => {
                    if let Some(p) = self.panel_mut(id) {
                        let t = p.tab_mut();
                        if t.is_expanded(&path) {
                            t.collapse(&path);
                        } else {
                            t.expand(&path, false);
                        }
                    }
                }
                Act::DropTab { from, index, to, zone, copy } => self.drop_tab(from, index, to, zone, copy),
                Act::TearOffTab { from, index, copy } => self.tear_off_tab(from, index, copy),
                Act::Address(id) => self.open_address(id),
            }
        }
    }
}

impl eframe::App for App {
    fn raw_input_hook(&mut self, ctx: &Context, raw_input: &mut egui::RawInput) {
        self.other_buttons_cancel_drags(ctx, &mut raw_input.events);
        if std::mem::take(&mut self.inject_release) {
            let pos = raw_input.events.iter().rev().find_map(|e| match e {
                egui::Event::PointerMoved(p) => Some(*p),
                _ => None,
            });
            // First in the frame: moves seen while the button still counted
            // as held would start a new drag of the item under the press.
            raw_input.events.insert(
                0,
                egui::Event::PointerButton {
                    pos: pos.unwrap_or(Pos2::ZERO),
                    button: egui::PointerButton::Primary,
                    pressed: false,
                    modifiers: raw_input.modifiers,
                },
            );
        }
    }

    fn update(&mut self, ctx: &Context, frame: &mut eframe::Frame) {
        if self.hwnd == 0 {
            self.hwnd = frame_hwnd(frame);
            crate::shell::accept_drops(self.hwnd, &self.os_drops, &self.ctx, egui::ViewportId::ROOT);
        }
        // Shown by eframe once this first frame is drawn.
        platform::let_show(std::mem::take(&mut self.held_hidden));
        self.frame_with_windows(ctx);
    }
}

impl App {
    /// Something is dragged with the left button: an item, a tab, files over
    /// another window, or anything egui drags (`left`: egui takes the left
    /// button as held).
    fn left_drags(&self, ctx: &Context, left: bool) -> bool {
        self.wins.tab_drag.is_some() || self.wins.file_cross.is_some() || (left && (egui::DragAndDrop::has_any_payload(ctx) || ctx.dragged_id().is_some()))
    }

    /// In the main window's input, before egui sees it: while the left
    /// button drags, another button pressed cancels the drag, as in
    /// Explorer. Its press and its release are dropped: egui would take
    /// them for a click on what is under the pointer (a middle click
    /// opening the folder there in a new tab). A button held from before
    /// the drag cancels it as it is let go, and Escape cancels a tab or
    /// files over another window, as egui cancels its own drags. The other
    /// windows get no `raw_input_hook` from eframe: they drop the buttons
    /// themselves (`platform::cancel_drags_by_buttons`), and ask here to
    /// cancel.
    fn other_buttons_cancel_drags(&mut self, ctx: &Context, events: &mut Vec<egui::Event>) {
        use egui::{Event, Key, PointerButton};
        let mut left = ctx.input(|i| i.pointer.primary_down());
        if !left {
            self.drag_cancelled = false;
        }
        let mut active = self.drag_cancelled || self.left_drags(ctx, left);
        let ours = self.wins.tab_drag.is_some() || self.wins.file_cross.is_some();
        // Asked by another window (`platform::cancel_drags_by_buttons`).
        let mut cancel = platform::take_drag_cancel();
        let swallowed = &mut self.swallowed_buttons;
        events.retain(|e| match *e {
            Event::PointerButton { button: PointerButton::Primary, pressed, .. } => {
                left = pressed;
                active &= pressed;
                true
            }
            Event::PointerButton { button, pressed, .. } => {
                let bit = 1u8 << button as u8;
                if pressed && active {
                    *swallowed |= bit;
                    cancel = true;
                    false
                } else if pressed {
                    *swallowed &= !bit;
                    true
                } else if *swallowed & bit != 0 {
                    *swallowed &= !bit;
                    false
                } else {
                    cancel |= active;
                    true
                }
            }
            Event::Key { key: Key::Escape, pressed: true, .. } if active && ours => {
                cancel = true;
                false
            }
            _ => true,
        });
        if cancel {
            self.cancel_drags(ctx);
            self.drag_cancelled = left;
        } else if !left {
            self.drag_cancelled = false;
        }
    }

    /// In a window other than the main one, once egui has taken the input:
    /// another button (or Escape, for a tab or files over another window)
    /// cancels the drag as in `other_buttons_cancel_drags`. The click it
    /// makes cannot be dropped there: only one the window let through, as
    /// it did not know of the drag yet (see `tell_left_drag`).
    fn other_buttons_cancel_drags_late(&mut self, ctx: &Context) {
        use egui::{Event, Key, PointerButton};
        let left = ctx.input(|i| i.pointer.primary_down());
        if !self.left_drags(ctx, left) {
            return;
        }
        let ours = self.wins.tab_drag.is_some() || self.wins.file_cross.is_some();
        let cancel = ctx.input(|i| {
            i.raw.events.iter().any(|e| match *e {
                Event::PointerButton { button, .. } => button != PointerButton::Primary,
                Event::Key { key: Key::Escape, pressed: true, .. } => ours,
                _ => false,
            })
        });
        if cancel {
            self.cancel_drags(ctx);
        }
    }

    /// Cancels whatever the left button drags: egui's drag and its payload,
    /// a tab, files over another window, and what a listing keeps while
    /// the button is held (the rubber band, a column moved by its header).
    /// Nothing is dropped.
    fn cancel_drags(&mut self, ctx: &Context) {
        egui::DragAndDrop::clear_payload(ctx);
        ctx.stop_dragging();
        self.wins.file_cross = None;
        self.cancel_tab_drag(ctx);
        for p in &mut self.panels {
            let shown = p.active;
            for (i, t) in p.tabs.iter_mut().enumerate() {
                p.pointer.cancel_drags(ctx, t, i == shown);
            }
        }
        ctx.request_repaint();
    }

    /// Tells the windows what the left button drags, for them to drop the
    /// other buttons (`platform::cancel_drags_by_buttons`): after each
    /// window is drawn, the main one first, as egui's drag is the window's.
    fn tell_left_drag(&self, ctx: &Context) {
        let left = ctx.input(|i| i.pointer.primary_down());
        let elsewhere = ctx.viewport_id() != egui::ViewportId::ROOT && platform::left_drag().0;
        let ours = self.wins.tab_drag.is_some() || self.wins.file_cross.is_some();
        platform::set_left_drag(elsewhere || self.left_drags(ctx, left), ours);
    }

    /// One frame of all windows: the main one, the others, what FileR
    /// ending does once all are drawn (`settle_ending`), then the next
    /// frame asked for as they are all shown now (`ask_next_frame`).
    pub fn frame_with_windows(&mut self, ctx: &Context) {
        self.frame(ctx);
        self.show_windows(ctx);
        self.settle_ending(ctx);
        self.ask_next_frame(ctx);
    }

    /// One UI frame.
    pub fn frame(&mut self, ctx: &Context) {
        crate::widgets::clear_cancelled_conversion(ctx);
        self.activate(0);
        self.put_adopted(ctx);
        // The main window's last tab went to another window: filled first,
        // as all below takes each panel to have a tab.
        if std::mem::take(&mut self.wins.main_empty) {
            if let Some(k) = self.heir_window(&[]) {
                self.adopt_window(ctx, k);
            } else if let Some(p) = self.panels.iter_mut().find(|p| p.tabs.is_empty()) {
                let home = dirs::home_dir().unwrap_or_default();
                p.tabs.push(Tab::new(ctx, home, ViewMode::Details));
                p.active = 0;
            }
        }
        // Options changed (a command, a menu) are saved at once, not at
        // exit, where another FileR would have saved over them.
        if self.persist.options_due(&self.opts) {
            self.save_options();
        }
        // Before FileR decides here to close (the requests to close
        // gathered, the jobs it waited for done, #569).
        self.take_instance_requests();
        if let Some((vid, carry)) = self.close_request.take() {
            self.close_window(ctx, vid, carry);
        }
        self.take_close_requests(ctx);
        self.restack_windows();
        self.apply_appearance();
        self.poll();
        self.apply_explorer_menu();
        self.tab_drag_tick(ctx);
        self.file_cross_tick(ctx);
        // How each folder was last shown is remembered for it.
        for p in &mut self.panels {
            if !p.tabs.is_empty() {
                p.tab_mut().remember_view();
            }
        }
        self.track_places();
        self.window_ui(ctx);
    }

    /// Asks for a frame only for what needs one with nothing else asking
    /// (what works in the background asks as it finds something: the
    /// folders' watches, the drives, the places of the sidebar, the
    /// overlays, the item the inspector shows): for the message shown to
    /// go; every `BUSY_FRAME_EVERY` while a job runs; and every
    /// `READING_FRAME_EVERY` while a folder shown is read with nothing
    /// listed yet (the listing says so once that takes a while). Nothing
    /// changing, the app draws nothing (#533).
    fn ask_next_frame(&mut self, ctx: &Context) {
        let shown = std::mem::take(&mut self.window_shown);
        let mut wait: Option<Duration> = None;
        let mut within = |d: Duration| wait = Some(wait.map_or(d, |w| w.min(d)));
        if let Some(ends) = self.overlay.toast_ends() {
            within(crate::repaint::once_due(ends.saturating_duration_since(Instant::now())));
        }
        let reading = self.panels.iter().filter_map(|p| p.tabs.get(p.active)).any(|t| t.rows.is_empty() && t.is_loading());
        if !self.jobs.is_empty() {
            within(BUSY_FRAME_EVERY);
        }
        if shown && reading {
            within(READING_FRAME_EVERY);
        }
        if let Some(w) = wait {
            ctx.request_repaint_after_for(w, egui::ViewportId::ROOT);
        }
    }

    pub fn window_ui(&mut self, ctx: &Context) {
        let vid = ctx.viewport_id();
        self.wins.drawing = Some(vid);
        self.window_shown |= ctx.input(|i| i.viewport().minimized) != Some(true);
        // Cancelled from this window (`platform::cancel_drags_by_buttons`):
        // its egui drag (a column's edge, a scroll bar, text) is stopped
        // here, by its own context, not by the main window's.
        if platform::take_drag_cancel_in(self.hwnd) {
            self.cancel_drags(ctx);
        }
        if vid != egui::ViewportId::ROOT {
            self.other_buttons_cancel_drags_late(ctx);
        }
        crate::widgets::note_clicks(ctx);
        let focused = ctx.input(|i| i.focused);
        if focused {
            self.wins.last_focused = vid;
        }
        if self.hwnd != 0 && self.applied_corners != Some(self.opts.round_corners) {
            self.applied_corners = Some(self.opts.round_corners);
            platform::set_window_corners(self.hwnd, self.opts.round_corners);
        }
        // A menu or a palette closes once its window is no longer in front
        // (another window, another app, a window of the shell), as menus do
        // in Windows: drawn only there, it would keep the keys from every
        // window (#393).
        if self.overlay.popup_left_behind(vid, focused) {
            self.close_popup();
        }
        if focused {
            self.drop_widget_focus(ctx);
            self.handle_keys(ctx);
        }
        self.handle_os_drop(ctx);
        // No item under a dialog asking takes it (as a drag in FileR has it,
        // see `block_behind_dialog`): unseen, it would go there unseen.
        self.os_drag = self.os_drops.dragged_over(self.hwnd).filter(|_| !self.button_dialog_open()).map(|d| crate::shell::OsDragFrame { into: d.into, items: Vec::new() });
        self.close_popup_under_dialog(vid, focused);

        // A bookmark's rename whose field is not drawn (the sidebar hidden,
        // the row not shown) ends: the keys would wait for the field.
        let bm_renaming = self.bm_renaming.is_some();
        self.bm_field_drawn = false;
        self.title_rects.clear();
        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(self.pal.bg))
            .show(ctx, |ui| {
                self.draw(ui);
            });
        self.show_drop_places(ctx);
        if bm_renaming && !self.bm_field_drawn {
            self.bm_renaming = None;
        }
        if self.button_dialog_open() {
            block_behind_dialog(ctx, &self.title_rects);
        }
        if self.front_dialog() == Some(Dialog::Popup) && self.overlay.popup_in(vid) {
            self.draw_popups(ctx);
        }
        if self.front_dialog() == Some(Dialog::Confirm) && self.overlay.confirm_in(vid) {
            self.draw_confirm(ctx);
        }
        if self.front_dialog() == Some(Dialog::Clash) && self.overlay.clash_in(vid) {
            self.draw_clash(ctx);
        }
        // Once for all windows (FileR's, not one of a window), in the one
        // last in the front: restored with others, the main one may be
        // behind them, which wait for it.
        if self.front_dialog() == Some(Dialog::Unfinished) && self.wins.cur == self.focused_window() {
            self.draw_unfinished(ctx);
        }
        // In the window last in the front: the one taking the keys, which
        // wait for the answer in every window.
        if self.front_dialog() == Some(Dialog::Update) && self.wins.cur == self.focused_window() {
            self.draw_update(ctx);
        }
        if self.front_dialog() == Some(Dialog::Gdrive) && self.overlay.gdrive_in(vid) {
            self.draw_gdrive_prompt(ctx);
        }
        if self.overlay.toast_in(vid) {
            self.draw_toast(ctx);
        }
        self.draw_drag(ctx);
        self.draw_file_cross(ctx);
        self.apply_acts();
        self.fit_window_to_inspectors(ctx);
        self.overlay.stay_in(vid);

        self.open_redirects();
        if self.front_dialog() == Some(Dialog::Close) && self.overlay.close_prompt == Some(vid) {
            self.draw_close_prompt(ctx);
        }
        if self.front_dialog() == Some(Dialog::Jobs) && self.overlay.jobs_close.as_ref().is_some_and(|c| c.window == vid) {
            self.draw_jobs_close(ctx);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            // Decided a moment later, once the requests sent with this one
            // (to the other windows) have come too.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.pending_closes.contains(&vid) {
                self.pending_closes.push(vid);
            }
            self.pending_since.get_or_insert_with(Instant::now);
            ctx.request_repaint_after_for(crate::repaint::once_due(CLOSE_GATHER), egui::ViewportId::ROOT);
        }
        // Options changed in this window are saved on the next frame (at
        // its start, see `frame`), not once something else is drawn.
        if self.persist.options_due(&self.opts) {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
        self.tell_left_drag(ctx);
        self.wins.drawing = None;
    }

    /// Stacks the restored windows as they were at exit.
    fn restack_windows(&mut self) {
        let Some(order) = &self.wins.restack else { return };
        let handles: Vec<isize> = order.iter().filter(|i| **i < self.wins.list.len()).map(|i| self.hwnd_of(*i)).collect();
        if handles.contains(&0) {
            return;
        }
        platform::stack_windows(&handles);
        self.wins.restack = None;
    }

    /// Fits the current window to the inspectors of its panels opened,
    /// closed or moved since the last frame: one that grew the window for
    /// its inspector narrows it again as the inspector closes (or moves),
    /// and with `Options::inspector_grows_window`, an inspector opened
    /// grows it, the panel keeping its listing's size. Maximized or full
    /// screen, the window keeps its size: where it goes back to grows (or
    /// narrows) instead.
    fn fit_window_to_inspectors(&mut self, ctx: &Context) {
        // Out of full screen, winit puts the window back (and where it goes
        // back to) once the frame is over: a few frames are let pass first.
        let seen = self.fs_seen.entry(ctx.viewport_id()).or_insert((self.fullscreen, 0));
        if seen.0 && !self.fullscreen {
            seen.1 = FULL_SCREEN_SETTLE;
        } else if seen.1 > 0 {
            seen.1 -= 1;
        }
        seen.0 = self.fullscreen;
        self.fs_just_left = seen.1 > 0;
        if self.fs_just_left {
            ctx.request_repaint();
        }
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let ppp = self.ppp_of(ctx, self.wins.cur);
        for id in ids {
            self.settle_growth(id, ppp);
            let Some(p) = self.panel_mut(id) else { continue };
            let Some(was) = p.inspector_was.take() else { continue };
            let now = p.inspector.as_ref().map(|i| i.below);
            if was == now {
                continue;
            }
            self.shrink_for_inspector(id, ppp);
            if let Some(below) = now.filter(|_| self.opts.inspector_grows_window) {
                self.grow_for_inspector(id, below, ppp);
            }
        }
    }

    /// The current window's state, for the inspector's fitting: None while
    /// it is hidden, minimized or snapped beside others (left as it is).
    /// Just out of full screen, it counts as in it still.
    fn window_state(&self) -> Option<WinFit> {
        if self.wins.list.get(self.wins.cur).is_none_or(|w| w.hidden_frames.is_some()) {
            return None;
        }
        if self.fullscreen || self.fs_just_left {
            Some(WinFit::FullScreen)
        } else if win_ops::sized_freely(self.hwnd) {
            Some(WinFit::Free)
        } else if win_ops::is_maximized(self.hwnd) {
            Some(WinFit::Maximized)
        } else {
            None
        }
    }

    /// Where the current window goes back to (pixels): in full screen (or
    /// just out of it), as last seen out of it; else its placement.
    fn back_rect(&self) -> Option<(i32, i32, i32, i32)> {
        if self.window_state() == Some(WinFit::FullScreen) {
            self.wins.list.get(self.wins.cur)?.normal.map(|n| n.0)
        } else {
            win_ops::normal_place(self.hwnd).map(|n| n.0)
        }
    }

    /// The panels of the current window laid out in a window at `rect`
    /// (pixels) at `ppp` pixels per point.
    fn layout_at(&self, rect: (i32, i32, i32, i32), ppp: f32) -> Vec<(u64, Rect)> {
        layout_at(&self.root, rect, ppp, if self.sidebar_visible { self.sidebar_w } else { 0.0 })
    }

    /// Puts the growth of panel `id`'s window, kept for later, on it once
    /// it can: on the window once back to its size from maximized (the
    /// splits too), on the window or where it goes back to once out of
    /// full screen, and the narrowing for an inspector closed in full
    /// screen once out of it.
    fn settle_growth(&mut self, id: u64, ppp: f32) {
        let Some(g) = self.panel(id).and_then(|p| p.grown.clone()) else { return };
        if g.put == Put::Window && !g.closing {
            return;
        }
        let state = self.window_state();
        if matches!(state, None | Some(WinFit::FullScreen)) {
            return;
        }
        if g.closing {
            if let Some(p) = self.panel_mut(id) {
                p.grown = None;
            }
            self.narrow_back(id, g, ppp);
            return;
        }
        let mut g = g;
        // The window, or where it goes back to, is as the growth this one
        // took the place of (closed in full screen) left it, or as before.
        let from = g.prior.as_ref().map_or(g.before, |p| p.after);
        let undo = |root: &mut Node, g: &Grown| {
            if let Some(p) = g.prior.as_ref().filter(|p| p.put == Put::Window) {
                put_splits(root, &p.ratios, true);
            }
        };
        let keep = match (g.put, state) {
            (Put::Back, Some(WinFit::Free)) => {
                put_splits(&mut self.root, &g.ratios, false);
                g.put = Put::Window;
                true
            }
            (Put::Back, _) => true,
            (Put::Waiting, Some(WinFit::Free)) => match win_ops::window_rect(self.hwnd).and_then(|w| moved_like(w, from, g.after)) {
                Some(to) => {
                    win_ops::set_window_rect(self.hwnd, to);
                    undo(&mut self.root, &g);
                    put_splits(&mut self.root, &g.ratios, false);
                    g.put = Put::Window;
                    true
                }
                None => false,
            },
            (Put::Waiting, _) => match win_ops::normal_place(self.hwnd).and_then(|n| moved_like(n.0, from, g.after)) {
                Some(to) => {
                    win_ops::set_normal_rect(self.hwnd, to);
                    undo(&mut self.root, &g);
                    g.put = Put::Back;
                    true
                }
                None => false,
            },
            (Put::Window, _) => true,
        };
        g.prior = None;
        if let Some(p) = self.panel_mut(id) {
            p.grown = keep.then_some(g);
        }
    }

    /// Grows the current window for panel `id`'s inspector opened `below`
    /// (else on the right), so that its listing keeps its size, as far as
    /// the work area of its monitor allows (see `grown_rect`). Maximized,
    /// where it goes back to grows instead (as large as its listing is
    /// there), the splits once it is back; full screen, that is done once
    /// out of it. Opened again in full screen where it closed there (the
    /// window not narrowed yet), the growth is kept; opened the other way,
    /// it takes the place of that growth.
    fn grow_for_inspector(&mut self, id: u64, below: bool, ppp: f32) {
        let Some(state) = self.window_state() else { return };
        let prior = self.panel_mut(id).and_then(|p| p.grown.take_if(|g| g.closing));
        if let Some(mut g) = prior.clone().filter(|g| g.below == below) {
            g.closing = false;
            if let Some(p) = self.panel_mut(id) {
                p.grown = Some(g);
            }
            return;
        }
        let (share, min) = if below { (self.inspector_h, INSPECTOR_MIN_H) } else { (self.inspector_w, INSPECTOR_MIN_W) };
        let shares = (self.inspector_w, self.inspector_h);
        let Some(work) = win_ops::work_area(self.hwnd) else { return };
        // The window (or where it goes back to) and the panels' tree as
        // they would be without the growth closed in full screen.
        let mut root = self.root.clone();
        let (win, rects) = if state == WinFit::Free {
            let Some(win) = win_ops::window_rect(self.hwnd) else { return };
            (win, self.panel_rects.clone())
        } else {
            let Some(back) = self.back_rect() else { return };
            let back = match &prior {
                Some(g) => ungrow(back, &mut root, &self.layout_at(back, ppp), &[(id, g)], shares, ppp, self.title_h()),
                None => back,
            };
            (back, layout_at(&root, back, ppp, if self.sidebar_visible { self.sidebar_w } else { 0.0 }))
        };
        let Some(r) = rects.iter().find(|(p, _)| *p == id).map(|(_, r)| *r) else { return };
        let listing = if below { r.height() - self.title_h() } else { r.width() };
        let px = (growth_for(listing, share, min) * ppp).round() as i32;
        let to = grown_rect(win, if below { (0, px) } else { (px, 0) }, work);
        if to == win && prior.is_none() {
            return;
        }
        let (after, put) = match state {
            WinFit::Free => {
                let Some(after) = win_ops::set_window_rect(self.hwnd, to) else { return };
                (after, Put::Window)
            }
            WinFit::Maximized => {
                win_ops::set_normal_rect(self.hwnd, to);
                (to, Put::Back)
            }
            WinFit::FullScreen => (to, Put::Waiting),
        };
        let size = |r: (i32, i32, i32, i32)| if below { r.3 - r.1 } else { r.2 - r.0 };
        let got = (size(after) - size(win)) as f32 / ppp;
        let ratios = if put == Put::Window {
            give_growth(&mut self.root, &rects, id, !below, got)
        } else {
            give_growth(&mut root, &rects, id, !below, got)
        };
        if let Some(p) = self.panel_mut(id) {
            p.grown = Some(Grown { below, before: win, after, share, ratios, put, closing: false, prior: prior.map(Box::new) });
        }
    }

    /// Narrows the current window again as panel `id`'s inspector, which
    /// grew it, closes or moves (see `narrow_back`); in full screen, once
    /// out of it.
    fn shrink_for_inspector(&mut self, id: u64, ppp: f32) {
        let Some(g) = self.panel_mut(id).and_then(|p| p.grown.take()) else { return };
        if self.window_state() == Some(WinFit::FullScreen) {
            // Not put yet: the growth it took the place of is on the window
            // still.
            let g = if g.put == Put::Waiting { g.prior.map(|p| *p) } else { Some(g) };
            if let Some(p) = self.panel_mut(id) {
                p.grown = g.map(|g| Grown { closing: true, ..g });
            }
            return;
        }
        self.narrow_back(id, g, ppp);
    }

    /// Narrows the current window (maximized, where it goes back to) for
    /// panel `id`'s inspector `g` closed or moved: back to its size and
    /// splits before if only moved since (neither it nor the inspector
    /// sized), else by the inspector's size (see `ungrow`). Nothing while
    /// it is minimized or snapped.
    fn narrow_back(&mut self, id: u64, g: Grown, ppp: f32) {
        let g = match g.put {
            Put::Waiting => match g.prior {
                Some(p) => *p,
                None => return,
            },
            _ => g,
        };
        let shares = (self.inspector_w, self.inspector_h);
        match self.window_state() {
            Some(WinFit::Free) => {
                // Grown only where it goes back to (back from maximized
                // since, not seen yet): its splits are as before.
                let splits = g.put == Put::Window;
                let Some(win) = win_ops::window_rect(self.hwnd) else { return };
                if let Some(to) = moved_back(win, &g, shares) {
                    win_ops::set_window_rect(self.hwnd, to);
                    if splits {
                        put_splits(&mut self.root, &g.ratios, true);
                    }
                    return;
                }
                let Some(r) = self.panel_rects.iter().find(|(p, _)| *p == id).map(|(_, r)| *r) else { return };
                let listing = if g.below { r.height() - self.title_h() } else { r.width() };
                let to = narrowed(win, &g, listing, shares, ppp);
                let Some(after) = win_ops::set_window_rect(self.hwnd, to) else { return };
                if splits {
                    let size = |r: (i32, i32, i32, i32)| if g.below { r.3 - r.1 } else { r.2 - r.0 };
                    let lost = (size(win) - size(after)) as f32 / ppp;
                    give_growth(&mut self.root, &self.panel_rects, id, !g.below, -lost);
                }
            }
            Some(WinFit::Maximized) => {
                let Some(back) = self.back_rect() else { return };
                let (rects, title_h) = (self.layout_at(back, ppp), self.title_h());
                let to = ungrow(back, &mut self.root, &rects, &[(id, &g)], shares, ppp, title_h);
                win_ops::set_normal_rect(self.hwnd, to);
            }
            _ => {}
        }
    }

    /// Where window `i` goes back to and its panels' tree, with their
    /// inspectors closed (they are not kept): narrowed back as closing the
    /// inspectors that grew it would (see `ungrow`), maximized or full
    /// screen too (where it goes back to). What is saved of it.
    pub fn window_to_keep(&self, i: usize) -> (Option<crate::wins::Placement>, Node) {
        let mut root = if i == self.wins.cur { self.root.clone() } else { self.wins.list[i].st.root.clone() };
        let Some(mut p) = self.placement_of(i) else { return (None, root) };
        let mut ids = Vec::new();
        root.leaves(&mut ids);
        // One not put yet: the growth it took the place of, if any, is.
        let grown: Vec<(u64, &Grown)> = ids
            .iter()
            .filter_map(|id| {
                let g = self.panel(*id)?.grown.as_ref()?;
                Some((*id, if g.put == Put::Waiting { g.prior.as_deref()? } else { g }))
            })
            .collect();
        if grown.is_empty() {
            return (Some(p), root);
        }
        let ppp = self.ppp_of(&self.ctx, i);
        let rects = layout_at(&root, p.rect, ppp, if self.sidebar_visible { self.sidebar_w } else { 0.0 });
        p.rect = ungrow(p.rect, &mut root, &rects, &grown, (self.inspector_w, self.inspector_h), ppp, self.title_h());
        (Some(p), root)
    }
}

/// Frames let pass after a window leaves full screen before its growth for
/// an inspector is put on it (see `App::fit_window_to_inspectors`).
const FULL_SCREEN_SETTLE: u8 = 3;

/// What a window is, for the inspector's fitting (see
/// `App::window_state`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WinFit {
    Free,
    Maximized,
    FullScreen,
}

/// Least size of a window (points), as its builder gives it.
const WINDOW_MIN: (f32, f32) = (520.0, 320.0);

/// The panels of `root` laid out in a window at `rect` (pixels) at `ppp`
/// pixels per point, beside a sidebar `side_w` points wide (as
/// `App::draw` lays them out).
pub fn layout_at(root: &Node, rect: (i32, i32, i32, i32), ppp: f32, side_w: f32) -> Vec<(u64, Rect)> {
    let size = egui::Vec2::new((rect.2 - rect.0) as f32 / ppp, (rect.3 - rect.1) as f32 / ppp);
    let content = Rect::from_min_max(Pos2::new(side_w, 0.0), size.to_pos2());
    let mut rects = Vec::new();
    root.layout(content, &mut Vec::new(), &mut rects, &mut Vec::new());
    rects
}

/// `to` moved as far as `now` is from `from`, if `now` is as large as
/// `from` (pixels: left, top, right, bottom).
fn moved_like(now: (i32, i32, i32, i32), from: (i32, i32, i32, i32), to: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    let size = |r: (i32, i32, i32, i32)| (r.2 - r.0, r.3 - r.1);
    if size(now) != size(from) {
        return None;
    }
    let (dx, dy) = (now.0 - from.0, now.1 - from.1);
    Some((to.0 + dx, to.1 + dy, to.2 + dx, to.3 + dy))
}

/// Where a window at `win` (pixels) goes back to as the inspector that
/// grew it (`g`) closes, if it was only moved since: its size before, as
/// far from where it was then as it moved. None if it or the inspector
/// (`shares`: the inspector's shares now, on the right / below) was sized.
pub fn moved_back(win: (i32, i32, i32, i32), g: &Grown, shares: (f32, f32)) -> Option<(i32, i32, i32, i32)> {
    let share = if g.below { shares.1 } else { shares.0 };
    if share != g.share {
        return None;
    }
    moved_like(win, g.after, g.before)
}

/// Puts the splits `ratios` changed for an inspector on `root`: as they
/// were before (`back`) or after, those not changed since.
fn put_splits(root: &mut Node, ratios: &[(Vec<bool>, f32, f32)], back: bool) {
    for (path, before, after) in ratios {
        let (from, to) = if back { (*after, *before) } else { (*before, *after) };
        if let Some(r) = root.ratio_mut(path).filter(|r| **r == from) {
            *r = to;
        }
    }
}

/// A window at `win` (pixels) narrowed (shortened, below) by the size of
/// the inspector `g` grew it for, the inspector's listing `listing` points
/// across, at `ppp` pixels per point: not under its least size.
fn narrowed(win: (i32, i32, i32, i32), g: &Grown, listing: f32, shares: (f32, f32), ppp: f32) -> (i32, i32, i32, i32) {
    let (share, min) = if g.below { (shares.1, INSPECTOR_MIN_H) } else { (shares.0, INSPECTOR_MIN_W) };
    let px = (inspector_extent(listing, share, min) * ppp).round() as i32;
    if g.below {
        (win.0, win.1, win.2, (win.3 - px).max(win.1 + (WINDOW_MIN.1 * ppp).round() as i32).min(win.3))
    } else {
        (win.0, win.1, (win.2 - px).max(win.0 + (WINDOW_MIN.0 * ppp).round() as i32).min(win.2), win.3)
    }
}

/// `rect` (a window's or where it goes back to, pixels) and its panels'
/// tree `root` (laid out there as `rects`, at `ppp` pixels per point, their
/// tab strips `title_h` high) with the inspectors of `grown` (by panel)
/// closed, as closing them would leave them: back to the size and splits
/// before for each that only moved the window since, else narrowed by the
/// inspector's size now. The splits of one that grew only where the window
/// goes back to are as before already.
pub fn ungrow(mut rect: (i32, i32, i32, i32), root: &mut Node, rects: &[(u64, Rect)], grown: &[(u64, &Grown)], shares: (f32, f32), ppp: f32, title_h: f32) -> (i32, i32, i32, i32) {
    let mut left = grown.to_vec();
    while let Some(k) = left.iter().position(|(_, g)| moved_back(rect, g, shares).is_some()) {
        let (_, g) = left.remove(k);
        rect = moved_back(rect, g, shares).unwrap_or(rect);
        if g.put == Put::Window {
            put_splits(root, &g.ratios, true);
        }
    }
    for (id, g) in left {
        let Some(r) = rects.iter().find(|(p, _)| *p == id).map(|(_, r)| *r) else { continue };
        let listing = if g.below { r.height() - title_h } else { r.width() };
        let to = narrowed(rect, g, listing, shares, ppp);
        if g.put == Put::Window {
            let size = |r: (i32, i32, i32, i32)| if g.below { r.3 - r.1 } else { r.2 - r.0 };
            give_growth(root, rects, id, !g.below, -((size(rect) - size(to)) as f32 / ppp));
        }
        rect = to;
    }
    rect
}

/// What the inspector's fitting asks of the window: Windows', or in tests
/// a window kept in memory (`win_ops::FakeWindow`) for the thread, the
/// real one's while none is.
#[cfg(not(test))]
pub(crate) use crate::platform as win_ops;

#[cfg(test)]
pub(crate) mod win_ops {
    use crate::platform;

    /// A window (pixels: left, top, right, bottom), where it goes back to
    /// when maximized, its monitor's work area and whole, at the size the user gave
    /// it (`free`) or maximized (neither: snapped), and its least size,
    /// which Windows keeps it from going under.
    #[derive(Clone, Copy, Debug)]
    pub struct FakeWindow {
        pub rect: (i32, i32, i32, i32),
        pub normal: (i32, i32, i32, i32),
        pub work: (i32, i32, i32, i32),
        pub monitor: (i32, i32, i32, i32),
        pub free: bool,
        pub maximized: bool,
        pub min: (i32, i32),
    }

    thread_local! {
        pub static WINDOW: std::cell::Cell<Option<FakeWindow>> = const { std::cell::Cell::new(None) };
    }

    pub fn sized_freely(hwnd: isize) -> bool {
        WINDOW.get().map_or_else(|| platform::sized_freely(hwnd), |w| w.free && !w.maximized)
    }

    pub fn is_maximized(hwnd: isize) -> bool {
        WINDOW.get().map_or_else(|| platform::is_maximized(hwnd), |w| w.maximized)
    }

    pub fn window_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        WINDOW.get().map_or_else(|| platform::window_rect(hwnd), |w| Some(w.rect))
    }

    pub fn work_area(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
        WINDOW.get().map_or_else(|| platform::work_area(hwnd), |w| Some(w.work))
    }

    pub fn normal_place(hwnd: isize) -> Option<((i32, i32, i32, i32), bool)> {
        WINDOW.get().map_or_else(|| platform::normal_place(hwnd), |w| Some((if w.maximized { w.normal } else { w.rect }, w.maximized)))
    }

    pub fn set_window_rect(hwnd: isize, r: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
        let Some(mut w) = WINDOW.get() else { return platform::set_window_rect(hwnd, r) };
        w.rect = (r.0, r.1, r.2.max(r.0 + w.min.0), r.3.max(r.1 + w.min.1));
        WINDOW.set(Some(w));
        Some(w.rect)
    }

    pub fn set_normal_rect(hwnd: isize, r: (i32, i32, i32, i32)) {
        match WINDOW.get() {
            Some(w) => WINDOW.set(Some(FakeWindow { normal: r, ..w })),
            None => platform::set_normal_rect(hwnd, r),
        }
    }

    /// Maximized on its work area, going back to where it is.
    pub fn maximize() {
        let w = WINDOW.get().unwrap();
        WINDOW.set(Some(FakeWindow { normal: w.rect, rect: w.work, maximized: true, ..w }));
    }

    /// Back from maximized to where it goes back to.
    pub fn restore() {
        let w = WINDOW.get().unwrap();
        WINDOW.set(Some(FakeWindow { rect: w.normal, maximized: false, ..w }));
    }
}

/// Points to grow a panel by for its inspector, so that its listing keeps
/// `listing` points beside (or above) it: the inspector's extent in the
/// panel grown (see `inspector_extent`).
pub fn growth_for(listing: f32, share: f32, min: f32) -> f32 {
    // The listing's extent grows with the panel's (by steps of a point at
    // most): the least whole number of points that leaves it as large.
    let kept = |d: f32| listing + d - inspector_extent(listing + d, share, min);
    let (mut lo, mut hi) = (0.0f32, (listing * 20.0).max(4.0 * min).ceil());
    while hi - lo > 1.0 {
        let mid = ((lo + hi) / 2.0).floor();
        if kept(mid) + 0.01 >= listing {
            hi = mid;
        } else {
            lo = mid;
        }
    }
    if kept(lo) + 0.01 >= listing {
        lo
    } else {
        hi
    }
}

/// A window's rectangle `win` (pixels: left, top, right, bottom) grown by
/// `grow` (right, down) within `work`, its monitor's work area: moved left
/// (up) as far as it must to stay in it, not past its edge, and grown only
/// as far as it fits. A window as large as the work area already does not
/// grow.
pub fn grown_rect(win: (i32, i32, i32, i32), grow: (i32, i32), work: (i32, i32, i32, i32)) -> (i32, i32, i32, i32) {
    let axis = |lo: i32, hi: i32, d: i32, wlo: i32, whi: i32| -> (i32, i32) {
        let size = hi - lo;
        if d <= 0 || size >= whi - wlo {
            return (lo, hi);
        }
        let want = (size + d).min(whi - wlo);
        let lo2 = if lo + want > whi { (whi - want).max(wlo.min(lo)) } else { lo };
        (lo2, lo2 + want.min((whi - lo2).max(size)))
    };
    let (l, r) = axis(win.0, win.2, grow.0, work.0, work.2);
    let (t, b) = axis(win.1, win.3, grow.1, work.1, work.3);
    (l, t, r, b)
}

/// Gives panel `id` all of `d` points its window grew by (lost, below
/// zero), across (in width; else in height), the other panels keeping
/// their sizes: the splits on the way to it, side by side (across) or
/// stacked, are changed, as `rects` (the panels before) lay them out. The
/// splits changed: their paths, and their ratios before and after.
pub fn give_growth(root: &mut Node, rects: &[(u64, Rect)], id: u64, across: bool, d: f32) -> Vec<(Vec<bool>, f32, f32)> {
    type Changed = Vec<(Vec<bool>, f32, f32)>;
    fn walk(n: &mut Node, rects: &[(u64, Rect)], id: u64, across: bool, d: f32, path: &mut Vec<bool>, out: &mut Changed) -> Option<(Rect, bool)> {
        match n {
            Node::Leaf(p) => rects.iter().find(|(r, _)| r == p).map(|(_, r)| (*r, *p == id)),
            Node::Split { vertical, ratio, a, b } => {
                path.push(false);
                let ra = walk(a, rects, id, across, d, path, out);
                path.pop();
                path.push(true);
                let rb = walk(b, rects, id, across, d, path, out);
                path.pop();
                let ((ra, ina), (rb, inb)) = (ra?, rb?);
                if *vertical != across && (ina || inb) {
                    let ext = |r: Rect| if across { r.width() } else { r.height() };
                    let a_ext = ext(ra) + crate::layout::GAP;
                    let whole = a_ext + ext(rb);
                    let to = ((a_ext + if ina { d } else { 0.0 }) / (whole + d)).clamp(0.1, 0.9);
                    if to != *ratio {
                        out.push((path.clone(), *ratio, to));
                        *ratio = to;
                    }
                }
                Some((ra.union(rb), ina || inb))
            }
        }
    }
    let mut out = Vec::new();
    walk(root, rects, id, across, d, &mut Vec::new(), &mut out);
    out
}

/// How long close requests sent together are gathered.
const CLOSE_GATHER: Duration = Duration::from_millis(200);

/// How often the app draws while a job runs: what it shows is looked at
/// again only as it is drawn (a job's progress).
const BUSY_FRAME_EVERY: Duration = Duration::from_secs(1);

/// How often the app draws while a folder shown is read with nothing listed
/// yet: the listing says it is being read once that takes a while, seen
/// only as it is drawn (then it asks as often itself).
pub(crate) const READING_FRAME_EVERY: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------- helpers

/// Whether the drives show alike: the same drives, named and sized alike,
/// their free space told alike and their bars as long to a thousandth.
fn drives_shown_alike(a: &[DriveInfo], b: &[DriveInfo]) -> bool {
    let shown = |d: &DriveInfo| {
        let used = (d.total > 0).then(|| ((1.0 - d.free as f64 / d.total as f64) * 1000.0).round() as u32);
        (d.root.clone(), d.letter, d.label.clone(), d.kind, d.total, fsutil::format_size(d.free), used)
    };
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| shown(x) == shown(y))
}

#[cfg(test)]
mod drive_tests {
    use super::*;

    #[test]
    fn drives_show_otherwise_only_for_what_is_drawn() {
        let gb = 1u64 << 30;
        let drive = |letter: char, free: u64| DriveInfo { root: PathBuf::from(format!("{letter}:\\")), letter, label: "Disk".into(), kind: crate::platform::DriveKind::Fixed, total: 500 * gb, free };
        // 100.55 GiB free: told as 100.5 GiB.
        let free = 100 * gb + gb * 11 / 20;
        let kept = vec![drive('C', free)];
        let alike = |list: Vec<DriveInfo>| drives_shown_alike(&kept, &list);
        // A few files written: the same free space told, the same bar.
        assert!(alike(vec![drive('C', free - 4096)]));
        assert!(!alike(vec![drive('C', free - gb / 10)]), "less free space told");
        assert!(!alike(vec![drive('C', free), drive('D', gb)]), "a drive added");
        assert!(!alike(Vec::new()), "the drive gone");
        assert!(!alike(vec![DriveInfo { label: "Other".into(), ..drive('C', free) }]), "named otherwise");
    }
}

/// The chosen scheme `(id, palette, dark)`; when following the system, its
/// side (dark or light) comes from Windows and the softness from the chosen
/// scheme.
fn resolve_scheme(opts: &Options, ctx: &Context) -> (String, Palette, bool) {
    let system_dark = opts.follow_system_theme.then(|| ctx.system_theme().map_or(true, |t| t == egui::Theme::Dark));
    crate::scheme::resolve(&opts.color_scheme, system_dark)
}

fn window_handle(cc: &eframe::CreationContext<'_>) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match cc.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

fn frame_hwnd(frame: &eframe::Frame) -> isize {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    match frame.window_handle().map(|h| h.as_raw()) {
        Ok(RawWindowHandle::Win32(h)) => h.hwnd.get(),
        _ => 0,
    }
}

impl State {
    pub fn sidebar_w_or_default(&self) -> f32 {
        self.sidebar_width.unwrap_or(188.0).clamp(140.0, 480.0)
    }
    pub fn inspector_size_or_default(&self) -> (f32, f32) {
        (
            self.inspector_width.unwrap_or(INSPECTOR_W).clamp(INSPECTOR_MIN, INSPECTOR_MAX),
            self.inspector_height.unwrap_or(INSPECTOR_H).clamp(INSPECTOR_MIN, INSPECTOR_MAX),
        )
    }
}

/// Default share of the panel for the inspector on the right / below, and
/// the range it can be dragged to.
pub const INSPECTOR_W: f32 = 0.42;
pub const INSPECTOR_H: f32 = 0.45;
pub const INSPECTOR_MIN: f32 = 0.1;
pub const INSPECTOR_MAX: f32 = 0.9;
/// Fewest points the inspector and the listing keep beside / above each
/// other.
pub const INSPECTOR_MIN_W: f32 = 240.0;
pub const INSPECTOR_MIN_H: f32 = 150.0;

/// Points the inspector takes of `total` for `share`, leaving at least
/// `min` to it and to the listing (half each when `total` is smaller).
pub fn inspector_extent(total: f32, share: f32, min: f32) -> f32 {
    let lo = min.min(total / 2.0);
    (total * share).round().clamp(lo, (total - lo).max(lo))
}
