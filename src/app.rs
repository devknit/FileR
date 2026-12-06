//! Application state; commands run in `exec`, the keyboard in `input`.
//! Rendering lives in `ui_chrome`, `ui_panel` and `ui_popups`.
//! What the application does to bookmarks, files, the shell's context
//! menu, tabs and panels, closing windows and dragged files is in `app/`.

use crate::commands::{self, Cmd};
use crate::folder_stats::FolderStats;
use crate::fsutil;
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
            grid: (1, 1),
            page_rows: 20,
            pointer: Default::default(),
        }
    }

    /// Shows the inspector below the listing or to its right; closes it when
    /// it is there already.
    pub fn toggle_inspector(&mut self, below: bool) {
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
        if let Some(mut i) = self.inspector.take() {
            i.clear();
            self.closed_inspector = Some(i);
        }
    }

    pub fn tab(&self) -> &Tab {
        &self.tabs[self.active.min(self.tabs.len() - 1)]
    }

    pub fn tab_mut(&mut self) -> &mut Tab {
        let i = self.active.min(self.tabs.len() - 1);
        &mut self.tabs[i]
    }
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
    /// The inspector's image filter, opened above the button at `anchor`.
    InspectorFilter { panel: u64, anchor: Pos2, sel: usize },
    /// The inspector's image channels, opened above the button at `anchor`.
    InspectorChannels { panel: u64, anchor: Pos2, sel: usize },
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

    /// Its folder is still there (or it shows This PC).
    fn there(&self) -> bool {
        fsutil::is_this_pc(&self.path) || self.path.is_dir()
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

pub struct NewFile {
    panel: u64,
    dir: PathBuf,
    /// The kind of file asked for (".txt").
    ext: String,
    /// The names in the folder before.
    before: HashSet<std::ffi::OsString>,
    until: Instant,
}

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
    opened: (std::sync::mpsc::Sender<(PathBuf, Result<(), String>)>, std::sync::mpsc::Receiver<(PathBuf, Result<(), String>)>),
    /// Context menu items of the handlers are being looked up.
    pub ext_probing: bool,
    /// Name of the item whose context menu the items were taken from.
    pub ext_sample: Option<String>,
    /// Menu being built: token, anchor, target paths, request time.
    /// A shell menu being built: token, anchor, items, when asked, and the
    /// window it opens in.
    pub pending_menu: Option<(u64, Pos2, Vec<PathBuf>, Instant, egui::ViewportId)>,
    /// The "still waiting for the shell" notice was shown for this token.
    menu_wait_noted: u64,
    /// A file the shell's New menu is making: named once it turns up.
    pub new_file: Option<NewFile>,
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
    /// Requests of FileRs started later (bring forward, new window, open).
    instance_rx: Option<std::sync::mpsc::Receiver<crate::instance::Asked>>,
    /// "Open in FileR" in Explorer's menus as last registered (and the
    /// language of its title); None until checked at start.
    explorer_menu_applied: Option<(bool, String)>,
    /// The pointer left the window during a drag: one frame without the
    /// drag card is shown first, since the window is not repainted while
    /// Windows runs the drag.
    handoff_pending: bool,
    /// A drag handed to Windows came back over the window: no new hand-off
    /// until egui has seen the pointer inside again.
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
    /// Where the main window is and how large, last seen not maximized or
    /// minimized (saved at exit).
    pub geometry: Option<crate::settings::WindowGeometry>,
    /// The main window, maximized while hidden: kept from showing until it
    /// has been drawn (see `platform::maximize_hidden`).
    pub held_hidden: isize,
    /// The popup, the confirmation, the question about a name already
    /// there and the message shown, and the window each belongs to.
    pub overlay: crate::overlay::Overlay,
    /// The update check and download, and the release offered.
    pub updater: crate::update::Updater,
    /// Google Drive for desktop: installed, running (looked at with the
    /// drives).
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
    /// Saved and closing: the main window's close goes through.
    quitting: bool,
    /// The tab clicked last: a double click toggles its lock only when both
    /// clicks were on it.
    pub tab_last_click: Option<u64>,
    /// What this FileR last read or wrote of the options and the state:
    /// only what changed since goes over the files (another FileR may have
    /// saved its own changes, a bookmark say, meanwhile).
    persist: crate::persist::Persist,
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
        if place.1 {
            app.held_hidden = hwnd;
        }
        if let Some(server) = server {
            let (tx, rx) = std::sync::mpsc::channel();
            let ctx = cc.egui_ctx.clone();
            server.serve(tx, move || ctx.request_repaint());
            app.instance_rx = Some(rx);
        }
        if app.opts.check_updates {
            app.check_for_update(false);
        }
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
            let (at, place) = match w.restore_at() {
                Some(crate::settings::RestoreAt::Pixels(px)) => {
                    let place = crate::wins::Place::at(px);
                    (Some(place.create_at(platform::primary_scale())), Some(place))
                }
                Some(crate::settings::RestoreAt::Points(p)) => (Some(Pos2::new(p[0], p[1])), None),
                None => (None, None),
            };
            let vid = app.wins.new_vid();
            app.wins.list.push(crate::wins::Win {
                vid,
                st: crate::wins::WinState { root, active_panel: active, ..Default::default() },
                builder: crate::wins::window_builder(at, size),
                closing: false,
                hidden_frames: Some(0),
                focus_on_show: false,
                place,
                maximize: w.maximized,
            });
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
            let drives = drives.clone();
            let gdrive_status = gdrive_status.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let list = platform::list_drives();
                *gdrive_status.lock().unwrap() = crate::gdrive_desktop::status(&list);
                *drives.lock().unwrap() = list;
                ctx.request_repaint();
                std::thread::sleep(Duration::from_secs(5));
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
            ext_probing: false,
            ext_sample: None,
            pending_menu: None,
            new_file: None,
            menu_wait_noted: 0,
            ctx,
            hwnd,
            persist: crate::persist::Persist::new(&opts, &state),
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
            instance_rx: None,
            explorer_menu_applied: None,
            handoff_pending: false,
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
            geometry: None,
            held_hidden: 0,
            overlay: crate::overlay::Overlay::default(),
            updater: crate::update::Updater::default(),
            gdrive_status,
            held_bm_edit: None,
            close_request: None,
            pending_closes: Vec::new(),
            pending_since: None,
            quitting: false,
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
        }
    }

    pub fn toast(&mut self, msg: String, error: bool) {
        let here = self.here();
        self.overlay.toast(msg, error, here);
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
        self.poll_new_file();
        self.poll_jobs();
        self.poll_update();
        self.overlay.expire_toast();
    }

    fn poll_jobs(&mut self) {
        let here = self.here();
        self.overlay.clash_asked(self.jobs.iter().any(|j| j.clash().is_some()), here);
        let mut finished = Vec::new();
        // What the jobs done changed.
        let mut changed = Vec::new();
        self.jobs.retain(|j| {
            let p = j.progress.lock().unwrap();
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
            // What the Recycle Bin refused: delete permanently instead? (as
            // Explorer asks)
            if let Some((_, why)) = not_trashed.first() {
                let why = why.clone();
                let paths: Vec<PathBuf> = not_trashed.into_iter().map(|(p, _)| p).collect();
                if self.overlay.confirm.is_none() {
                    self.open_confirm(Confirm { paths, permanent: true, bookmark: None, not_trashed: Some(why) });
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
        let drives = self.drives.lock().unwrap().clone();
        let status = crate::gdrive_desktop::status(&drives);
        *self.gdrive_status.lock().unwrap() = status.clone();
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

    /// Handles what FileRs started later asked of this one.
    fn take_instance_requests(&mut self) {
        use crate::instance::Request;
        let Some(rx) = &self.instance_rx else { return };
        let asked: Vec<crate::instance::Asked> = rx.try_iter().collect();
        for a in asked {
            let path = match &a.request {
                Request::NewWindow => self.new_window_path(),
                Request::Open(path) => path.clone(),
            };
            self.open_window(path);
            a.done();
        }
    }

    fn poll_update(&mut self) {
        if let Some(exe) = self.updater.restart_due(self.jobs.is_empty()) {
            self.save_all();
            match std::process::Command::new(&exe).arg(crate::instance::WAIT_PID_ARG).arg(std::process::id().to_string()).spawn() {
                Ok(_) => std::process::exit(0),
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
        if self.geometry.is_some() {
            self.state.window = self.geometry;
        }
        {
            let prev = self.wins.cur;
            self.activate(0);
            self.state.session = Some(crate::persist::save_node(&self.root, &self.panels));
            let handles: Vec<isize> = (0..self.wins.list.len()).map(|i| self.hwnd_of(i)).collect();
            self.state.window_order = platform::front_to_back(&handles);
            self.state.windows = (1..self.wins.list.len())
                .map(|i| {
                    // The size in the window's own points (it is shown at
                    // its monitor's scale), the place in pixels.
                    let ppp = self.ppp_of(&self.ctx, i);
                    let normal = platform::normal_place(self.wins.list[i].st.hwnd);
                    let outer = normal.map(|(r, _)| r);
                    crate::settings::SavedWindow {
                        session: crate::persist::save_node(&self.wins.list[i].st.root, &self.panels),
                        pos: outer.map(|(l, t, _, _)| [l as f32 / ppp, t as f32 / ppp]),
                        size: outer.map(|(l, t, r, b)| [(r - l) as f32 / ppp, (b - t) as f32 / ppp]),
                        pos_px: outer.map(|(l, t, _, _)| [l, t]),
                        maximized: normal.is_some_and(|(_, m)| m),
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
    /// only with none of them (see `close_popup_under_dialog`).
    pub(crate) fn front_dialog(&self) -> Option<Dialog> {
        if self.overlay.close_prompt.is_some() {
            Some(Dialog::Close)
        } else if self.overlay.confirm.is_some() {
            Some(Dialog::Confirm)
        } else if self.overlay.clash_vid.is_some() {
            Some(Dialog::Clash)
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
        let targets: Vec<(PathBuf, bool)> = self
            .tab()
            .target_entries()
            .iter()
            .map(|e| match (e.is_dir, fsutil::folder_shortcut(&e.path)) {
                (false, Some(dir)) => (dir, true),
                _ => (e.path.clone(), e.is_dir),
            })
            .collect();
        if let [(p, true)] = targets.as_slice() {
            let p = p.clone();
            self.tab_mut().navigate(p);
            return;
        }
        for (p, dir) in targets {
            if dir {
                self.open_tab_in(self.active_panel, p);
            } else {
                self.open_file(&p);
            }
        }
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
                Act::DropOnFile(target, files, mods) => {
                    // On a thread of its own (a shell extension does the
                    // work and can take a while), kept a little for handlers
                    // that finish their work through messages.
                    let (tx, ctx) = (self.opened.0.clone(), self.ctx.clone());
                    crate::shell::spawn_sta(Duration::from_secs(10), move || {
                        let r = crate::shell::drop_on(&target, &files, mods.ctrl || mods.command, mods.shift, mods.alt).map(|_| ()).map_err(|e| e.message());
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
    fn raw_input_hook(&mut self, _ctx: &Context, raw_input: &mut egui::RawInput) {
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
        }
        // Shown by eframe once this first frame is drawn.
        platform::let_show(std::mem::take(&mut self.held_hidden));
        self.frame(ctx);
        self.show_windows(ctx);
    }
}

impl App {
    /// One UI frame.
    pub fn frame(&mut self, ctx: &Context) {
        self.activate(0);
        // The main window's last tab went to another window: filled first,
        // as all below takes each panel to have a tab.
        if std::mem::take(&mut self.wins.main_empty) {
            if self.wins.list.len() > 1 {
                self.adopt_window(ctx, self.wins.list.len() - 1);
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
        if let Some((vid, carry)) = self.close_request.take() {
            self.close_window(ctx, vid, carry);
        }
        self.take_close_requests(ctx);
        self.restack_windows();
        self.apply_appearance();
        self.poll();
        self.take_instance_requests();
        self.apply_explorer_menu();
        ctx.request_repaint_after(Duration::from_millis(1000));
        self.tab_drag_tick(ctx);
        self.file_cross_tick(ctx);
        // How each folder was last shown is remembered for it.
        for p in &mut self.panels {
            if !p.tabs.is_empty() {
                p.tab_mut().remember_view();
            }
        }
        self.track_geometry(ctx);
        self.window_ui(ctx);
    }

    /// Follows the main window's place and size (its normal one while it is
    /// maximized or minimized).
    fn track_geometry(&mut self, ctx: &Context) {
        let (outer, inner, maximized, minimized) = ctx.input(|i| {
            let v = i.viewport();
            (v.outer_rect, v.inner_rect, v.maximized.unwrap_or(false), v.minimized.unwrap_or(false))
        });
        if minimized {
            return;
        }
        match (outer, inner) {
            (Some(o), Some(r)) if !maximized && !self.fullscreen => {
                // The place in pixels too: the same on every monitor.
                let ppp = ctx.pixels_per_point();
                let pos_px = platform::window_rect(self.hwnd).map_or_else(|| crate::settings::points_to_px([o.min.x, o.min.y], ppp), |(l, t, _, _)| [l, t]);
                self.geometry = Some(crate::settings::WindowGeometry { pos: [o.min.x, o.min.y], size: [r.width(), r.height()], maximized: false, pos_px: Some(pos_px) });
            }
            _ => {
                if let Some(g) = &mut self.geometry {
                    g.maximized = maximized;
                }
            }
        }
    }
    pub fn window_ui(&mut self, ctx: &Context) {
        let vid = ctx.viewport_id();
        self.wins.drawing = Some(vid);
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
        self.overlay.stay_in(vid);

        self.open_redirects();
        if self.front_dialog() == Some(Dialog::Close) && self.overlay.close_prompt == Some(vid) {
            self.draw_close_prompt(ctx);
        }

        if ctx.input(|i| i.viewport().close_requested()) && !self.quitting {
            // Decided a moment later, once the requests sent with this one
            // (to the other windows) have come too.
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if !self.pending_closes.contains(&vid) {
                self.pending_closes.push(vid);
            }
            self.pending_since.get_or_insert_with(Instant::now);
            ctx.request_repaint_after_for(CLOSE_GATHER, egui::ViewportId::ROOT);
        }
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
}

/// How long close requests sent together are gathered.
const CLOSE_GATHER: Duration = Duration::from_millis(200);

// ---------------------------------------------------------------- helpers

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
