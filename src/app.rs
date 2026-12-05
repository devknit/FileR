//! Application state, command execution and keyboard handling.
//! Rendering lives in `ui_chrome`, `ui_panel` and `ui_popups`.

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
use crate::settings::{NewTabShow, NewWindowShow, Options, SavedNode, SavedTab, Startup, State, ViewMode};
use crate::widgets;
use crate::shell_menu::{MenuService, Reply, Target};
use crate::tab::{ListOptions, SortKey, Tab};
use crate::theme::{self, Palette};
use egui::{Context, Event, Key, Modifiers, Pos2, Rect};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const TITLE_H: f32 = 36.0;
pub const TOOLBAR_H: f32 = 30.0;
pub const HEADER_H: f32 = 28.0;
pub const BOTTOM_H: f32 = 36.0;
pub const VK_V: i32 = 0x56;
pub const VK_INSERT: i32 = 0x2D;
pub const VK_DELETE: i32 = 0x2E;
const VK_APPS: i32 = 0x5D;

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
    TabMenu { panel: u64, tab: usize, pos: Pos2, sel: usize },
    /// The menu of the tab strip's empty space.
    StripMenu { panel: u64, pos: Pos2, sel: usize },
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
}

impl ClosedTab {
    fn of(panel: u64, index: usize, t: &Tab) -> Self {
        Self {
            panel,
            index,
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
        t
    }
}

/// How many closed tabs are kept to open again.
const CLOSED_TABS: usize = 25;

/// The fields of the bookmark dialog.
#[derive(Clone, Debug, Default)]
pub struct BmEdit {
    pub name: String,
    pub path: String,
    pub args: String,
    /// Put the keyboard in the first field on the next frame.
    pub focus: bool,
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
    OpenEntryAt(u64, usize),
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
    pending_menu: Option<(u64, Pos2, Vec<PathBuf>, Instant, egui::ViewportId)>,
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
    pub popup: Option<Popup>,
    pub acts: Vec<Act>,
    pub jobs: Vec<Job>,
    pub clipboard: Option<(Vec<PathBuf>, bool)>,
    pub cut_set: HashSet<PathBuf>,
    pub toast: Option<(String, bool, Instant)>,
    pub confirm: Option<Confirm>,
    pub fullscreen: bool,
    pub filter_focus: bool,
    /// Width of each detail column by id (see `columns`; the name column
    /// takes the rest).
    pub col_w: [f32; crate::columns::COUNT],
    /// The detail columns shown, in order.
    pub col_order: Vec<usize>,
    paste_key_down: bool,
    insert_key_down: bool,
    apps_key_down: bool,
    pub popup_kind: Option<std::mem::Discriminant<Popup>>,
    /// Tab strip geometry of each panel from the last frame: (first tab x, tab width, count).
    pub strips: HashMap<u64, (f32, f32, usize)>,
    /// A tab strip too long for its panel scrolls: how far, by panel, with
    /// the active tab and the count it was last fitted to.
    pub tab_scroll: HashMap<u64, (f32, usize, usize)>,
    pub popup_age: u8,
    last_paste: Instant,
    applied: (String, f32, String),
    /// Round corners, animations, tooltips as last applied to the style.
    applied_misc: Option<(bool, bool, bool)>,
    /// Window corner rounding as last applied (needs the window handle).
    pub applied_corners: Option<bool>,
    /// A drag handed to Windows ate the button release; send egui one.
    inject_release: bool,
    /// Requests of FileRs started later (bring forward, new window, open).
    instance_rx: Option<std::sync::mpsc::Receiver<crate::instance::Asked>>,
    /// The window last in the foreground: the one a request goes to.
    pub last_focused: egui::ViewportId,
    /// "Open in FileR" in Explorer's menus as last registered (and the
    /// language of its title); None until checked at start.
    explorer_menu_applied: Option<(bool, String)>,
    /// The window being drawn.
    drawing: Option<egui::ViewportId>,
    /// Restored windows to stack as they were at exit (front first), once
    /// they all have their handles.
    restack: Option<Vec<usize>>,
    /// The pointer left the window during a drag: one frame without the
    /// drag card is shown first, since the window is not repainted while
    /// Windows runs the drag.
    handoff_pending: bool,
    /// A drag handed to Windows came back over the window: no new hand-off
    /// until egui has seen the pointer inside again.
    drag_returned: bool,
    /// Files dragged from one of our windows over another one.
    pub file_cross: Option<crate::wins::FileCross>,
    last_paths: HashMap<u64, PathBuf>,
    /// Every window; the current one's state is swapped into the fields
    /// above (see `wins`). Index 0 is the main window.
    pub wins: Vec<crate::wins::Win>,
    pub cur: usize,
    pub next_window: u64,
    /// A tab being dragged (across windows too).
    pub tab_drag: Option<crate::wins::TabDragState>,
    /// Where the dragged tab would land: (panel, zone), from the window under the pointer.
    pub tab_drop: Option<(u64, crate::tab::TabZone)>,
    /// The window under a dragged tab.
    pub tab_target: Option<usize>,
    /// The main window lost its last panel to another window.
    pub main_empty: bool,
    /// A bookmark or bookmark folder being renamed in the sidebar: (where,
    /// text, focus on the next frame).
    pub bm_renaming: Option<(crate::bookmarks::BmPath, String, bool)>,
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
    /// The letters typed to jump to a name, and when the last came: as in
    /// Explorer, letters typed within a second add up.
    jump: (String, Instant),
    /// Tabs closed, the last closed last (Ctrl+Shift+T opens it again).
    pub closed_tabs: Vec<ClosedTab>,
    /// The folder the GoTo palette lists (read again each time it opens).
    pub goto_list: Option<GoList>,
    /// The job whose items are listed above its bar in the status bar.
    pub job_list: Option<u64>,
    /// Where the main window is and how large, last seen not maximized or
    /// minimized (saved at exit).
    pub geometry: Option<crate::settings::WindowGeometry>,
    /// The window following a dragged tab is see-through (over another window).
    pub floating_hidden: bool,
    /// The window a popup, confirmation or toast belongs to.
    popup_vid: Option<egui::ViewportId>,
    confirm_vid: Option<egui::ViewportId>,
    /// The window asking about a name already in the target folder.
    pub clash_vid: Option<egui::ViewportId>,
    /// "The same for the rest" is ticked in that dialog.
    pub clash_all: bool,
    /// The button of a dialog with the keyboard focus: the dialog, the
    /// button, and the frame it was last drawn in.
    pub dialog_focus: Option<(egui::Id, usize, u64)>,
    toast_vid: Option<egui::ViewportId>,
    /// The update check or download running in the background.
    update_rx: Option<std::sync::mpsc::Receiver<crate::update::Msg>>,
    /// The running check was asked for (its outcome is always told).
    update_manual: bool,
    /// A newer release offered in a dialog.
    pub update_offer: Option<crate::update::Release>,
    /// The new executable is in place: FileR restarts once no job runs.
    update_restart: Option<PathBuf>,
    /// Google Drive for desktop: installed, running (looked at with the
    /// drives).
    pub gdrive_status: Arc<Mutex<crate::gdrive_desktop::Status>>,
    /// The dialog about Google Drive for desktop, in the window it opened in.
    pub gdrive_prompt: Option<(GdrivePrompt, egui::ViewportId)>,
    /// A window with locked tabs asked to close while other windows are
    /// open: asks whether to carry the tabs over.
    pub close_prompt: Option<egui::ViewportId>,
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
    /// The options as this FileR last read or wrote them: only the ones
    /// changed since go over the file (another FileR may have saved its
    /// own changes meanwhile).
    opts_base: Options,
    /// When the options were last saved (changes are saved as they are
    /// made, not more often than this allows).
    opts_saved_at: Instant,
    /// The state as this FileR last read or wrote it: only what changed
    /// since goes over the file (another FileR may have saved its own
    /// changes, a bookmark say, meanwhile).
    state_base: State,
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
    pub fn new(cc: &eframe::CreationContext<'_>, opts: Options, state: State, start: Option<PathBuf>, server: Option<crate::instance::Server>) -> Self {
        let mut app = Self::with_context(cc.egui_ctx.clone(), window_handle(cc), opts, state, start);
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
        // Images in Markdown previews (file:// URIs), decoded with `image`.
        egui_extras::install_image_loaders(&ctx);
        let (scheme, pal, dark) = resolve_scheme(&opts, &ctx);
        theme::apply_style(&ctx, &pal, dark, opts.font_size);

        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("C:\\"));
        let more_windows = if start.is_none() && opts.startup == Startup::LastSession { state.windows.clone() } else { Vec::new() };
        let saved_order = if more_windows.is_empty() { Vec::new() } else { state.window_order.clone() };
        let mut panels = Vec::new();
        let root = match (&start, opts.startup, state.session.clone()) {
            (None, Startup::LastSession, Some(saved)) => restore(&ctx, &saved, &mut panels),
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
            let root = restore(&app.ctx, &w.session, &mut panels);
            if panels.is_empty() {
                restored.push(None);
                continue;
            }
            restored.push(Some(app.wins.len()));
            let active = panels[0].id;
            app.panels.extend(panels);
            app.next_window += 1;
            let size = w.size.map_or(crate::wins::WINDOW_SIZE, |s| egui::Vec2::new(s[0], s[1]));
            app.wins.push(crate::wins::Win {
                vid: egui::ViewportId::from_hash_of(("filer-window", app.next_window)),
                st: crate::wins::WinState { root, active_panel: active, ..Default::default() },
                builder: crate::wins::window_builder(w.pos.map(|p| Pos2::new(p[0], p[1])), size),
                closing: false,
                hidden_frames: Some(0),
                focus_on_show: false,
            });
        }
        let order: Vec<usize> = saved_order.iter().filter_map(|k| restored.get(*k).copied().flatten()).collect();
        if order.len() > 1 {
            app.restack = Some(order);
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
            opts_base: opts.clone(),
            opts,
            state_base: state.clone(),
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
            popup: None,
            acts: Vec::new(),
            jobs: Vec::new(),
            clipboard: None,
            cut_set: HashSet::new(),
            toast: None,
            confirm: None,
            fullscreen: false,
            filter_focus: false,
            col_w,
            col_order,
            paste_key_down: false,
            insert_key_down: false,
            apps_key_down: false,
            popup_kind: None,
            strips: HashMap::new(),
            tab_scroll: HashMap::new(),
            popup_age: 0,
            last_paste: Instant::now(),
            applied: (lang, font, scheme),
            applied_misc: None,
            applied_corners: None,
            inject_release: false,
            instance_rx: None,
            last_focused: egui::ViewportId::ROOT,
            explorer_menu_applied: None,
            drawing: None,
            restack: None,
            handoff_pending: false,
            drag_returned: false,
            file_cross: None,
            last_paths: HashMap::new(),
            wins: vec![crate::wins::Win::main()],
            cur: 0,
            next_window: 0,
            tab_drag: None,
            tab_drop: None,
            tab_target: None,
            main_empty: false,
            bm_renaming: None,
            side_cursor: None,
            side_rows: Vec::new(),
            side_scroll: false,
            side_page: 10,
            side_origin: 0.0,
            side_focus: false,
            insp_focus: false,
            jump: (String::new(), Instant::now()),
            closed_tabs: Vec::new(),
            goto_list: None,
            job_list: None,
            geometry: None,
            floating_hidden: false,
            popup_vid: None,
            confirm_vid: None,
            clash_vid: None,
            clash_all: false,
            dialog_focus: None,
            toast_vid: None,
            update_rx: None,
            update_manual: false,
            update_offer: None,
            update_restart: None,
            gdrive_status,
            gdrive_prompt: None,
            close_prompt: None,
            close_request: None,
            pending_closes: Vec::new(),
            pending_since: None,
            quitting: false,
            tab_last_click: None,
            opts_saved_at: Instant::now(),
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
        self.toast = Some((msg, error, Instant::now()));
        self.toast_vid = Some(self.here());
    }

    /// The window a popup, a dialog or a message opened now belongs in: the
    /// one being drawn, or (for what comes from work done in the
    /// background) the one last in the foreground.
    pub fn here(&self) -> egui::ViewportId {
        self.drawing.unwrap_or(self.last_focused)
    }

    pub fn open_popup(&mut self, popup: Popup) {
        self.popup = Some(popup);
        self.popup_vid = Some(self.here());
    }

    fn open_confirm(&mut self, confirm: Confirm) {
        self.confirm = Some(confirm);
        self.confirm_vid = Some(self.here());
        self.ctx.request_repaint_of(self.here());
    }

    pub fn font_px(&self) -> f32 {
        self.opts.font_size * 96.0 / 72.0
    }

    pub fn row_h(&self, icon: f32) -> f32 {
        let text = self.font_px() + 9.0 + self.opts.spacing * 8.0;
        text.max(icon + 8.0).round()
    }

    pub fn is_bookmarked(&self, p: &Path) -> bool {
        crate::bookmarks::contains(self.bm_tree(), p)
    }

    /// The bookmarks with their folders.
    pub fn bm_tree(&self) -> &[crate::bookmarks::Bm] {
        self.state.bookmark_tree.as_deref().unwrap_or(&[])
    }

    pub fn bm_tree_mut(&mut self) -> &mut Vec<crate::bookmarks::Bm> {
        let flat = self.state.bookmarks.clone();
        self.state.bookmark_tree.get_or_insert_with(|| flat.into_iter().map(|p| crate::bookmarks::Bm::Path(crate::bookmarks::Link::new(p))).collect())
    }

    /// After the bookmarks changed: keeps the flat list in step and saves.
    pub fn bookmarks_changed(&mut self) {
        self.state.bookmarks = crate::bookmarks::flatten(self.bm_tree());
        self.save_state();
    }

    fn new_tab_path(&self) -> PathBuf {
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
        let active = self.active_panel;
        for p in &mut self.panels {
            let pid = p.id;
            let act = p.active;
            for (i, t) in p.tabs.iter_mut().enumerate() {
                t.poll(&lo, i == act);
            }
            let _ = (pid, active);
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
        self.stats.poll();
        self.poll_menus();
        self.poll_new_file();
        self.poll_jobs();
        self.poll_update();
        if self.toast.as_ref().is_some_and(|t| t.2.elapsed() > Duration::from_secs(6)) {
            self.toast = None;
        }
    }

    fn poll_jobs(&mut self) {
        if self.jobs.iter().any(|j| j.clash().is_some()) {
            if self.clash_vid.is_none() {
                self.clash_vid = Some(self.here());
                self.clash_all = false;
            }
        } else {
            self.clash_vid = None;
        }
        let mut finished = Vec::new();
        self.jobs.retain(|j| {
            let p = j.progress.lock().unwrap();
            if p.finished {
                let mut seen = std::collections::HashSet::new();
                let called_off = p.busy.iter().filter(|b| b.cancel && seen.insert(b.item)).count();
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
                if self.confirm.is_none() {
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
        self.stats.clear();
    }

    /// Looks for a newer release in the background. A check asked for tells
    /// its outcome; the one at startup speaks only of a newer release.
    pub fn check_for_update(&mut self, manual: bool) {
        if self.update_rx.is_some() || self.update_restart.is_some() {
            if manual {
                self.toast(tr("update.busy"), false);
            }
            return;
        }
        self.update_manual = manual;
        self.update_rx = Some(self.in_background(|| crate::update::Msg::Checked(crate::update::check())));
        if manual {
            self.toast(tr("update.checking"), false);
        }
    }

    /// Downloads the offered release and puts it in place.
    pub fn start_update(&mut self, rel: crate::update::Release) {
        if self.update_rx.is_some() {
            return;
        }
        self.toast(trf("update.downloading", &[("version", &rel.version)]), false);
        self.update_rx = Some(self.in_background(move || crate::update::Msg::Installed(crate::update::install(&rel))));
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
        self.gdrive_prompt = Some((prompt, self.ctx.viewport_id()));
    }

    /// The menu's Google Drive: opens Google Drive for desktop, or offers to
    /// install it.
    pub fn google_drive(&mut self) {
        match self.gdrive_status_now().exe {
            None => self.gdrive_prompt = Some((GdrivePrompt::NotInstalled, self.ctx.viewport_id())),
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
    fn gdrive_status_now(&mut self) -> crate::gdrive_desktop::Status {
        let drives = self.drives.lock().unwrap().clone();
        let status = crate::gdrive_desktop::status(&drives);
        *self.gdrive_status.lock().unwrap() = status.clone();
        status
    }

    fn in_background(&self, work: impl FnOnce() -> crate::update::Msg + Send + 'static) -> std::sync::mpsc::Receiver<crate::update::Msg> {
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(work());
            ctx.request_repaint();
        });
        rx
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
        use crate::update::{Checked, Error, Msg};
        if self.update_restart.is_some() && self.jobs.is_empty() {
            let exe = self.update_restart.take().unwrap();
            self.save_all();
            match std::process::Command::new(&exe).arg(crate::instance::WAIT_PID_ARG).arg(std::process::id().to_string()).spawn() {
                Ok(_) => std::process::exit(0),
                Err(e) => self.toast(trf("update.restart_failed", &[("error", &e)]), true),
            }
        }
        let Some(rx) = &self.update_rx else { return };
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Msg::Checked(Err(Error::Failed(String::new()))),
        };
        self.update_rx = None;
        let manual = self.update_manual;
        let error = |e: Error| match e {
            Error::NoAccess => tr("update.no_access"),
            Error::NoAsset => tr("update.no_asset"),
            Error::Mismatch => tr("update.mismatch"),
            Error::ReadOnly(_) => tr("update.read_only"),
            Error::Failed(s) => trf("update.failed", &[("error", &s)]),
        };
        match msg {
            Msg::Checked(Ok(Checked::Newer(rel))) => self.update_offer = Some(rel),
            Msg::Checked(Ok(Checked::Latest)) if manual => self.toast(trf("update.latest", &[("version", &crate::update::current())]), false),
            Msg::Checked(Ok(Checked::NoRelease)) if manual => self.toast(tr("update.no_release"), false),
            Msg::Checked(Err(e)) if manual => self.toast(error(e), true),
            Msg::Checked(_) => {}
            Msg::Installed(Ok(exe)) => {
                if !self.jobs.is_empty() {
                    self.toast(tr("update.after_jobs"), false);
                }
                self.update_restart = Some(exe);
            }
            Msg::Installed(Err(Error::ReadOnly(page))) => {
                crate::update::open_page(&page);
                self.toast(tr("update.read_only"), true);
            }
            Msg::Installed(Err(e)) => self.toast(error(e), true),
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

    /// While files are dragged: the dragged item under the pointer with what
    /// dropping would do ("+ Copy to Downloads"), as File Pilot shows it.
    /// Once the pointer leaves the window, Windows' own drag and drop takes
    /// over so other programs can take the files.
    fn draw_drag(&mut self, ctx: &Context) {
        let hint = crate::tab::take_drop_hint(ctx);
        let outside = std::mem::take(&mut self.handoff_pending);
        let Some(payload) = egui::DragAndDrop::payload::<crate::tab::DragPaths>(ctx) else { return };
        let Some(pointer) = ctx.input(|i| i.pointer.latest_pos()) else { return };
        if !ctx.input(|i| i.pointer.primary_down()) {
            return;
        }
        let paths = payload.0.clone();
        if self.hwnd != 0 && !platform::primary_button_down() {
            // The button is up although egui thinks it is held (its release
            // went elsewhere): end the drag instead of carrying it on.
            egui::DragAndDrop::clear_payload(ctx);
            ctx.stop_dragging();
            self.inject_release = true;
            ctx.request_repaint();
            return;
        }
        if ctx.screen_rect().contains(pointer) {
            self.drag_returned = false;
            self.file_cross = None;
        }
        if !ctx.screen_rect().contains(pointer) && self.hwnd != 0 && !paths.is_empty() {
            // Over another of our windows: FileR carries the drag on there.
            let over = self.window_under(ctx, None);
            if over.is_some_and(|w| w != self.cur) {
                let mods = ctx.input(|i| i.modifiers);
                self.file_cross = Some(crate::wins::FileCross { paths, mods });
                ctx.request_repaint();
                return;
            }
            self.file_cross = None;
            if self.drag_returned {
                ctx.request_repaint();
                return;
            }
            if !outside {
                self.handoff_pending = true;
                ctx.request_repaint();
                return;
            }
            let image = crate::shell::item_image(&paths[0].to_string_lossy(), 96, true, true);
            let texts = [tr("drag.copy"), tr("drag.move"), tr("drag.link")];
            let out = crate::shell::drag_out(self.hwnd, &paths, image.as_ref(), &texts);
            ctx.request_repaint();
            if out.as_ref().is_ok_and(|o| o.returned) {
                // Back over the window with the button held: the drag goes
                // on inside, and the mouse is ours again for leaving later.
                self.drag_returned = true;
                platform::capture_mouse(self.hwnd);
                return;
            }
            egui::DragAndDrop::clear_payload(ctx);
            ctx.stop_dragging();
            self.inject_release = true;
            if let Ok(o) = out {
                if o.effect != 0 {
                    for p in &mut self.panels {
                        p.tab_mut().reload();
                    }
                }
            }
            return;
        }
        let p = self.pal;
        let mods = ctx.input(|i| i.modifiers);
        let launch = hint.as_ref().is_some_and(|h| h.1);
        let label = match hint.and_then(|h| h.0) {
            Some(program) if launch => Some(trf("drag.open_with", &[("name", &fsutil::display_name(&program))])),
            Some(dest) => {
                let name = fsutil::display_name(&dest);
                match crate::tab::drop_op(&paths, &dest, mods) {
                    crate::tab::DropOp::Copy => Some(trf("drag.copy_to", &[("name", &name)])),
                    crate::tab::DropOp::Move => Some(trf("drag.move_to", &[("name", &name)])),
                    crate::tab::DropOp::Link => Some(trf("drag.link_to", &[("name", &name)])),
                    crate::tab::DropOp::Nothing => None,
                }
            }
            None => None,
        };
        let tex = self.icons.item_icon(&crate::ui_chrome::icon_source(&paths[0]), 96);
        // Painted on a layer of its own without widgets, so the rows and
        // tabs under the pointer keep seeing it (an Area here would take
        // the hit test and hide every drop target).
        {
            {
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag_overlay")));
                let card = egui::Rect::from_min_size(pointer + egui::vec2(-50.0, -50.0), egui::vec2(100.0, 100.0));
                painter.rect(card, widgets::rr(4), egui::Color32::from_rgba_unmultiplied(250, 250, 250, 235), egui::Stroke::new(1.0_f32, egui::Color32::from_gray(200)), egui::StrokeKind::Inside);
                if let Some(t) = tex {
                    painter.image(t, card.shrink(10.0), egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), egui::Color32::WHITE);
                }
                if paths.len() > 1 {
                    let c = card.right_top() + egui::vec2(-4.0, 4.0);
                    painter.circle_filled(c, 11.0, p.accent);
                    painter.text(c, egui::Align2::CENTER_CENTER, paths.len().to_string(), egui::FontId::proportional(11.0), egui::Color32::WHITE);
                }
                if let Some(text) = &label {
                    let font = egui::FontId::proportional(11.0);
                    let galley = painter.layout_no_wrap(text.clone(), font, egui::Color32::from_gray(20));
                    let at = card.center_bottom() + egui::vec2(-6.0, 6.0);
                    let r = egui::Rect::from_min_size(at, galley.size() + egui::vec2(10.0, 4.0));
                    painter.rect(r, widgets::rr(2), egui::Color32::WHITE, egui::Stroke::new(1.0_f32, egui::Color32::from_gray(160)), egui::StrokeKind::Inside);
                    painter.galley(r.min + egui::vec2(5.0, 2.0), galley, egui::Color32::from_gray(20));
                }
            }
        }
    }

    pub fn save_all(&mut self) {
        self.store_views();
        if self.geometry.is_some() {
            self.state.window = self.geometry;
        }
        {
            let prev = self.cur;
            self.activate(0);
            self.state.session = Some(save_node(&self.root, &self.panels));
            let handles: Vec<isize> = (0..self.wins.len()).map(|i| self.hwnd_of(i)).collect();
            self.state.window_order = platform::front_to_back(&handles);
            self.state.windows = (1..self.wins.len())
                .map(|i| {
                    let ppp = self.ctx.pixels_per_point();
                    let outer = platform::window_rect(self.wins[i].st.hwnd).map(|(l, t, r, b)| egui::Rect::from_min_max(Pos2::new(l as f32 / ppp, t as f32 / ppp), Pos2::new(r as f32 / ppp, b as f32 / ppp)));
                    let inner = outer;
                    crate::settings::SavedWindow {
                        session: save_node(&self.wins[i].st.root, &self.panels),
                        pos: outer.map(|r| [r.min.x, r.min.y]),
                        size: inner.map(|r| [r.width(), r.height()]),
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
        self.opts_saved_at = Instant::now();
        let Some(merged) = self.opts.save_changes(&self.opts_base) else { return };
        commands::set_user_keys(&merged.key_bindings);
        self.opts = merged.clone();
        self.opts_base = merged;
    }

    /// Saves what changed in this FileR's state (the folder views
    /// remembered so far too), keeping what another FileR saved meanwhile
    /// and taking that on.
    pub fn save_state(&mut self) {
        self.store_views();
        let mine = (self.state.saved_views.clone(), self.state.default_view.clone());
        // Not saved: kept as changed, for the next save.
        let Some(merged) = self.state.save_changes(&self.state_base) else { return };
        // Views another FileR saved: into the views in use, or the next
        // save would take them for removed here.
        let views_v = |s: &(std::collections::BTreeMap<String, (PathBuf, crate::views::Saved)>, Option<crate::views::View>)| serde_json::to_value(s).ok();
        let theirs = (merged.saved_views.clone(), merged.default_view.clone());
        if views_v(&theirs) != views_v(&mine) {
            crate::views::load(&merged.saved_views, merged.default_view.clone());
        }
        self.state = merged.clone();
        self.state_base = merged;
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

    fn button_dialog_open(&self) -> bool {
        self.confirm.is_some() || self.clash_vid.is_some() || self.update_offer.is_some() || self.gdrive_prompt.is_some() || self.close_prompt.is_some()
    }

    fn dialog_open(&self) -> bool {
        self.popup.is_some() || self.confirm.is_some() || self.clash_vid.is_some() || self.update_offer.is_some() || self.gdrive_prompt.is_some() || self.close_prompt.is_some()
    }

    fn handle_keys(&mut self, ctx: &Context) {
        let focused = ctx.input(|i| i.focused);
        let v = platform::key_down(VK_V);
        let ins = platform::key_down(VK_INSERT);
        let v_edge = v && !self.paste_key_down;
        let ins_edge = ins && !self.insert_key_down;
        self.paste_key_down = v;
        self.insert_key_down = ins;
        let apps = platform::key_down(VK_APPS);
        let apps_edge = apps && !self.apps_key_down;
        self.apps_key_down = apps;

        // Keys go to an open dialog (Enter, Escape), not to the listing.
        if self.dialog_open() {
            return;
        }

        // Escape while renaming drops the new name. egui takes the focus from
        // the field before it is drawn (the field would see no Escape, as
        // the listing below takes the key, and keep the name).
        let renaming = self.panels.iter().any(|p| p.tab().renaming.is_some()) || self.bm_renaming.is_some();
        if renaming && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            for p in &mut self.panels {
                p.tab_mut().renaming = None;
            }
            self.bm_renaming = None;
            return;
        }

        // Mouse side buttons: back / forward in the hovered panel.
        let (x1, x2, hover) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.pointer.button_pressed(egui::PointerButton::Extra2),
                i.pointer.hover_pos(),
            )
        });
        if x1 || x2 {
            if let Some(pos) = hover {
                if let Some((id, _)) = self.panel_rects.iter().find(|(_, r)| r.contains(pos)) {
                    self.active_panel = *id;
                }
            }
            self.exec(if x1 { Cmd::Back } else { Cmd::Forward });
        }

        if self.filter_focus {
            self.filter_keys(ctx);
            return;
        }
        let side = self.side_focus && self.sidebar_visible;
        self.insp_focus &= !side && self.active().inspector.is_some();
        let insp = self.insp_focus;
        if apps_edge && focused && !side && !ctx.wants_keyboard_input() {
            self.exec(Cmd::ContextMenu);
        }
        if ctx.wants_keyboard_input() {
            return;
        }
        if side {
            self.side_keys(ctx);
        }
        if insp {
            self.insp_keys(ctx);
        }

        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mut cmds = Vec::new();
        let mut typed = String::new();
        let mut skip_text = false;
        for ev in &events {
            match ev {
                Event::Key { key, physical_key, pressed: true, modifiers, .. } => {
                    skip_text = modifiers.ctrl || modifiers.alt || modifiers.command;
                    // The key is the character typed (Shift+1 is "!" on many
                    // keyboards): without a command for it, the key pressed.
                    let c = self.key_command(*key, *modifiers).or_else(|| physical_key.filter(|p| p != key).and_then(|p| commands::lookup(p, *modifiers)));
                    if let Some(c) = c {
                        cmds.push(c);
                        skip_text = true;
                    }
                }
                Event::Text(t) if !skip_text => typed.push_str(t),
                Event::Text(_) => skip_text = false,
                // egui turns these keys into clipboard events (with Shift
                // or Alt too): the command is the one bound to the key.
                Event::Copy => cmds.extend(commands::lookup(if ins { Key::Insert } else { Key::C }, mods)),
                Event::Cut => cmds.extend(commands::lookup(if platform::key_down(VK_DELETE) { Key::Delete } else { Key::X }, mods)),
                Event::Paste(_) => {
                    if self.last_paste.elapsed() > Duration::from_millis(200) {
                        self.last_paste = Instant::now();
                        cmds.extend(commands::lookup(if ins { Key::Insert } else { Key::V }, mods));
                    }
                }
                _ => {}
            }
        }
        // Without text on the clipboard egui sends no paste: the keys are
        // read here.
        let paste_key = if v_edge && (mods.ctrl || mods.command) {
            Some(Key::V)
        } else if ins_edge && mods.shift {
            Some(Key::Insert)
        } else {
            None
        };
        if let Some(k) = paste_key.filter(|_| focused && self.last_paste.elapsed() > Duration::from_millis(200)) {
            self.last_paste = Instant::now();
            cmds.extend(commands::lookup(k, mods));
        }
        // Consume handled keys so egui widgets do not react to them. The
        // copy goes on to the text chosen in a Markdown preview only while
        // the inspector has the keys.
        ctx.input_mut(|i| {
            i.events.retain(|e| !matches!(e, Event::Key { pressed: true, .. } | Event::Text(_)) && (insp || !matches!(e, Event::Copy | Event::Cut)));
        });
        // While the sidebar or the inspector has the keys, nothing acts on
        // the listing's items.
        if side || insp {
            cmds.retain(|c| !acts_on_items(*c));
        }
        for c in cmds {
            self.exec(c);
        }
        let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
        if !typed.is_empty() && !side && !insp {
            match self.opts.char_key_action {
                crate::settings::CharKeyAction::TypeInFilter => {
                    let t = self.tab_mut();
                    let f = format!("{}{}", t.filter, typed);
                    t.set_filter(f);
                    self.filter_focus = true;
                }
                crate::settings::CharKeyAction::JumpToName => {
                    if self.jump.1.elapsed() > Duration::from_secs(1) {
                        self.jump.0.clear();
                    }
                    self.jump.0.push_str(&typed.to_lowercase());
                    self.jump.1 = Instant::now();
                    let q = self.jump.0.clone();
                    let t = self.tab_mut();
                    let names: Vec<String> = t.rows.iter().map(|r| r.e.name.to_lowercase()).collect();
                    if let Some(i) = jump_target(&names, t.cursor, &q) {
                        t.move_cursor(i as isize, false);
                    }
                }
                crate::settings::CharKeyAction::Ignore => {}
            }
        }
    }

    /// Where Tab goes, in order: the sidebar (when shown), then each panel's
    /// listing and its inspector (when open).
    fn focus_stops(&self) -> Vec<FocusStop> {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let mut stops = Vec::new();
        if self.sidebar_visible {
            stops.push(FocusStop::Sidebar);
        }
        for id in ids {
            stops.push(FocusStop::Listing(id));
            if self.panel(id).is_some_and(|p| p.inspector.is_some()) {
                stops.push(FocusStop::Inspector(id));
            }
        }
        stops
    }

    /// The keys of the inspector: the arrows, the page keys, Home and End
    /// scroll it; Ctrl+A chooses all its text and Ctrl+C copies what is
    /// chosen; Esc lets go of what is chosen, then gives the keys back to
    /// the listing.
    fn insp_keys(&mut self, ctx: &Context) {
        use crate::inspector::Nav;
        let mut navs = Vec::new();
        let (all, esc, copy) = ctx.input_mut(|i| {
            // The moving keys with Shift and Ctrl, in order; not with Alt
            // (Alt+Left is Back), nor Ctrl+PageUp and Ctrl+PageDown (the tabs).
            i.events.retain(|e| {
                let Event::Key { key, pressed: true, modifiers: m, .. } = e else { return true };
                let ctrl = m.ctrl || m.command;
                let n = match key {
                    Key::ArrowUp => Nav::Up,
                    Key::ArrowDown => Nav::Down,
                    Key::ArrowLeft => Nav::Left,
                    Key::ArrowRight => Nav::Right,
                    Key::PageUp if !ctrl => Nav::PageUp,
                    Key::PageDown if !ctrl => Nav::PageDown,
                    Key::Home => Nav::Home,
                    Key::End => Nav::End,
                    _ => return true,
                };
                if m.alt {
                    return true;
                }
                navs.push((n, m.shift, ctrl));
                false
            });
            let all = crate::ui_chrome::take_key(i, true, Key::A);
            let esc = crate::ui_chrome::take_key(i, false, Key::Escape);
            (all, esc, i.events.iter().any(|e| matches!(e, Event::Copy)))
        });
        let Some(insp) = self.active_mut().inspector.as_mut() else { return };
        for (n, shift, ctrl) in navs {
            insp.nav(n, shift, ctrl);
        }
        if all {
            insp.select_all();
        }
        if copy {
            insp.copy(ctx);
        }
        if esc {
            if insp.has_selection() {
                insp.clear_selection();
            } else {
                self.insp_focus = false;
            }
        }
    }

    /// Plain navigation keys first, then the command table.
    fn key_command(&mut self, key: Key, m: Modifiers) -> Option<Cmd> {
        let view = self.tab().view;
        let plain = !m.ctrl && !m.alt && !m.command;
        let (rows_per_col, cols_per_row) = self.active().grid;
        let cur = self.tab().cursor.map(|c| c as isize).unwrap_or(-1);
        let step: Option<isize> = match (key, view) {
            (Key::ArrowDown, v) if v.is_icons() => Some(cols_per_row as isize),
            (Key::ArrowUp, v) if v.is_icons() => Some(-(cols_per_row as isize)),
            (Key::ArrowRight, v) if v.is_icons() => Some(1),
            (Key::ArrowLeft, v) if v.is_icons() => Some(-1),
            (Key::ArrowRight, ViewMode::List) => Some(rows_per_col as isize),
            (Key::ArrowLeft, ViewMode::List) => Some(-(rows_per_col as isize)),
            (Key::ArrowDown, _) => Some(1),
            (Key::ArrowUp, _) => Some(-1),
            _ => None,
        };
        if let Some(s) = step {
            if plain || m.ctrl || m.command {
                let target = if cur < 0 { 0 } else { (cur + s).max(0) };
                let t = self.tab_mut();
                if m.ctrl || m.command {
                    let n = t.rows.len() as isize;
                    if n > 0 {
                        t.cursor = Some(target.clamp(0, n - 1) as usize);
                        t.scroll_to_cursor = true;
                    }
                } else {
                    t.move_cursor(target, m.shift);
                }
                return None;
            }
        }
        // Home, End and the page keys as in Explorer: Shift chooses from the
        // anchor, Ctrl moves the cursor alone (with the page keys, Ctrl
        // switches and moves tabs).
        let page = self.active().page_rows.max(1) as isize;
        let n = self.tab().rows.len() as isize;
        let jump = match key {
            Key::Home => Some(0),
            Key::End => Some(n - 1),
            Key::PageUp => Some(cur.max(0) - page),
            Key::PageDown => Some(cur.max(0) + page),
            _ => None,
        };
        let ctrl = m.ctrl || m.command;
        let page_key = matches!(key, Key::PageUp | Key::PageDown);
        if let Some(target) = jump.filter(|_| n > 0 && !m.alt && !(page_key && ctrl)) {
            let t = self.tab_mut();
            if m.shift {
                t.move_cursor(target.max(0), true);
                return None;
            }
            if ctrl {
                t.cursor = Some(target.clamp(0, n - 1) as usize);
                t.scroll_to_cursor = true;
                return None;
            }
        }
        if key == Key::F10 && plain {
            let pos = Pos2::new(8.0, TITLE_H);
            self.open_popup(Popup::Hamburger { pos, sel: 0, sub: None });
            return None;
        }
        if key == Key::Escape && plain {
            let t = self.tab_mut();
            if !t.filter.is_empty() {
                t.set_filter(String::new());
            } else if t.subfolders {
                t.toggle_subfolders();
            } else {
                t.clear_selection();
            }
            return None;
        }
        if key == Key::Backspace && plain && !self.tab().filter.is_empty() {
            let t = self.tab_mut();
            let mut f = t.filter.clone();
            f.pop();
            t.set_filter(f);
            return None;
        }
        commands::lookup(key, m)
    }

    fn filter_keys(&mut self, ctx: &Context) {
        let take = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        // Esc leaves the filter with its text: Esc in the listing clears it.
        if take(Modifiers::NONE, Key::Escape) {
            self.filter_focus = false;
            return;
        }
        let mut moves: Vec<isize> = Vec::new();
        if take(Modifiers::NONE, Key::ArrowDown) {
            moves.push(1);
        }
        if take(Modifiers::NONE, Key::ArrowUp) {
            moves.push(-1);
        }
        let page = self.active().page_rows as isize;
        if take(Modifiers::NONE, Key::PageDown) {
            moves.push(page);
        }
        if take(Modifiers::NONE, Key::PageUp) {
            moves.push(-page);
        }
        let ctrl_enter = take(Modifiers::COMMAND, Key::Enter);
        let enter = take(Modifiers::NONE, Key::Enter);
        // The key for the subfolders (Ctrl+E) changes what is filtered: it
        // works while typing too.
        let subfolders = ctx.input_mut(|i| {
            let before = i.events.len();
            i.events.retain(|e| !matches!(e, Event::Key { key, pressed: true, modifiers, .. } if commands::lookup(*key, *modifiers) == Some(Cmd::ToggleSubfolders)));
            i.events.len() != before
        });
        if subfolders {
            self.exec(Cmd::ToggleSubfolders);
        }
        for m in moves {
            let t = self.tab_mut();
            let cur = t.cursor.map(|c| c as isize).unwrap_or(-1);
            t.move_cursor((cur + m).max(0), false);
        }
        if ctrl_enter {
            self.exec(Cmd::OpenInNewTab);
        } else if enter {
            self.exec(Cmd::Activate);
        }
    }

    // ------------------------------------------------------------ commands

    pub fn exec(&mut self, cmd: Cmd) {
        let ctx = self.ctx.clone();
        match cmd {
            Cmd::ToggleSubfolders => self.tab_mut().toggle_subfolders(),
            Cmd::ToggleInspector => self.active_mut().toggle_inspector(false),
            Cmd::ToggleInspectorLayout => self.active_mut().toggle_inspector(true),
            Cmd::SplitRight | Cmd::SplitBottom => {
                let path = self.tab().path.clone();
                self.split(path, cmd == Cmd::SplitBottom);
            }
            Cmd::NewTab => {
                let path = self.new_tab_path();
                let view = self.tab().view;
                let p = self.active_mut();
                let at = (p.active + 1).min(p.tabs.len());
                p.tabs.insert(at, Tab::new(&ctx, path, view));
                p.active = at;
            }
            Cmd::CloseTab => {
                let (id, i) = (self.active_panel, self.active().active);
                self.close_tab(id, i);
            }
            Cmd::Options => self.open_popup(Popup::Options { st: PaletteState::default(), choice: None }),
            Cmd::OpenFileExplorer => {
                let p = self.tab().path.clone();
                platform::open_in_explorer(&p);
            }
            Cmd::OpenConsole => {
                let p = self.tab().path.clone();
                if !fsutil::is_this_pc(&p) {
                    platform::open_terminal(&p);
                }
            }
            Cmd::ToggleExtensions => self.opts.show_extensions = !self.opts.show_extensions,
            Cmd::ToggleHidden => self.opts.show_hidden = !self.opts.show_hidden,
            Cmd::ToggleSystem => self.opts.show_system = !self.opts.show_system,
            Cmd::Activate => self.activate_targets(),
            Cmd::ToggleCursorSelection => self.tab_mut().toggle_cursor_selection(),
            Cmd::OpenInNewTab => {
                for e in self.tab().target_entries() {
                    let dir = if e.is_dir { e.path.clone() } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() };
                    self.open_tab_in(self.active_panel, dir);
                }
            }
            Cmd::OpenInRightSplit | Cmd::OpenInBottomSplit => {
                let dirs: Vec<PathBuf> = self
                    .tab()
                    .target_entries()
                    .into_iter()
                    .map(|e| if e.is_dir { e.path } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() })
                    .collect();
                for d in dirs {
                    self.split(d, cmd == Cmd::OpenInBottomSplit);
                }
            }
            Cmd::OpenInNewWindow => {
                for e in self.tab().target_entries() {
                    let dir = if e.is_dir { e.path } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() };
                    self.open_window(dir);
                }
            }
            // Folders open and close in the tree view only (no other view
            // turns into it).
            Cmd::TreeOpen | Cmd::TreeOpenAll | Cmd::TreeClose if self.tab().view != ViewMode::Tree => {}
            Cmd::TreeOpen | Cmd::TreeOpenAll => {
                if let Some(e) = self.tab().cursor_entry().cloned() {
                    if e.is_dir {
                        self.tab_mut().expand(&e.path, cmd == Cmd::TreeOpenAll);
                    }
                }
            }
            Cmd::TreeClose => {
                if let Some(e) = self.tab().cursor_entry().cloned() {
                    let t = self.tab_mut();
                    if e.is_dir && t.is_expanded(&e.path) {
                        t.collapse(&e.path);
                    } else if let Some(parent) = e.path.parent() {
                        if t.is_expanded(parent) {
                            let parent = parent.to_path_buf();
                            t.collapse(&parent);
                            if let Some(i) = t.index_of(&parent) {
                                t.move_cursor(i as isize, false);
                            }
                        }
                    }
                }
            }
            Cmd::FolderDropdown => {
                let dir = self.tab().path.clone();
                let rect = self.panel_rect(self.active_panel);
                let pos = rect.left_top() + egui::vec2(160.0, TITLE_H + TOOLBAR_H);
                self.open_folder_dropdown(self.active_panel, dir, pos);
            }
            Cmd::TypesDropdown => {
                let rect = self.panel_rect(self.active_panel);
                let pos = Pos2::new(rect.center().x, rect.top() + TITLE_H + TOOLBAR_H + HEADER_H);
                self.open_popup(Popup::Types { panel: self.active_panel, pos, sel: 0 });
            }
            Cmd::Back => self.tab_mut().go_back(),
            Cmd::Forward => self.tab_mut().go_forward(),
            Cmd::Up => self.tab_mut().go_up(),
            Cmd::AddressBar => self.open_address(self.active_panel),
            Cmd::FocusFilter => {
                self.side_focus = false;
                self.insp_focus = false;
                self.filter_focus = true;
            }
            Cmd::Properties => {
                let target = self.tab().targets().first().cloned().unwrap_or_else(|| self.tab().path.clone());
                self.menus.properties(target);
            }
            Cmd::ContextMenu => {
                let bg = self.tab().targets().is_empty();
                self.open_context_menu(self.active_panel, bg);
            }
            Cmd::Copy | Cmd::Cut => {
                let paths = self.tab().targets();
                self.set_clipboard(paths, cmd == Cmd::Cut);
            }
            Cmd::Paste => {
                let dir = self.tab().path.clone();
                if !fsutil::is_this_pc(&dir) && !self.tab().subfolders {
                    self.paste(dir);
                }
            }
            // Delete in the sidebar removes the chosen bookmark or folder
            // (with what it holds, as "Delete Folder" in its menu).
            Cmd::Delete | Cmd::DeletePermanently if self.side_focus => {
                if let Some(at) = self.bm_selected() {
                    self.ask_remove_bookmark(at);
                }
            }
            Cmd::Delete | Cmd::DeletePermanently => {
                let paths = self.tab().targets();
                let permanent = cmd == Cmd::DeletePermanently;
                if paths.is_empty() || fsutil::is_this_pc(&self.tab().path) {
                    return;
                }
                if permanent || self.opts.confirm_delete {
                    self.open_confirm(Confirm { paths, permanent, bookmark: None, not_trashed: None });
                } else {
                    self.start_job(OpKind::Trash, paths, None);
                }
            }
            Cmd::Rename if self.side_focus => {
                if let Some(at) = self.bm_selected() {
                    self.bookmark_op(BmOp::StartRename(at));
                }
            }
            Cmd::Rename => self.tab_mut().start_rename(),
            Cmd::NewFolder => {
                let dir = self.tab().path.clone();
                if fsutil::is_this_pc(&dir) {
                    return;
                }
                let target = fsutil::unique_target(&dir, &tr("newfolder.name"), true);
                match std::fs::create_dir(&target) {
                    Ok(()) => self.tab_mut().reload_and_select(target, true),
                    Err(e) => self.toast(trf("error.create_folder", &[("error", &e)]), true),
                }
            }
            Cmd::SelectAll => self.tab_mut().select_all(),
            Cmd::CopyPath => {
                let mut paths = self.tab().targets();
                if paths.is_empty() {
                    paths.push(self.tab().path.clone());
                }
                let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n");
                self.ctx.copy_text(text);
                self.toast(trf("status.path_copied", &[("count", &paths.len())]), false);
            }
            Cmd::ToggleBookmark => {
                let p = self.tab().path.clone();
                self.toggle_bookmark(p);
            }
            // The chosen folders and files (those already there stay where
            // they are).
            Cmd::BookmarkSelection => {
                let paths = self.tab().targets();
                if !paths.is_empty() {
                    self.bookmark_op(BmOp::AddPaths(paths, None, crate::bookmarks::Place::After));
                }
            }
            Cmd::Refresh => {
                self.stats.clear();
                self.icons.clear();
                for p in &mut self.panels {
                    for t in &mut p.tabs {
                        t.refresh();
                    }
                }
            }
            Cmd::ViewDetails => self.tab_mut().set_view(ViewMode::Details),
            Cmd::ViewTree => self.tab_mut().set_view(ViewMode::Tree),
            Cmd::ViewList => self.tab_mut().set_view(ViewMode::List),
            Cmd::ViewMediumIcons => self.tab_mut().set_view(ViewMode::MediumIcons),
            Cmd::ViewLargeIcons => self.tab_mut().set_view(ViewMode::LargeIcons),
            Cmd::ViewXlIcons => self.tab_mut().set_view(ViewMode::XlIcons),
            Cmd::ZoomIn | Cmd::ZoomOut => self.tab_mut().zoom_step(cmd == Cmd::ZoomIn),
            Cmd::CycleFoldersOrder => {
                let t = self.tab_mut();
                let next = t.folder_order.next();
                t.set_folder_order(next);
            }
            Cmd::ToggleFolders => self.tab_mut().toggle_hide_dirs(),
            Cmd::ToggleFiles => self.tab_mut().toggle_hide_files(),
            Cmd::SizeAllColumnsToFit => {
                let panel = self.active_panel;
                self.swap_columns(panel);
                self.fit_columns(panel, None);
                self.swap_columns(panel);
            }
            Cmd::ResetView => {
                let v = crate::views::default_view();
                self.tab_mut().apply_view(&v);
                self.tab_mut().remember_view();
            }
            Cmd::SetDefaultView => {
                let v = self.tab().current_view();
                crate::views::set_default(v);
                self.store_views();
                self.save_state();
                self.toast(tr("view.default_set"), false);
            }
            Cmd::ResetDefaultView => {
                let before = crate::views::default_view();
                crate::views::reset_default();
                let after = crate::views::default_view();
                // Tabs shown as the default view go on with the new one.
                for p in &mut self.panels {
                    for t in &mut p.tabs {
                        if crate::views::resolve(&t.path).1 == crate::views::Source::Default && t.current_view().same(&before) {
                            t.apply_view(&after);
                        }
                    }
                }
                self.store_views();
                self.save_state();
                self.toast(tr("view.default_reset"), false);
            }
            Cmd::ClearFolderViews => {
                crate::views::clear();
                self.store_views();
                self.save_state();
                self.toast(tr("fv.cleared"), false);
            }
            Cmd::SortName => self.sort_by(SortKey::Name),
            Cmd::SortType => self.sort_by(SortKey::Type),
            Cmd::SortModified => self.sort_by(SortKey::Modified),
            Cmd::SortSize => self.sort_by(SortKey::Size),
            Cmd::SortReverse => {
                let t = self.tab_mut();
                let (k, a) = (t.sort, t.ascending);
                t.set_sort(k, !a);
            }
            // The sidebar takes its turn before the first panel.
            Cmd::NextPanel | Cmd::PrevPanel => {
                let stops = self.focus_stops();
                let here = if self.side_focus {
                    FocusStop::Sidebar
                } else if self.insp_focus {
                    FocusStop::Inspector(self.active_panel)
                } else {
                    FocusStop::Listing(self.active_panel)
                };
                let n = stops.len();
                let i = stops.iter().position(|s| *s == here).unwrap_or(0);
                let to = if cmd == Cmd::NextPanel { (i + 1) % n } else { (i + n - 1) % n };
                match stops[to] {
                    FocusStop::Sidebar => {
                        self.insp_focus = false;
                        self.focus_sidebar();
                    }
                    FocusStop::Listing(id) | FocusStop::Inspector(id) => {
                        self.side_focus = false;
                        self.insp_focus = matches!(stops[to], FocusStop::Inspector(_));
                        self.active_panel = id;
                    }
                }
            }
            Cmd::PanelLeft | Cmd::PanelRight | Cmd::PanelAbove | Cmd::PanelBelow => {
                self.insp_focus = false;
                let (dx, dy) = match cmd {
                    Cmd::PanelLeft => (-1, 0),
                    Cmd::PanelRight => (1, 0),
                    Cmd::PanelAbove => (0, -1),
                    _ => (0, 1),
                };
                if let Some(id) = crate::layout::neighbor(&self.panel_rects, self.active_panel, dx, dy) {
                    self.active_panel = id;
                }
            }
            Cmd::ClosePanel => {
                let id = self.active_panel;
                if self.panel_locked(id) {
                    self.close_tabs(id, |_| true);
                    self.toast(tr("tab.locked"), false);
                } else {
                    self.close_panel(id);
                }
            }
            Cmd::NextTab | Cmd::PrevTab => {
                let p = self.active_mut();
                let n = p.tabs.len() as isize;
                let d = if cmd == Cmd::NextTab { 1 } else { -1 };
                p.active = ((p.active as isize + d).rem_euclid(n)) as usize;
            }
            Cmd::ShiftTabLeft | Cmd::ShiftTabRight => {
                let p = self.active_mut();
                let i = p.active;
                let j = if cmd == Cmd::ShiftTabLeft { i.checked_sub(1) } else { (i + 1 < p.tabs.len()).then_some(i + 1) };
                if let Some(j) = j {
                    p.tabs.swap(i, j);
                    p.active = j;
                }
            }
            Cmd::TabMenu => {
                let rect = self.panel_rect(self.active_panel);
                let pos = rect.left_top() + egui::vec2(20.0 + 180.0 * self.active().active as f32, TITLE_H);
                self.open_popup(Popup::TabMenu { panel: self.active_panel, tab: self.active().active, pos, sel: 0 });
            }
            Cmd::DuplicateTab => {
                let p = self.active_mut();
                let dup = p.tab().duplicate();
                p.tabs.insert(p.active + 1, dup);
                p.active += 1;
            }
            Cmd::NewWindow => {
                let path = self.new_window_path();
                self.open_window(path);
            }
            Cmd::DuplicateTabNewWindow => {
                let path = self.tab().path.clone();
                self.open_window(path);
            }
            Cmd::CloseOtherTabs | Cmd::CloseLeftTabs | Cmd::CloseRightTabs | Cmd::CloseAllTabs => {
                let (id, i) = (self.active_panel, self.active().active);
                match cmd {
                    Cmd::CloseOtherTabs => self.close_tabs(id, |k| k != i),
                    Cmd::CloseLeftTabs => self.close_tabs(id, |k| k < i),
                    Cmd::CloseRightTabs => self.close_tabs(id, |k| k > i),
                    _ => self.close_tabs(id, |_| true),
                }
            }
            Cmd::ReopenClosedTab => self.reopen_closed_tab(),
            Cmd::ToggleTabLock => {
                let t = self.tab_mut();
                t.locked = !t.locked;
            }
            Cmd::SelectTab(n) => {
                let p = self.active_mut();
                let i = (n as usize).saturating_sub(1);
                if i < p.tabs.len() {
                    p.active = i;
                }
            }
            Cmd::GoTo => {
                self.goto_list = None;
                self.open_popup(Popup::GoTo { st: PaletteState::default(), collapsed: HashSet::new(), nav: GoNav::default() })
            }
            Cmd::Commands => {
                self.open_popup(Popup::Commands { st: PaletteState::default(), open_cat: Some(commands::Cat::Quick) })
            }
            Cmd::CloseWindow => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            // As "Close all windows" on the taskbar: every window is saved.
            Cmd::Quit => {
                let ctx = self.ctx.clone();
                self.quit(&ctx);
            }
            Cmd::MinimizeWindow => self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
            Cmd::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            Cmd::ToggleQuickAccess => {
                self.sidebar_visible = !self.sidebar_visible;
                self.side_focus &= self.sidebar_visible;
            }
            Cmd::OpenConfigFolder => {
                if let Some(d) = crate::settings::config_dir() {
                    let _ = std::fs::create_dir_all(d.join("locales"));
                    crate::scheme::prepare_folder(&d.join("themes"));
                    platform::open_in_explorer(&d);
                }
            }
            Cmd::CheckUpdates => self.check_for_update(true),
            Cmd::GoogleDrive => self.google_drive(),
            Cmd::QuitGoogleDrive => self.quit_google_drive(),
            Cmd::UninstallGoogleDrive => {
                if self.gdrive_status_now().exe.is_some() {
                    self.gdrive_prompt = Some((GdrivePrompt::Uninstall, self.ctx.viewport_id()));
                } else {
                    self.toast(tr("gdrive.not_installed_short"), false);
                }
            }
            Cmd::ResetFontSize => self.opts.font_size = Options::default().font_size,
            Cmd::FontSizeUp => self.opts.font_size = (self.opts.font_size + 1.0).min(20.0),
            Cmd::FontSizeDown => self.opts.font_size = (self.opts.font_size - 1.0).max(7.0),
            Cmd::ScrollSelectUp | Cmd::ScrollSelectDown => {
                let page = self.active().page_rows.max(1) as isize;
                let t = self.tab_mut();
                let cur = t.cursor.map(|c| c as isize).unwrap_or(0);
                let d = if cmd == Cmd::ScrollSelectDown { page } else { -page };
                t.move_cursor((cur + d).max(0), false);
            }
            Cmd::SelectFirst => self.tab_mut().move_cursor(0, false),
            Cmd::SelectLast => {
                let n = self.tab().rows.len() as isize;
                self.tab_mut().move_cursor(n - 1, false);
            }
        }
    }

    fn sort_by(&mut self, key: SortKey) {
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

    fn activate_targets(&mut self) {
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

    /// Opens a file with its associated application, from a thread of its
    /// own: ShellExecute can wait for a long time (or for good) and would
    /// freeze the window.
    /// A shortcut to a folder goes to the folder in the active tab instead
    /// (Google Drive's shortcuts would open in the browser).
    pub fn open_file(&mut self, path: &Path) {
        if let Some(dir) = fsutil::folder_shortcut(path) {
            self.tab_mut().navigate(dir);
            return;
        }
        self.open_file_with(path, "");
    }

    /// Opens a file as `open_file` does, with command-line arguments.
    pub fn open_file_with(&mut self, path: &Path, args: &str) {
        let tx = self.opened.0.clone();
        let ctx = self.ctx.clone();
        let path = path.to_path_buf();
        let args = args.to_string();
        let _ = std::thread::Builder::new().name("shell-open".into()).spawn(move || {
            crate::shell::com_init();
            let r = platform::shell_open(&path, &args);
            let _ = tx.send((path, r));
            ctx.request_repaint();
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < until {
                crate::shell::pump_messages();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }

    pub fn open_tab_in(&mut self, panel: u64, path: PathBuf) {
        let ctx = self.ctx.clone();
        let view = self.tab().view;
        if let Some(p) = self.panel_mut(panel) {
            let at = (p.active + 1).min(p.tabs.len());
            p.tabs.insert(at, Tab::new(&ctx, path, view));
            p.active = at;
        }
    }

    pub fn split(&mut self, path: PathBuf, below: bool) {
        let view = self.tab().view;
        let panel = Panel::new(Tab::new(&self.ctx, path, view));
        let new_id = panel.id;
        self.panels.push(panel);
        self.root.split(self.active_panel, new_id, below);
        self.active_panel = new_id;
    }

    pub fn close_panel(&mut self, id: u64) {
        let closed: Vec<ClosedTab> = self.panel(id).map(|p| p.tabs.iter().enumerate().map(|(i, t)| ClosedTab::of(id, i, t)).collect()).unwrap_or_default();
        if self.root.remove(id) {
            self.remember_closed(closed);
            self.panels.retain(|p| p.id != id);
            if self.active_panel == id {
                let mut ids = Vec::new();
                self.root.leaves(&mut ids);
                self.active_panel = ids[0];
            }
        }
    }

    pub fn close_tab(&mut self, panel: u64, i: usize) {
        let ctx = self.ctx.clone();
        let only_panel = self.panels.len() == 1;
        let Some(p) = self.panel_mut(panel) else { return };
        if i >= p.tabs.len() {
            return;
        }
        if p.tabs[i].locked {
            self.toast(tr("tab.locked"), false);
            return;
        }
        if p.tabs.len() == 1 {
            if only_panel {
                let closed = ClosedTab::of(panel, 0, &p.tabs[0]);
                let home = dirs::home_dir().unwrap_or_default();
                let view = p.tabs[0].view;
                p.tabs[0] = Tab::new(&ctx, home, view);
                self.remember_closed(vec![closed]);
            } else {
                self.close_panel(panel);
            }
            return;
        }
        let closed = ClosedTab::of(panel, i, &p.tabs.remove(i));
        if p.active >= p.tabs.len() || p.active > i {
            p.active = p.active.saturating_sub(1).min(p.tabs.len() - 1);
        }
        self.remember_closed(vec![closed]);
    }

    /// Keeps `closed` (in the order closed) to open again, the oldest
    /// going past `CLOSED_TABS`.
    fn remember_closed(&mut self, closed: Vec<ClosedTab>) {
        self.closed_tabs.extend(closed);
        let over = self.closed_tabs.len().saturating_sub(CLOSED_TABS);
        self.closed_tabs.drain(..over);
    }

    /// Opens again the tab closed last whose folder is still there: at its
    /// place in its panel, or else after the active tab of the active
    /// panel.
    pub fn reopen_closed_tab(&mut self) {
        let ctx = self.ctx.clone();
        while let Some(c) = self.closed_tabs.pop() {
            if !(fsutil::is_this_pc(&c.path) || c.path.is_dir()) {
                continue;
            }
            let tab = c.open(&ctx);
            let panel = if self.panel(c.panel).is_some() { c.panel } else { self.active_panel };
            let Some(p) = self.panel_mut(panel) else { return };
            let at = if panel == c.panel { c.index.min(p.tabs.len()) } else { (p.active + 1).min(p.tabs.len()) };
            p.tabs.insert(at, tab);
            p.active = at;
            self.active_panel = panel;
            self.side_focus = false;
            return;
        }
    }

    /// Closes the tabs of a panel that `pick` chooses (by place), leaving the
    /// locked ones. The active tab stays active while it is left.
    pub fn close_tabs(&mut self, panel: u64, pick: impl Fn(usize) -> bool) {
        let Some(p) = self.panel_mut(panel) else { return };
        let keep: Vec<bool> = p.tabs.iter().enumerate().map(|(i, t)| t.locked || !pick(i)).collect();
        if !keep.contains(&true) {
            // Every tab goes: as closing them one by one (the panel closes,
            // or the last one shows the home folder).
            for _ in 0..keep.len() {
                self.close_tab(panel, 0);
            }
            return;
        }
        let before = keep[..p.active.min(keep.len())].iter().filter(|k| **k).count();
        let closed: Vec<ClosedTab> = p.tabs.iter().enumerate().filter(|(i, _)| !keep[*i]).map(|(i, t)| ClosedTab::of(panel, i, t)).collect();
        let mut it = keep.iter();
        p.tabs.retain(|_| *it.next().unwrap());
        p.active = before.min(p.tabs.len() - 1);
        self.remember_closed(closed);
    }

    /// Locked tabs a panel holds.
    pub fn panel_locked(&self, panel: u64) -> bool {
        self.panel(panel).is_some_and(|p| p.tabs.iter().any(|t| t.locked))
    }

    /// Opens, next to each locked tab, a new tab making the moves asked of
    /// it.
    pub fn open_redirects(&mut self) {
        for p in &mut self.panels {
            let mut i = 0;
            while i < p.tabs.len() {
                if p.tabs[i].redirect.is_empty() {
                    i += 1;
                    continue;
                }
                let navs = std::mem::take(&mut p.tabs[i].redirect);
                let mut t = p.tabs[i].duplicate();
                for n in navs {
                    t.apply_nav(n);
                }
                p.tabs.insert(i + 1, t);
                p.active = i + 1;
                i += 2;
            }
        }
    }

    /// A tab dropped away from the guides: it opens in a window of its own
    /// at the pointer, and leaves this one unless copied. The last tab of
    /// the window stays.
    pub fn tear_off_tab(&mut self, from: u64, index: usize, copy: bool) {
        let Some(w) = self.window_of(from) else { return };
        let last = matches!(self.in_window(w, |s| s.root.clone()), Node::Leaf(_)) && self.panel(from).is_some_and(|p| p.tabs.len() == 1);
        if last && !copy {
            return;
        }
        let Some(tab) = self.take_tab(from, index, copy) else { return };
        let at = self.ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
        let (x, y) = platform::cursor_pos();
        let ppp = self.ctx.pixels_per_point();
        let screen = if cfg!(test) { at } else { Pos2::new(x as f32 / ppp, y as f32 / ppp) };
        // The new window's tab under the pointer.
        self.new_window(tab, screen - self.first_tab_offset() - egui::Vec2::new(40.0, 14.0));
        if !copy {
            self.remove_if_empty(from);
        }
    }

    /// Moves (or copies) a dragged tab into a strip, a panel, or a new split.
    pub fn drop_tab(&mut self, from: u64, index: usize, to: u64, zone: crate::tab::TabZone, copy: bool) {
        use crate::tab::TabZone;
        let Some(src) = self.panel(from) else { return };
        if index >= src.tabs.len() || self.panel(to).is_none() {
            return;
        }
        let Some(tw) = self.window_of(to) else { return };
        let splitting = !matches!(zone, TabZone::Strip(_));
        let only_tab = src.tabs.len() == 1;
        let window_side = matches!(zone, TabZone::WindowLeft | TabZone::WindowRight | TabZone::WindowTop | TabZone::WindowBottom);
        let panels_there = {
            let mut ids = Vec::new();
            self.in_window(tw, |s| s.root.leaves(&mut ids));
            ids.len()
        };
        if from == to && only_tab && !copy && !(window_side && panels_there > 1) {
            return; // nothing would change (or the panel would split with itself)
        }
        let Some(tab) = self.take_tab(from, index, copy) else { return };
        self.in_window(tw, |s| {
            if splitting {
                let (vertical, new_first) = match zone {
                    TabZone::Left | TabZone::WindowLeft => (false, true),
                    TabZone::Right | TabZone::WindowRight => (false, false),
                    TabZone::Top | TabZone::WindowTop => (true, true),
                    _ => (true, false),
                };
                let panel = Panel::new(tab);
                let new_id = panel.id;
                s.panels.push(panel);
                if window_side {
                    s.root.wrap(new_id, vertical, new_first);
                } else {
                    s.root.split_side(to, new_id, vertical, new_first);
                }
                s.active_panel = new_id;
            } else if let Some(p) = s.panel_mut(to) {
                let at = match zone {
                    TabZone::Strip(i) => {
                        let i = if from == to && !copy && i > index { i - 1 } else { i };
                        i.min(p.tabs.len())
                    }
                    _ => p.tabs.len(),
                };
                p.tabs.insert(at, tab);
                p.active = at;
                s.active_panel = to;
            }
        });
        if !copy {
            self.remove_if_empty(from);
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

    /// Asks before removing a bookmark or a bookmark folder.
    pub fn ask_remove_bookmark(&mut self, at: crate::bookmarks::BmPath) {
        if crate::bookmarks::get(self.bm_tree(), &at).is_some() {
            self.open_confirm(Confirm { paths: Vec::new(), permanent: false, bookmark: Some(at), not_trashed: None });
        }
    }

    pub fn bookmark_op(&mut self, op: BmOp) {
        use crate::bookmarks::{self, Bm};
        match op {
            BmOp::NewFolder(parent) => {
                let name = tr("bookmarks.new_folder");
                let node = Bm::Folder { name, items: Vec::new(), open: true };
                let tree = self.bm_tree_mut();
                let at = match parent.as_deref().and_then(|p| bookmarks::get_mut(tree, p)) {
                    Some(Bm::Folder { items, open, .. }) => {
                        *open = true;
                        items.push(node);
                        let mut at = parent.clone().unwrap_or_default();
                        at.push(items.len() - 1);
                        at
                    }
                    _ => {
                        tree.push(node);
                        vec![tree.len() - 1]
                    }
                };
                self.bm_renaming = Some((at, tr("bookmarks.new_folder"), true));
            }
            BmOp::Rename(at, name) => match bookmarks::get_mut(self.bm_tree_mut(), &at) {
                Some(Bm::Folder { name: n, .. }) => {
                    let name = name.trim();
                    if !name.is_empty() {
                        *n = name.to_string();
                    }
                }
                // Only the name shown: the folder or file keeps its own. An
                // empty name (or the item's own) shows its own again.
                Some(Bm::Path(l)) => l.set_name(&name),
                None => {}
            },
            BmOp::StartRename(at) => {
                let text = match bookmarks::get(self.bm_tree(), &at) {
                    Some(Bm::Folder { name, .. }) => Some(name.clone()),
                    Some(Bm::Path(l)) => Some(l.label()),
                    None => None,
                };
                if let Some(text) = text {
                    self.bm_renaming = Some((at, text, true));
                }
            }
            BmOp::Edit(at) => {
                if let Some(Bm::Path(l)) = bookmarks::get(self.bm_tree(), &at) {
                    let edit = BmEdit { name: l.name.clone(), path: l.path.display().to_string(), args: l.args.clone(), focus: true };
                    self.open_popup(Popup::BookmarkEdit { at, edit });
                }
                return;
            }
            BmOp::SetLink(at, link) => {
                if let Some(Bm::Path(l)) = bookmarks::get_mut(self.bm_tree_mut(), &at) {
                    *l = link;
                }
            }
            BmOp::Open(link, new_tab) => {
                // Asked only now (a share that is gone would stall the
                // window): a folder is shown, anything else opened.
                if fsutil::is_this_pc(&link.path) || link.path.is_dir() {
                    if new_tab {
                        self.open_tab_in(self.active_panel, link.path);
                    } else {
                        self.tab_mut().navigate(link.path);
                    }
                } else {
                    self.open_file_with(&link.path, &link.args);
                }
                return;
            }
            BmOp::Toggle(at) => {
                if let Some(Bm::Folder { open, .. }) = bookmarks::get_mut(self.bm_tree_mut(), &at) {
                    *open = !*open;
                }
            }
            BmOp::Remove(at) => {
                bookmarks::take(self.bm_tree_mut(), &at);
                self.side_cursor = None;
            }
            BmOp::Unwrap(at) => {
                bookmarks::unwrap_folder(self.bm_tree_mut(), &at);
                self.side_cursor = None;
            }
            BmOp::Move(from, to, place) => {
                bookmarks::move_node(self.bm_tree_mut(), &from, &to, place);
                self.side_cursor = None;
            }
            BmOp::AddPaths(paths, to, place) => {
                for p in paths.into_iter().rev() {
                    if p.exists() && !bookmarks::contains(self.bm_tree(), &p) {
                        let tree = self.bm_tree_mut();
                        tree.push(Bm::Path(bookmarks::Link::new(p)));
                        let from = vec![tree.len() - 1];
                        if let Some(to) = &to {
                            bookmarks::move_node(tree, &from, to, place);
                        }
                    }
                }
            }
        }
        self.bookmarks_changed();
    }

    pub fn toggle_bookmark(&mut self, p: PathBuf) {
        if p.as_os_str().is_empty() {
            return;
        }
        if self.is_bookmarked(&p) {
            crate::bookmarks::remove_path(self.bm_tree_mut(), &p);
        } else {
            self.bm_tree_mut().push(crate::bookmarks::Bm::Path(crate::bookmarks::Link::new(p)));
        }
        self.bookmarks_changed();
    }

    pub fn open_folder_dropdown(&mut self, panel: u64, dir: PathBuf, pos: Pos2) {
        let items = if fsutil::is_this_pc(&dir) {
            platform::drive_roots()
        } else {
            fsutil::list_subdirs(&dir, self.opts.show_hidden)
        };
        self.open_popup(Popup::Folder { panel, dir, pos, sel: 0, items });
    }

    // ------------------------------------------------------------ file ops

    pub fn start_job(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        if !sources.is_empty() {
            self.jobs.push(ops::start(kind, sources, dest, self.ctx.clone()));
        }
    }

    fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() || fsutil::is_this_pc(&self.tab().path) {
            return;
        }
        if !platform::clipboard_set_files(&paths, cut) {
            self.toast(tr("status.clipboard_failed"), true);
            return;
        }
        let n = paths.len();
        self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        self.clipboard = Some((paths, cut));
        self.toast(trf(if cut { "status.cut" } else { "status.copied" }, &[("count", &n)]), false);
    }

    fn paste(&mut self, dest: PathBuf) {
        let (paths, cut) = match platform::clipboard_get_files() {
            Some((paths, sys_cut)) if !paths.is_empty() => {
                let internal = matches!(&self.clipboard, Some((p, true)) if *p == paths);
                (paths, sys_cut || internal)
            }
            _ => match &self.clipboard {
                Some((p, c)) => (p.clone(), *c),
                None => {
                    self.toast(tr("status.clipboard_empty"), true);
                    return;
                }
            },
        };
        if cut {
            self.start_job(OpKind::Move, paths, Some(dest));
            self.clipboard = None;
            self.cut_set.clear();
        } else {
            self.start_job(OpKind::Copy, paths, Some(dest));
        }
    }

    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) {
        if paths.is_empty() || !dest.is_dir() {
            return;
        }
        let op = crate::tab::drop_op(&paths, &dest, mods);
        if op == crate::tab::DropOp::Nothing {
            return;
        }
        if op == crate::tab::DropOp::Link {
            for p in &paths {
                let name = trf("drag.link_name", &[("name", &fsutil::display_name(p))]);
                let lnk = fsutil::unique_target(&dest, &format!("{name}.lnk"), false);
                if let Err(e) = crate::shell::create_shortcut(p, &lnk) {
                    self.toast(e.message().to_string(), true);
                }
            }
            for pn in &mut self.panels {
                pn.tab_mut().reload();
            }
            return;
        }
        let copy = op == crate::tab::DropOp::Copy;
        if paths.iter().any(|p| fsutil::is_within(&dest, p)) {
            self.toast(tr("error.into_itself"), true);
            return;
        }
        let paths: Vec<PathBuf> = paths.into_iter().filter(|p| copy || !p.parent().is_some_and(|d| fsutil::same_place(d, &dest))).collect();
        self.start_job(if copy { OpKind::Copy } else { OpKind::Move }, paths, Some(dest));
    }

    fn rename(&mut self, panel: u64, old: PathBuf, name: String) {
        let name = name.trim().to_string();
        if name == fsutil::display_name(&old) {
            return;
        }
        if let Err(k) = fsutil::validate_name(&name) {
            self.toast(tr(k), true);
            return;
        }
        let target = old.with_file_name(&name);
        let case_only = target.to_string_lossy().to_lowercase() == old.to_string_lossy().to_lowercase();
        if target.exists() && !case_only {
            self.toast(trf("error.exists", &[("name", &name)]), true);
            return;
        }
        match std::fs::rename(&old, &target) {
            Ok(()) => {
                if let Some(p) = self.panel_mut(panel) {
                    p.tab_mut().reload_and_select(target, false);
                }
            }
            Err(e) => self.toast(trf("error.rename", &[("error", &e)]), true),
        }
    }

    /// The shell's New > (a kind of file) was run in `dir`: the file it makes
    /// is named next, as in Explorer.
    pub fn watch_new_file(&mut self, panel: u64, dir: PathBuf, ext: &str) {
        let before = std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        self.new_file = Some(NewFile { panel, dir, ext: ext.to_lowercase(), before, until: Instant::now() + NEW_FILE_WAIT });
    }

    fn poll_new_file(&mut self) {
        let Some(w) = &self.new_file else { return };
        if Instant::now() > w.until {
            self.new_file = None;
            return;
        }
        let found = std::fs::read_dir(&w.dir).ok().and_then(|r| {
            r.flatten()
                .map(|e| e.file_name())
                .find(|n| !w.before.contains(n) && n.to_string_lossy().to_lowercase().ends_with(&w.ext))
        });
        match found {
            Some(name) => {
                let w = self.new_file.take().unwrap();
                if let Some(p) = self.panel_mut(w.panel) {
                    if p.tab().path == w.dir {
                        p.tab_mut().reload_and_select(w.dir.join(name), true);
                    }
                }
            }
            None => self.ctx.request_repaint_after(Duration::from_millis(100)),
        }
    }

    pub fn open_context_menu(&mut self, panel: u64, background: bool) {
        self.active_panel = panel;
        let dir = self.tab().path.clone();
        if fsutil::is_this_pc(&dir) && background {
            return;
        }
        let paths = if background { Vec::new() } else { self.tab().targets() };
        let target = if background {
            Target::Background(dir)
        } else if paths.is_empty() {
            return;
        } else if crate::shell::common_parent(&paths).is_none() {
            self.toast(tr("error.menu_mixed_folders"), true);
            return;
        } else {
            Target::Items(paths.clone())
        };
        // At the pointer (File Pilot opens it at the pointer's x, just below
        // the title bar); without a pointer over the panel (the menu key),
        // near the panel's top left.
        let rect = self.panel_rect(panel);
        let anchor = self
            .ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|p| rect.contains(*p))
            .unwrap_or(Pos2::new(rect.left() + 160.0, TITLE_H));
        if let Some((old, _, _, _, _)) = self.pending_menu.take() {
            self.menus.close(old);
        }
        let token = self.menus.request(self.hwnd, target);
        self.pending_menu = Some((token, anchor, paths, Instant::now(), self.wins[self.cur].vid));
    }

    /// Opens menus the shell worker has finished building.
    fn poll_menus(&mut self) {
        while let Ok((path, r)) = self.opened.1.try_recv() {
            match r {
                Ok(()) => self.state.touch_recent(&path),
                Err(e) => self.toast(trf("error.open", &[("error", &e)]), true),
            }
        }
        // A shell extension that never answers would otherwise look like a
        // right click that did nothing.
        if let Some((token, _, _, at, _)) = &self.pending_menu {
            let token = *token;
            if at.elapsed() > Duration::from_secs(3) && self.menu_wait_noted != token {
                self.menu_wait_noted = token;
                self.toast(tr("toast.menu_waiting"), false);
            }
            self.ctx.request_repaint_after(Duration::from_millis(250));
        }
        for reply in self.menus.poll() {
            match reply {
                Reply::Ready { token, items } => {
                    let Some((_, anchor, paths, _, vid)) = self.pending_menu.take_if(|(t, _, _, _, _)| *t == token) else {
                        self.menus.close(token);
                        continue;
                    };
                    let mut icons = HashMap::new();
                fn walk(ctx: &Context, items: &[crate::shell::MenuItem], path: &mut Vec<usize>, out: &mut HashMap<Vec<usize>, egui::TextureHandle>) {
                    for (i, it) in items.iter().enumerate() {
                        path.push(i);
                        if let Some(img) = &it.icon {
                            out.insert(path.clone(), crate::icons::texture(ctx, &format!("menu-{path:?}"), img));
                        }
                        walk(ctx, &it.submenu, path, out);
                        path.pop();
                    }
                }
                    walk(&self.ctx, &items, &mut Vec::new(), &mut icons);
                    self.open_popup(Popup::Context { st: PaletteState::default(), token, items, stack: Vec::new(), paths, anchor, icons });
                    // In the window right-clicked, not the one handling the reply.
                    self.popup_vid = Some(vid);
                    self.ctx.request_repaint_of(vid);
                }
                Reply::Failed { token, error } => {
                    if self.pending_menu.take_if(|(t, _, _, _, _)| *t == token).is_some() || !error.is_empty() {
                        self.toast(error, true);
                    }
                }
                Reply::Probed { clsid, items } => {
                    self.state.extension_items.insert(clsid, items);
                }
                Reply::ProbeDone => self.ext_probing = false,
                Reply::Invoked { .. } => {}
            }
        }
        if let Some(rx) = &self.ext_scan_rx {
            if let Ok(list) = rx.try_recv() {
                self.ext_scan = Some(std::sync::Arc::new(list));
                self.ext_scan_rx = None;
            }
        }
    }

    /// Starts looking up the registered shell extensions (once).
    pub fn ensure_ext_scan(&mut self) {
        if self.ext_scan.is_some() || self.ext_scan_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::shell_block::scan_extensions());
            ctx.request_repaint();
        });
        self.ext_scan_rx = Some(rx);
    }

    /// Looks up which items each (not ignored) context menu handler adds to
    /// the menu of `target`.
    pub fn probe_target(&mut self, target: Target) {
        let Some(scan) = self.ext_scan.clone() else { return };
        let ignored: Vec<String> = self.opts.ignored_shell_extensions.iter().map(|d| d.to_lowercase()).collect();
        let clsids: Vec<String> = scan
            .iter()
            .filter(|d| !ignored.contains(&d.file.to_lowercase()))
            .flat_map(|d| d.classes.iter())
            .filter(|c| c.roles.contains(&crate::shell_block::Role::ContextMenu))
            .map(|c| c.clsid.clone())
            .collect();
        self.ext_probing = true;
        self.menus.probe(self.hwnd, target, clsids);
    }

    /// The DLL whose context menu handler was seen adding `label`.
    pub fn extension_of_item(&self, label: &str) -> Option<String> {
        let scan = self.ext_scan.as_ref()?;
        let clsid = self.state.extension_items.iter().find(|(_, items)| items.iter().any(|i| i == label)).map(|(c, _)| c)?;
        scan.iter().find(|d| d.classes.iter().any(|c| &c.clsid == clsid)).map(|d| d.file.clone())
    }

    /// Looks up which items each (not ignored) context menu handler adds to
    /// the menu of the selected item, the first file, or the folder itself.
    pub fn probe_extensions(&mut self) {
        let Some(scan) = self.ext_scan.clone() else { return };
        let ignored: Vec<String> = self.opts.ignored_shell_extensions.iter().map(|d| d.to_lowercase()).collect();
        let clsids: Vec<String> = scan
            .iter()
            .filter(|d| !ignored.contains(&d.file.to_lowercase()))
            .flat_map(|d| d.classes.iter())
            .filter(|c| c.roles.contains(&crate::shell_block::Role::ContextMenu))
            .map(|c| c.clsid.clone())
            .collect();
        let t = self.tab();
        if fsutil::is_this_pc(&t.path) {
            return;
        }
        let file = t.targets().first().cloned().or_else(|| t.rows.iter().find(|r| !r.e.is_dir).map(|r| r.e.path.clone()));
        let (target, name) = match file {
            Some(f) => (Target::Items(vec![f.clone()]), fsutil::display_name(&f)),
            None => (Target::Background(t.path.clone()), fsutil::display_name(&t.path)),
        };
        self.ext_sample = Some(name);
        self.ext_probing = true;
        self.menus.probe(self.hwnd, target, clsids);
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
                Act::OpenEntryAt(id, i) => {
                    self.active_panel = id;
                    let Some(e) = self.tab().rows.get(i).map(|r| r.e.clone()) else { continue };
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
                    let _ = std::thread::Builder::new().name("drop-on-file".into()).spawn(move || {
                        crate::shell::com_init();
                        let r = crate::shell::drop_on(&target, &files, mods.ctrl || mods.command, mods.shift, mods.alt).map(|_| ()).map_err(|e| e.message());
                        let _ = tx.send((target, r));
                        ctx.request_repaint();
                        let until = std::time::Instant::now() + Duration::from_secs(10);
                        while std::time::Instant::now() < until {
                            crate::shell::pump_messages();
                            std::thread::sleep(Duration::from_millis(20));
                        }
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
        if std::mem::take(&mut self.main_empty) {
            if self.wins.len() > 1 {
                self.adopt_window(ctx, self.wins.len() - 1);
            } else if let Some(p) = self.panels.iter_mut().find(|p| p.tabs.is_empty()) {
                let home = dirs::home_dir().unwrap_or_default();
                p.tabs.push(Tab::new(ctx, home, ViewMode::Details));
                p.active = 0;
            }
        }
        // Options changed (a command, a menu) are saved at once, not at
        // exit, where another FileR would have saved over them.
        if self.opts != self.opts_base && self.opts_saved_at.elapsed() >= Duration::from_millis(300) {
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
                self.geometry = Some(crate::settings::WindowGeometry { pos: [o.min.x, o.min.y], size: [r.width(), r.height()], maximized: false });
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
        self.drawing = Some(vid);
        crate::widgets::note_clicks(ctx);
        if ctx.input(|i| i.focused) {
            self.last_focused = vid;
        }
        if self.hwnd != 0 && self.applied_corners != Some(self.opts.round_corners) {
            self.applied_corners = Some(self.opts.round_corners);
            platform::set_window_corners(self.hwnd, self.opts.round_corners);
        }
        if ctx.input(|i| i.focused) {
            self.drop_widget_focus(ctx);
            self.handle_keys(ctx);
        }
        self.handle_os_drop(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(self.pal.bg))
            .show(ctx, |ui| {
                self.draw(ui);
            });
        if self.popup_vid.is_none_or(|v| v == vid) {
            self.draw_popups(ctx);
        }
        if self.confirm_vid.is_none_or(|v| v == vid) {
            self.draw_confirm(ctx);
        }
        if self.confirm.is_none() && self.clash_vid == Some(vid) {
            self.draw_clash(ctx);
        }
        if self.cur == 0 && self.popup.is_none() && self.confirm.is_none() {
            self.draw_update(ctx);
        }
        if self.popup.is_none() && self.confirm.is_none() && self.gdrive_prompt.as_ref().is_some_and(|(_, v)| *v == vid) {
            self.draw_gdrive_prompt(ctx);
        }
        if self.toast_vid.is_none_or(|v| v == vid) {
            self.draw_toast(ctx);
        }
        self.draw_drag(ctx);
        self.draw_file_cross(ctx);
        self.apply_acts();
        // Popups and messages stay in the window that opened them.
        self.popup_vid = self.popup.as_ref().map(|_| self.popup_vid.unwrap_or(vid));
        self.confirm_vid = self.confirm.as_ref().map(|_| self.confirm_vid.unwrap_or(vid));
        self.toast_vid = self.toast.as_ref().map(|_| self.toast_vid.unwrap_or(vid));

        self.open_redirects();
        if self.close_prompt == Some(vid) {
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
        self.drawing = None;
    }

    /// Closes the windows asked to close: all of them at once quits, saving
    /// every window for the next start; otherwise each closes on its own.
    fn take_close_requests(&mut self, ctx: &Context) {
        let Some(since) = self.pending_since else { return };
        if since.elapsed() < CLOSE_GATHER {
            ctx.request_repaint_after(CLOSE_GATHER.saturating_sub(since.elapsed()));
            return;
        }
        self.pending_since = None;
        let asked = std::mem::take(&mut self.pending_closes);
        let open: Vec<egui::ViewportId> = self.wins.iter().filter(|w| !w.closing).map(|w| w.vid).collect();
        if open.len() > 1 && open.iter().all(|v| asked.contains(v)) {
            self.close_prompt = None;
            self.quit(ctx);
            return;
        }
        for vid in asked {
            self.close_one(ctx, vid);
        }
    }

    /// Closes one window as asked by its close button.
    fn close_one(&mut self, ctx: &Context, vid: egui::ViewportId) {
        self.activate(0);
        let Some(i) = self.wins.iter().position(|w| w.vid == vid && !w.closing) else { return };
        if self.wins.len() > 1 && self.in_window(i, |a| a.window_locked()) {
            // Its locked tabs would be lost: ask first.
            if self.close_prompt.is_none() {
                self.close_prompt = Some(vid);
                ctx.request_repaint_of(vid);
            }
        } else if i != 0 {
            self.wins[i].closing = true;
        } else if self.wins.len() > 1 {
            // Another window lives on: the main window takes it over.
            self.adopt_window(ctx, self.wins.len() - 1);
        } else {
            self.quit(ctx);
        }
    }

    /// Stacks the restored windows as they were at exit.
    fn restack_windows(&mut self) {
        let Some(order) = &self.restack else { return };
        let handles: Vec<isize> = order.iter().filter(|i| **i < self.wins.len()).map(|i| self.hwnd_of(*i)).collect();
        if handles.contains(&0) {
            return;
        }
        platform::stack_windows(&handles);
        self.restack = None;
    }

    /// Saves every window and ends FileR.
    pub fn quit(&mut self, ctx: &Context) {
        self.save_all();
        self.quitting = true;
        ctx.send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Close);
    }
}

/// How long close requests sent together are gathered.
const CLOSE_GATHER: Duration = Duration::from_millis(200);

impl App {
    fn handle_os_drop(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if dropped.is_empty() {
            return;
        }
        // Into the panel under the pointer, which becomes active (its status
        // bar shows the progress); the active one without a pointer.
        if let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) {
            if let Some((id, _)) = self.panel_rects.iter().find(|(_, r)| r.contains(pos)) {
                self.active_panel = *id;
            }
        }
        let dest = self.tab().path.clone();
        if fsutil::is_this_pc(&dest) {
            return;
        }
        let mods = ctx.input(|i| i.modifiers);
        self.drop_paths(dropped, dest, mods);
    }
}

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

fn restore(ctx: &Context, node: &SavedNode, panels: &mut Vec<Panel>) -> Node {
    match node {
        SavedNode::Panel { tabs, active } => {
            let tabs: Vec<Tab> = tabs
                .iter()
                .filter(|t| fsutil::is_this_pc(&t.path) || t.path.is_dir())
                .map(|t| {
                    let mut tab = Tab::new(ctx, t.path.clone(), t.view);
                    tab.view = t.view;
                    tab.zoom = t.zoom;
                    tab.locked = t.locked;
                    tab
                })
                .collect();
            let tabs = if tabs.is_empty() {
                vec![Tab::new(ctx, dirs::home_dir().unwrap_or_default(), ViewMode::Details)]
            } else {
                tabs
            };
            let mut it = tabs.into_iter();
            let mut p = Panel::new(it.next().expect("at least one tab"));
            p.tabs.extend(it);
            p.active = (*active).min(p.tabs.len() - 1);
            let id = p.id;
            panels.push(p);
            Node::Leaf(id)
        }
        SavedNode::Split { vertical, ratio, a, b } => Node::Split {
            vertical: *vertical,
            ratio: ratio.clamp(0.1, 0.9),
            a: Box::new(restore(ctx, a, panels)),
            b: Box::new(restore(ctx, b, panels)),
        },
    }
}

fn save_node(node: &Node, panels: &[Panel]) -> SavedNode {
    match node {
        Node::Leaf(id) => {
            let p = panels.iter().find(|p| p.id == *id);
            SavedNode::Panel {
                tabs: p
                    .map(|p| {
                        p.tabs
                            .iter()
                            .map(|t| SavedTab { path: t.path.clone(), view: t.view, zoom: t.zoom, locked: t.locked })
                            .collect()
                    })
                    .unwrap_or_default(),
                active: p.map_or(0, |p| p.active),
            }
        }
        Node::Split { vertical, ratio, a, b } => SavedNode::Split {
            vertical: *vertical,
            ratio: *ratio,
            a: Box::new(save_node(a, panels)),
            b: Box::new(save_node(b, panels)),
        },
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

/// Where Tab takes the keys: the sidebar, a panel's listing or its
/// inspector.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum FocusStop {
    Sidebar,
    Listing(u64),
    Inspector(u64),
}

/// Where typing `q` (lowercase) jumps among `names` (lowercase) with the
/// cursor at `cursor`: the first name from the cursor on that starts with
/// it; a letter alone, or typed again and again, goes on to the next name
/// with it.
pub(crate) fn jump_target(names: &[String], cursor: Option<usize>, q: &str) -> Option<usize> {
    let mut chars = q.chars();
    let first = chars.next()?;
    let repeated = chars.all(|c| c == first);
    let n = names.len();
    let from = cursor.unwrap_or(0);
    let find = |q: &str, skip: usize| (0..n).map(|k| (from + skip + k) % n).find(|&i| names[i].starts_with(q));
    if repeated {
        return find(&first.to_string(), 1);
    }
    find(q, 0)
}

/// Commands on the listing's cursor or selection (Delete and F2 also work
/// on the sidebar's bookmarks, so they are not here).
fn acts_on_items(c: Cmd) -> bool {
    matches!(
        c,
        Cmd::Activate
            | Cmd::ToggleCursorSelection
            | Cmd::OpenInNewTab
            | Cmd::OpenInRightSplit
            | Cmd::OpenInBottomSplit
            | Cmd::OpenInNewWindow
            | Cmd::TreeOpen
            | Cmd::TreeClose
            | Cmd::TreeOpenAll
            | Cmd::Properties
            | Cmd::ContextMenu
            | Cmd::Copy
            | Cmd::Cut
            | Cmd::SelectAll
            | Cmd::CopyPath
            | Cmd::BookmarkSelection
            | Cmd::SelectFirst
            | Cmd::SelectLast
            | Cmd::ScrollSelectUp
            | Cmd::ScrollSelectDown
    )
}
