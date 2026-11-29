//! State of one tab: a folder listing with history, sorting, filtering,
//! selection, tree expansion and the "include subfolders" mode.

use crate::fsutil::{self, Entry};
use crate::settings::ViewMode;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::Relaxed)
}

/// How a folder was sorted in the earlier per-folder memory (read once to
/// carry it over into saved folder views).
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub struct FolderView {
    pub sort: SortKey,
    pub ascending: bool,
    pub order: FolderOrder,
}

/// Where folders go relative to files.
#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum FolderOrder {
    FoldersFirst,
    FilesFirst,
    Mixed,
}

impl FolderOrder {

    pub fn label_key(self) -> &'static str {
        match self {
            FolderOrder::FoldersFirst => "order.folders_first",
            FolderOrder::FilesFirst => "order.files_first",
            FolderOrder::Mixed => "order.mixed",
        }
    }

    pub fn next(self) -> FolderOrder {
        match self {
            FolderOrder::FoldersFirst => FolderOrder::FilesFirst,
            FolderOrder::FilesFirst => FolderOrder::Mixed,
            FolderOrder::Mixed => FolderOrder::FoldersFirst,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, serde::Serialize, serde::Deserialize)]
pub enum SortKey {
    Name,
    Type,
    Modified,
    Folders,
    Files,
    Size,
    Created,
    Accessed,
}

/// Drag-and-drop payload: a tab being dragged.
#[derive(Clone, Copy, Debug)]
pub struct TabDrag {
    pub panel: u64,
    pub index: usize,
}

/// Where a dragged tab is dropped on a panel.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TabZone {
    /// Into the tab strip at this position.
    Strip(usize),
    Left,
    Right,
    Top,
    Bottom,
    /// A new panel along a side of the whole window.
    WindowLeft,
    WindowRight,
    WindowTop,
    WindowBottom,
}

/// Drag-and-drop payload: the dragged paths.
#[derive(Clone, Debug)]
pub struct DragPaths(pub Vec<PathBuf>);

/// What dropping the dragged items here would do, set by the widget under
/// the pointer each frame: `Some(folder)` drops into it, `None` cannot drop.
/// With `launch`, the path is a program the items are opened with.
#[derive(Clone, Default)]
pub struct DropHint(pub Option<PathBuf>, pub bool);

pub fn set_drop_hint(ctx: &egui::Context, dest: Option<PathBuf>) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("drop_hint"), DropHint(dest, false)));
}

/// Dropping here opens the items with the program `exe`.
pub fn set_launch_hint(ctx: &egui::Context, exe: PathBuf) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::new("drop_hint"), DropHint(Some(exe), true)));
}

pub fn take_drop_hint(ctx: &egui::Context) -> Option<DropHint> {
    ctx.data_mut(|d| d.remove_temp::<DropHint>(egui::Id::new("drop_hint")))
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DropOp {
    Copy,
    Move,
    Link,
    /// Nothing happens (into the folder the items are already in).
    Nothing,
}

/// What dropping `paths` into `dest` does, as in Explorer: Ctrl copies,
/// Shift moves, Alt or Ctrl+Shift creates shortcuts; otherwise it moves
/// within a volume and copies to another one. Into the folder the items are
/// already in, only a copy (Ctrl) or a shortcut does something.
pub fn drop_op(paths: &[PathBuf], dest: &Path, mods: egui::Modifiers) -> DropOp {
    let ctrl = mods.ctrl || mods.command;
    if mods.alt || (ctrl && mods.shift) {
        DropOp::Link
    } else if ctrl {
        DropOp::Copy
    } else if paths.first().is_some_and(|p| p.parent() == Some(dest)) {
        DropOp::Nothing
    } else if mods.shift {
        DropOp::Move
    } else if paths.first().is_some_and(|p| !crate::platform::same_volume(p, dest)) {
        DropOp::Copy
    } else {
        DropOp::Move
    }
}

/// Takes dropped paths if (and only if) the payload being released is a
/// `DragPaths`. egui's `dnd_release_payload::<T>()` removes *any* payload
/// before checking its type, which would silently swallow a dragged tab.
pub fn take_dropped_paths(resp: &egui::Response) -> Option<std::sync::Arc<DragPaths>> {
    if egui::DragAndDrop::has_payload_of_type::<DragPaths>(&resp.ctx) {
        resp.dnd_release_payload::<DragPaths>()
    } else {
        None
    }
}

/// One visible row.
#[derive(Clone, Debug)]
pub struct Row {
    pub e: Entry,
    pub depth: u16,
    /// Character ranges of `e.name` that matched the filter.
    pub hl: Vec<(usize, usize)>,
}

#[derive(Clone, Copy, Default, Debug)]
pub struct Counts {
    pub dirs: usize,
    pub dirs_total: usize,
    pub files: usize,
    pub files_total: usize,
}

pub struct Rename {
    pub path: PathBuf,
    pub text: String,
    pub first: bool,
}

struct LoadResult {
    gen: u64,
    result: Result<Vec<Entry>, String>,
    mtime: Option<SystemTime>,
    /// What was found so far; more follows (the network).
    partial: bool,
}

/// Background recursive listing used by "include subfolders".
struct Walk {
    results: Arc<Mutex<Vec<Entry>>>,
    done: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    seen: usize,
}

impl Drop for Walk {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// A move asked of a locked tab: it is made in a new tab instead.
#[derive(Clone, Debug, PartialEq)]
pub enum Nav {
    To(PathBuf),
    Back,
    Forward,
    Up,
}

pub struct ListOptions {
    pub show_hidden: bool,
    pub show_system: bool,
}

pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    ctx: egui::Context,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    /// Deepest path visited below `path`, shown greyed in the breadcrumbs.
    pub crumb_tail: Option<PathBuf>,
    entries: Vec<Entry>,
    pub rows: Vec<Row>,
    pub counts: Counts,
    dirty: bool,
    last_list_opts: (bool, bool),
    pub selected: HashSet<PathBuf>,
    pub cursor: Option<usize>,
    anchor: Option<usize>,
    pub sort: SortKey,
    pub ascending: bool,
    pub folder_order: FolderOrder,
    /// Folders / files taken out of the listing from the bottom bar.
    pub hide_dirs: bool,
    pub hide_files: bool,
    pub filter: String,
    pub hidden_types: HashSet<String>,
    pub view: ViewMode,
    pub zoom: u32,
    /// Detail columns shown, in order, and the width of each (by id).
    pub columns: Vec<usize>,
    pub col_widths: [f32; crate::columns::COUNT],
    /// The view last remembered for the folder (to notice changes).
    pub remembered: Option<crate::views::View>,
    pub subfolders: bool,
    walk: Option<Walk>,
    pub error: Option<String>,
    loading: Option<Receiver<LoadResult>>,
    load_gen: u64,
    pub load_started: Instant,
    dir_mtime: Option<SystemTime>,
    last_check: Instant,
    pub expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<Entry>>,
    pub scroll_to_cursor: bool,
    select_after_load: Option<PathBuf>,
    rename_after_load: Option<PathBuf>,
    pub renaming: Option<Rename>,
    /// Rubber-band selection in progress (see `ui_panel::rubber_band`).
    pub band: Option<Band>,
    /// This frame, dragged files are over one of the items (so the empty
    /// part of the listing must not take the drop).
    pub drag_over_item: bool,
    /// Items are dragged over a file that takes no drop: they go into the
    /// listing's folder, as over its empty part (as in Explorer).
    pub drag_over_file: bool,
    /// A rubber band asked for by a row (a drag outside the name column):
    /// the screen position where the drag started.
    pub band_pending: Option<egui::Pos2>,
    /// The item clicked last and when (egui time): a double click opens
    /// only when both clicks were on the same item.
    pub last_click: Option<(PathBuf, f64)>,
    /// A slow second click on the selected item: renaming it starts at this
    /// time (egui time) unless something else happens first.
    pub pending_rename: Option<(PathBuf, f64)>,
    /// Locked: the tab neither closes nor leaves its folder.
    pub locked: bool,
    /// Moves asked of the tab while locked, to make in a new tab.
    pub redirect: Vec<Nav>,
}

/// A rubber-band selection: where it started (in the listing's content
/// coordinates) and the selection to add to (Ctrl).
pub struct Band {
    pub origin: egui::Pos2,
    pub base: HashSet<PathBuf>,
}

impl Tab {
    pub fn new(ctx: &egui::Context, path: PathBuf, view: ViewMode) -> Self {
        let mut t = Tab {
            id: next_id(),
            path,
            ctx: ctx.clone(),
            back: Vec::new(),
            forward: Vec::new(),
            crumb_tail: None,
            entries: Vec::new(),
            rows: Vec::new(),
            counts: Counts::default(),
            dirty: true,
            last_list_opts: (false, false),
            selected: HashSet::new(),
            cursor: None,
            anchor: None,
            sort: SortKey::Name,
            ascending: true,
            folder_order: FolderOrder::FoldersFirst,
            hide_dirs: false,
            hide_files: false,
            filter: String::new(),
            hidden_types: HashSet::new(),
            view,
            zoom: view.default_zoom(),
            subfolders: false,
            walk: None,
            error: None,
            loading: None,
            load_gen: 0,
            load_started: Instant::now(),
            dir_mtime: None,
            last_check: Instant::now(),
            expanded: HashSet::new(),
            children: HashMap::new(),
            scroll_to_cursor: false,
            select_after_load: None,
            rename_after_load: None,
            renaming: None,
            band: None,
            drag_over_item: false,
            drag_over_file: false,
            band_pending: None,
            last_click: None,
            pending_rename: None,
            locked: false,
            redirect: Vec::new(),
            columns: crate::columns::FACTORY.to_vec(),
            col_widths: crate::columns::FACTORY_WIDTHS,
            remembered: None,
        };
        // A restored or new tab starts with the folder's view (its saved
        // one, one inherited from a parent, or the default).
        let (v, _) = crate::views::resolve(&t.path);
        t.apply_view(&v);
        t.reload();
        t
    }

    pub fn duplicate(&self) -> Tab {
        let mut t = Tab::new(&self.ctx, self.path.clone(), self.view);
        t.zoom = self.zoom;
        t.sort = self.sort;
        t.ascending = self.ascending;
        t.folder_order = self.folder_order;
        t.back = self.back.clone();
        t.forward = self.forward.clone();
        t
    }

    pub fn title(&self) -> String {
        fsutil::display_name(&self.path)
    }

    pub fn is_loading(&self) -> bool {
        self.loading.is_some() || self.walk.as_ref().is_some_and(|w| !w.done.load(Ordering::Relaxed))
    }

    pub fn reload(&mut self) {
        self.load_gen += 1;
        let gen = self.load_gen;
        let path = self.path.clone();
        let ctx = self.ctx.clone();
        let (tx, rx) = channel();
        self.loading = Some(rx);
        // Reading the network again (F5) keeps what was found before:
        // devices do not turn up on every search.
        let found_before: Vec<Entry> = if fsutil::is_network(&path) { self.entries.iter().filter(|e| e.kind.is_some()).cloned().collect() } else { Vec::new() };
        self.load_started = Instant::now();
        std::thread::spawn(move || {
            let mtime = if fsutil::is_this_pc(&path) {
                None
            } else {
                std::fs::metadata(&path).and_then(|m| m.modified()).ok()
            };
            // The network: shown as computers and devices turn up.
            let result = if fsutil::is_network(&path) {
                let merged = |so_far: &[crate::shell::NetItem]| {
                    let mut v: Vec<Entry> = so_far.iter().cloned().map(Entry::network).collect();
                    for e in &found_before {
                        if !v.iter().any(|n| n.path == e.path) {
                            v.push(e.clone());
                        }
                    }
                    v
                };
                let (tx2, ctx2) = (tx.clone(), ctx.clone());
                let r = crate::shell::network_items_with(|so_far| {
                    let _ = tx2.send(LoadResult { gen, result: Ok(merged(so_far)), mtime: None, partial: true });
                    ctx2.request_repaint();
                });
                match r {
                    Ok(v) => Ok(merged(&v)),
                    Err(_) if !found_before.is_empty() => Ok(found_before.clone()),
                    Err(e) => Err(e.to_string()),
                }
            } else {
                fsutil::read_dir(&path).map_err(|e| e.to_string())
            };
            let _ = tx.send(LoadResult { gen, result, mtime, partial: false });
            ctx.request_repaint();
        });
        if self.subfolders {
            self.start_walk();
        }
    }

    pub fn refresh(&mut self) {
        self.children.clear();
        self.reload();
    }

    pub fn reload_and_select(&mut self, path: PathBuf, rename: bool) {
        if rename {
            self.rename_after_load = Some(path);
        } else {
            self.select_after_load = Some(path);
        }
        self.reload();
    }

    fn change_path(&mut self, path: PathBuf, select: Option<PathBuf>) {
        self.path = path;
        // Each folder opens with its view (changes not saved are left
        // behind); the folders-only / files-only toggles reset, as in File
        // Pilot.
        let (v, _) = crate::views::resolve(&self.path);
        self.apply_view(&v);
        self.hide_dirs = false;
        self.hide_files = false;
        self.filter.clear();
        self.selected.clear();
        self.cursor = None;
        self.anchor = None;
        self.entries.clear();
        self.rows.clear();
        self.counts = Counts::default();
        self.error = None;
        self.renaming = None;
        self.expanded.clear();
        self.children.clear();
        self.hidden_types.clear();
        self.walk = None;
        self.select_after_load = select;
        self.rename_after_load = None;
        self.dir_mtime = None;
        self.dirty = true;
        self.reload();
    }

    fn update_tail(&mut self, old: &Path) {
        if old.starts_with(&self.path) && old != self.path {
            let keep = self
                .crumb_tail
                .as_ref()
                .is_some_and(|t| t.starts_with(old));
            if !keep {
                self.crumb_tail = Some(old.to_path_buf());
            }
        } else if !self
            .crumb_tail
            .as_ref()
            .is_some_and(|t| t.starts_with(&self.path) && *t != self.path)
        {
            self.crumb_tail = None;
        }
    }

    /// A locked tab keeps its folder: the move is left for a new tab.
    fn held(&mut self, nav: Nav) -> bool {
        if self.locked {
            self.redirect.push(nav);
            self.ctx.request_repaint();
        }
        self.locked
    }

    /// Makes a move (one a locked tab left for a new tab).
    pub fn apply_nav(&mut self, nav: Nav) {
        match nav {
            Nav::To(p) => self.navigate(p),
            Nav::Back => self.go_back(),
            Nav::Forward => self.go_forward(),
            Nav::Up => self.go_up(),
        }
    }

    pub fn navigate(&mut self, path: PathBuf) {
        if path == self.path {
            self.refresh();
            return;
        }
        if self.held(Nav::To(path.clone())) {
            return;
        }
        let old = std::mem::replace(&mut self.path, path.clone());
        self.back.push(old.clone());
        self.forward.clear();
        self.update_tail(&old);
        self.change_path(path, None);
    }

    pub fn go_back(&mut self) {
        if self.back.is_empty() || self.held(Nav::Back) {
            return;
        }
        if let Some(p) = self.back.pop() {
            let old = std::mem::replace(&mut self.path, p.clone());
            self.forward.push(old.clone());
            self.update_tail(&old);
            self.change_path(p, Some(old));
        }
    }

    pub fn go_forward(&mut self) {
        if self.forward.is_empty() || self.held(Nav::Forward) {
            return;
        }
        if let Some(p) = self.forward.pop() {
            let old = std::mem::replace(&mut self.path, p.clone());
            self.back.push(old.clone());
            self.update_tail(&old);
            self.change_path(p, Some(old));
        }
    }

    pub fn go_up(&mut self) {
        let parent = if fsutil::is_this_pc(&self.path) || self.held(Nav::Up) {
            return;
        } else {
            fsutil::parent_dir(&self.path)
        };
        let old = std::mem::replace(&mut self.path, parent.clone());
        self.back.push(old.clone());
        self.forward.clear();
        self.update_tail(&old);
        self.change_path(parent, Some(old));
    }

    pub fn set_view(&mut self, view: ViewMode) {
        if self.view != view {
            self.view = view;
            self.zoom = view.default_zoom();
            self.dirty = true;
        }
    }

    /// Sets the content zoom; outside the tree view the zoom also picks the
    /// view (details, list, icons), so the slider changes it seamlessly.
    pub fn set_zoom(&mut self, zoom: u32) {
        self.zoom = ViewMode::snap_zoom(zoom);
        let v = ViewMode::for_zoom(self.zoom);
        if v != self.view {
            self.view = v;
            self.dirty = true;
        }
    }

    /// One zoom step (10% below 30%, 5% above), as Ctrl + wheel does.
    pub fn zoom_step(&mut self, up: bool) {
        let z = self.zoom;
        let next = match (up, z) {
            (true, z) if z < 30 => z + 10,
            (true, z) => z + 5,
            (false, z) if z <= 30 => z.saturating_sub(10),
            (false, z) => z - 5,
        };
        self.set_zoom(next);
    }

    pub fn toggle_hide_dirs(&mut self) {
        self.hide_dirs = !self.hide_dirs;
        self.dirty = true;
    }

    pub fn toggle_hide_files(&mut self) {
        self.hide_files = !self.hide_files;
        self.dirty = true;
    }

    pub fn set_folder_order(&mut self, order: FolderOrder) {
        self.folder_order = order;
        self.dirty = true;
    }

    pub fn set_sort(&mut self, key: SortKey, ascending: bool) {
        self.sort = key;
        self.ascending = ascending;
        self.dirty = true;
    }

    /// How the folder is shown now.
    pub fn current_view(&self) -> crate::views::View {
        crate::views::View {
            sort: self.sort,
            ascending: self.ascending,
            order: self.folder_order,
            mode: self.view,
            zoom: self.zoom,
            columns: self.columns.clone(),
            widths: self.col_widths.to_vec(),
        }
    }

    pub fn apply_view(&mut self, v: &crate::views::View) {
        self.sort = v.sort;
        self.ascending = v.ascending;
        self.folder_order = v.order;
        self.view = v.mode;
        self.zoom = v.zoom;
        self.columns = if crate::columns::valid_order(&v.columns) { v.columns.clone() } else { crate::columns::FACTORY.to_vec() };
        self.col_widths = crate::columns::widths_from(&v.widths);
        self.remembered = Some(self.current_view());
        self.dirty = true;
    }

    /// Remembers the view for the folder when it changed since last time.
    pub fn remember_view(&mut self) {
        let cur = self.current_view();
        if self.remembered.as_ref().is_none_or(|r| !r.same(&cur)) {
            crate::views::remember(&self.path, &cur);
            self.remembered = Some(cur);
        }
    }

    pub fn set_filter(&mut self, text: String) {
        if text != self.filter {
            self.filter = text;
            self.dirty = true;
        }
    }

    pub fn mark_dirty(&mut self) {
        self.dirty = true;
    }

    pub fn toggle_subfolders(&mut self) {
        self.subfolders = !self.subfolders;
        if self.subfolders {
            self.start_walk();
        } else {
            self.walk = None;
        }
        self.dirty = true;
    }

    fn start_walk(&mut self) {
        let results = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (r, d, c) = (results.clone(), done.clone(), cancel.clone());
        let root = self.path.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let mut batch = Vec::new();
            for e in walkdir::WalkDir::new(&root).min_depth(2).follow_links(false).into_iter().flatten() {
                if c.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(md) = e.metadata() {
                    batch.push(Entry::from_metadata(e.path().to_path_buf(), &md));
                }
                if last.elapsed() > Duration::from_millis(200) {
                    r.lock().unwrap().append(&mut batch);
                    ctx.request_repaint();
                    last = Instant::now();
                }
            }
            r.lock().unwrap().append(&mut batch);
            d.store(true, Ordering::Relaxed);
            ctx.request_repaint();
        });
        self.walk = Some(Walk {
            results,
            done,
            cancel,
            seen: 0,
        });
    }

    /// Integrates background results; `watch` enables change detection.
    pub fn poll(&mut self, opts: &ListOptions, watch: bool) {
        // Items a copy or move works on cannot stay chosen.
        if !self.selected.is_empty() {
            self.selected.retain(|p| crate::ops::busy_of(p).is_none());
        }
        while let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(res) => {
                    if !res.partial {
                        self.loading = None;
                    }
                    if res.gen == self.load_gen {
                        self.apply_load(res, opts);
                    }
                }
                Err(TryRecvError::Disconnected) => self.loading = None,
                Err(TryRecvError::Empty) => break,
            }
        }
        if let Some(w) = &mut self.walk {
            let r = w.results.lock().unwrap();
            if r.len() != w.seen {
                w.seen = r.len();
                self.dirty = true;
            }
        }
        if watch
            && self.loading.is_none()
            && self.renaming.is_none()
            && !fsutil::is_this_pc(&self.path)
            && self.last_check.elapsed() > Duration::from_millis(1000)
        {
            self.last_check = Instant::now();
            let m = std::fs::metadata(&self.path).and_then(|m| m.modified()).ok();
            if m != self.dir_mtime {
                self.reload();
            }
        }
        let lo = (opts.show_hidden, opts.show_system);
        if lo != self.last_list_opts {
            self.last_list_opts = lo;
            self.dirty = true;
        }
        if self.dirty {
            self.rebuild(opts);
        }
    }

    fn apply_load(&mut self, res: LoadResult, opts: &ListOptions) {
        self.dir_mtime = res.mtime;
        match res.result {
            Ok(entries) => {
                self.error = None;
                self.entries = entries;
            }
            Err(e) => {
                self.error = Some(e);
                self.entries.clear();
            }
        }
        // Refresh expanded tree folders as well.
        let expanded: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        self.children.clear();
        for p in expanded {
            if let Ok(c) = fsutil::read_dir(&p) {
                self.children.insert(p, c);
            }
        }
        let (keep, select) = match self.select_after_load.take() {
            Some(p) => (Some(p), true),
            None => (self.cursor_path(), false),
        };
        let existing: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        let children_paths: HashSet<&PathBuf> =
            self.children.values().flatten().map(|e| &e.path).collect();
        self.selected
            .retain(|p| existing.contains(p) || children_paths.contains(p));
        self.rebuild(opts);
        if let Some(k) = keep {
            if let Some(i) = self.index_of(&k) {
                self.cursor = Some(i);
                self.anchor = Some(i);
                if select {
                    self.selected = HashSet::from([k]);
                    self.scroll_to_cursor = true;
                }
            }
        }
        if let Some(r) = self.rename_after_load.take() {
            if let Some(i) = self.index_of(&r) {
                self.cursor = Some(i);
                self.anchor = Some(i);
                self.selected = HashSet::from([r.clone()]);
                self.scroll_to_cursor = true;
                self.renaming = Some(Rename {
                    text: fsutil::display_name(&r),
                    path: r,
                    first: true,
                });
            }
        }
    }

    fn visible(&self, e: &Entry, opts: &ListOptions) -> bool {
        (opts.show_hidden || !e.hidden)
            && (opts.show_system || !(e.system && e.hidden))
            && (e.is_dir || !self.hidden_types.contains(&e.ext))
            && !(e.is_dir && self.hide_dirs)
            && !(!e.is_dir && self.hide_files)
    }

    fn sorted(&self, mut list: Vec<Entry>, opts: &ListOptions) -> Vec<Entry> {
        list.retain(|e| self.visible(e, opts));
        let (key, asc, order) = (self.sort, self.ascending, self.folder_order);
        list.sort_by(|x, y| {
            let group = match order {
                FolderOrder::FoldersFirst => y.is_dir.cmp(&x.is_dir),
                FolderOrder::FilesFirst => x.is_dir.cmp(&y.is_dir),
                FolderOrder::Mixed => std::cmp::Ordering::Equal,
            };
            group.then_with(|| {
                let o = match key {
                    SortKey::Name | SortKey::Folders | SortKey::Files => fsutil::natural_cmp(&x.name, &y.name),
                    // By the kind's name (as shown), then the extension.
                    SortKey::Type => fsutil::natural_cmp(&fsutil::type_label(x), &fsutil::type_label(y)).then_with(|| x.ext.cmp(&y.ext)),
                    SortKey::Modified => x.modified.cmp(&y.modified),
                    SortKey::Size => x.size.cmp(&y.size),
                    SortKey::Created => x.created.cmp(&y.created),
                    SortKey::Accessed => x.accessed.cmp(&y.accessed),
                };
                let o = if asc { o } else { o.reverse() };
                o.then_with(|| fsutil::natural_cmp(&x.name, &y.name))
            })
        });
        list
    }

    fn rebuild(&mut self, opts: &ListOptions) {
        let cur = self.cursor_path();
        let query = self.filter.trim().to_lowercase();
        let mut source = self.entries.clone();
        if let Some(w) = &self.walk {
            source.extend(w.results.lock().unwrap().iter().cloned());
        }
        // Totals count everything in the folder (hidden items included);
        // the shown counts are what the listing actually displays.
        let dirs_total = source.iter().filter(|e| e.is_dir).count();
        let files_total = source.len() - dirs_total;
        let list = self.sorted(source, opts);
        let mut rows = Vec::with_capacity(list.len());
        let mut counts = Counts::default();
        let tree = self.view == ViewMode::Tree;
        self.push_rows(&list, 0, &query, tree, opts, &mut rows, &mut counts);
        counts.dirs_total = dirs_total;
        counts.files_total = files_total;
        self.rows = rows;
        self.counts = counts;
        self.dirty = false;
        self.cursor = cur.and_then(|p| self.index_of(&p));
        if self.cursor.is_none() && query.is_empty() && !self.rows.is_empty() {
            self.cursor = Some(0);
        }
        if !query.is_empty() && !self.rows.is_empty() && self.cursor.is_none() {
            self.cursor = Some(0);
            self.anchor = Some(0);
            self.selected = HashSet::from([self.rows[0].e.path.clone()]);
            self.scroll_to_cursor = true;
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn push_rows(
        &self,
        list: &[Entry],
        depth: u16,
        query: &str,
        tree: bool,
        opts: &ListOptions,
        rows: &mut Vec<Row>,
        counts: &mut Counts,
    ) {
        for e in list {
            if e.is_dir {
                counts.dirs_total += 1;
            } else {
                counts.files_total += 1;
            }
            let hl = if query.is_empty() {
                Some(Vec::new())
            } else {
                match_name(query, &e.name)
            };
            let Some(hl) = hl else {
                if tree && e.is_dir && self.expanded.contains(&e.path) {
                    // Keep expanded folders whose children match.
                    let kids = self.sorted(self.children.get(&e.path).cloned().unwrap_or_default(), opts);
                    let before = rows.len();
                    rows.push(Row { e: e.clone(), depth, hl: Vec::new() });
                    let mut c = Counts::default();
                    self.push_rows(&kids, depth + 1, query, tree, opts, rows, &mut c);
                    if rows.len() == before + 1 {
                        rows.pop();
                    }
                }
                continue;
            };
            if e.is_dir {
                counts.dirs += 1;
            } else {
                counts.files += 1;
            }
            rows.push(Row { e: e.clone(), depth, hl });
            if tree && e.is_dir && self.expanded.contains(&e.path) {
                let kids = self.sorted(self.children.get(&e.path).cloned().unwrap_or_default(), opts);
                self.push_rows(&kids, depth + 1, query, tree, opts, rows, counts);
            }
        }
    }

    pub fn index_of(&self, p: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.e.path == p)
    }

    pub fn cursor_path(&self) -> Option<PathBuf> {
        self.cursor_entry().map(|e| e.path.clone())
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor.and_then(|c| self.rows.get(c)).map(|r| &r.e).filter(|e| crate::ops::busy_of(&e.path).is_none())
    }

    pub fn selected_entries(&self) -> Vec<&Entry> {
        // Items a copy or move is working on take no other operation.
        self.rows
            .iter()
            .map(|r| &r.e)
            .filter(|e| self.selected.contains(&e.path) && crate::ops::busy_of(&e.path).is_none())
            .collect()
    }

    /// What commands work on: the selection. As in Explorer, the cursor
    /// (the outlined item) alone is not a target; with nothing selected the
    /// commands do nothing or work on the folder (properties).
    pub fn targets(&self) -> Vec<PathBuf> {
        self.selected_entries().iter().map(|e| e.path.clone()).collect()
    }

    pub fn target_entries(&self) -> Vec<Entry> {
        self.selected_entries().into_iter().cloned().collect()
    }

    pub fn select_all(&mut self) {
        self.selected = self.rows.iter().map(|r| r.e.path.clone()).filter(|p| crate::ops::busy_of(p).is_none()).collect();
    }

    pub fn clear_selection(&mut self) {
        self.selected.clear();
    }

    pub fn toggle_cursor_selection(&mut self) {
        if let Some(p) = self.cursor_path() {
            if !self.selected.remove(&p) {
                self.selected.insert(p);
            }
        }
    }

    pub fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(row) = self.rows.get(i) else { return };
        let path = row.e.path.clone();
        if ctrl {
            if !self.selected.remove(&path) {
                self.selected.insert(path);
            }
            self.anchor = Some(i);
        } else if shift {
            let a = self.anchor.or(self.cursor).unwrap_or(i);
            self.select_range(a, i);
        } else {
            self.selected = HashSet::from([path]);
            self.anchor = Some(i);
        }
        self.cursor = Some(i);
    }

    pub fn toggle_check(&mut self, i: usize) {
        let Some(row) = self.rows.get(i) else { return };
        let path = row.e.path.clone();
        if !self.selected.remove(&path) {
            self.selected.insert(path);
        }
        self.cursor = Some(i);
        self.anchor = Some(i);
    }

    pub fn move_cursor(&mut self, target: isize, extend: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let new = target.clamp(0, n as isize - 1) as usize;
        if extend {
            let a = self.anchor.or(self.cursor).unwrap_or(new);
            self.anchor = Some(a);
            self.select_range(a, new);
        } else {
            self.selected = HashSet::from([self.rows[new].e.path.clone()]);
            self.anchor = Some(new);
        }
        self.cursor = Some(new);
        self.scroll_to_cursor = true;
    }

    fn select_range(&mut self, a: usize, b: usize) {
        let (lo, hi) = (a.min(b), a.max(b).min(self.rows.len().saturating_sub(1)));
        self.selected = self.rows[lo..=hi].iter().map(|r| r.e.path.clone()).collect();
    }

    pub fn start_rename(&mut self) {
        let Some(p) = self.targets().first().cloned() else { return };
        if fsutil::is_this_pc(&self.path) {
            return;
        }
        if let Some(i) = self.index_of(&p) {
            self.cursor = Some(i);
            self.scroll_to_cursor = true;
        }
        self.renaming = Some(Rename {
            text: fsutil::display_name(&p),
            path: p,
            first: true,
        });
    }

    // -- tree

    pub fn is_expanded(&self, p: &Path) -> bool {
        self.expanded.contains(p)
    }

    pub fn expand(&mut self, p: &Path, recursive: bool) {
        if !self.expanded.contains(p) {
            let kids = fsutil::read_dir(p).unwrap_or_default();
            self.children.insert(p.to_path_buf(), kids);
            self.expanded.insert(p.to_path_buf());
        }
        if recursive {
            let dirs: Vec<PathBuf> = self
                .children
                .get(p)
                .map(|k| k.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).collect())
                .unwrap_or_default();
            for d in dirs.into_iter().take(200) {
                self.expand(&d, false);
            }
        }
        self.dirty = true;
    }

    pub fn collapse(&mut self, p: &Path) {
        self.expanded.retain(|e| !e.starts_with(p));
        self.dirty = true;
    }

    /// Extensions present in the listing (for the types dropdown).
    pub fn types(&self) -> Vec<String> {
        let mut t: Vec<String> = self
            .entries
            .iter()
            .filter(|e| !e.is_dir)
            .map(|e| e.ext.clone())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        t.sort();
        t
    }
}

/// Case-insensitive match of `query` (already lower-case) against `name`.
/// Wildcards `*` / `?` match the whole name; otherwise a substring match is
/// tried first, then a subsequence match. Returns highlighted char ranges.
pub fn match_name(query: &str, name: &str) -> Option<Vec<(usize, usize)>> {
    if query.contains('*') || query.contains('?') {
        return fsutil::Matcher::new(query).matches(name).then(Vec::new);
    }
    let n: Vec<char> = name.chars().flat_map(|c| c.to_lowercase().next()).collect();
    let q: Vec<char> = query.chars().collect();
    if q.is_empty() {
        return Some(Vec::new());
    }
    if q.len() <= n.len() {
        if let Some(start) = (0..=n.len() - q.len()).find(|&s| n[s..s + q.len()] == q[..]) {
            return Some(vec![(start, start + q.len())]);
        }
    }
    let mut ranges: Vec<(usize, usize)> = Vec::new();
    let mut qi = 0;
    for (i, c) in n.iter().enumerate() {
        if qi < q.len() && *c == q[qi] {
            match ranges.last_mut() {
                Some(r) if r.1 == i => r.1 = i + 1,
                _ => ranges.push((i, i + 1)),
            }
            qi += 1;
        }
    }
    (qi == q.len() && q.iter().any(|c| !c.is_whitespace())).then_some(ranges)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_move_within_a_volume_and_copy_across_unless_a_key_says_otherwise() {
        let none = egui::Modifiers::NONE;
        let file = [PathBuf::from(r"C:\Users\a\Downloads\x.json")];
        assert_eq!(drop_op(&file, Path::new(r"E:\Projects"), none), DropOp::Copy, "another drive");
        assert_eq!(drop_op(&file, Path::new(r"E:\Projects"), egui::Modifiers::SHIFT), DropOp::Move);
        assert_eq!(drop_op(&file, Path::new(r"E:\Projects"), egui::Modifiers::CTRL | egui::Modifiers::SHIFT), DropOp::Link);
        assert_eq!(drop_op(&file, Path::new(r"C:\Users\a"), none), DropOp::Move);
        assert_eq!(drop_op(&file, Path::new(r"C:\Users\a\Downloads"), none), DropOp::Nothing, "its own folder");
        assert_eq!(drop_op(&file, Path::new(r"C:\Users\a\Downloads"), egui::Modifiers::CTRL), DropOp::Copy);
        assert_eq!(drop_op(&file, Path::new(r"E:\Projects"), egui::Modifiers::CTRL), DropOp::Copy);
        assert_eq!(drop_op(&file, Path::new(r"E:\Projects"), egui::Modifiers::ALT), DropOp::Link);
        assert_eq!(drop_op(&file, Path::new(r"C:\Users\a\Downloads"), egui::Modifiers::SHIFT), DropOp::Nothing);
    }

    #[test]
    fn each_folder_keeps_how_it_was_last_shown() {
        let _guard = crate::views_test_lock();
        crate::views::clear();
        crate::views::set_default(crate::views::View::default());
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_views_{}", std::process::id()));
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut t = Tab::new(&ctx, a.clone(), ViewMode::Details);
        t.set_sort(SortKey::Modified, false);
        t.set_folder_order(FolderOrder::FilesFirst);
        t.toggle_hide_dirs();
        t.remember_view();
        t.navigate(b.clone());
        // An unseen folder gets the default view; the toggles reset.
        assert_eq!((t.sort, t.ascending, t.folder_order), (SortKey::Name, true, FolderOrder::FoldersFirst));
        assert!(!t.hide_dirs);
        t.go_back();
        assert_eq!((t.sort, t.ascending, t.folder_order), (SortKey::Modified, false, FolderOrder::FilesFirst));
        assert!(!t.hide_dirs);
        // Another tab, and one opened on the folder (as at startup), too.
        let mut t2 = Tab::new(&ctx, b.clone(), ViewMode::Details);
        t2.navigate(a.clone());
        assert_eq!(t2.sort, SortKey::Modified);
        let t3 = Tab::new(&ctx, a.clone(), ViewMode::Details);
        assert_eq!((t3.sort, t3.ascending, t3.folder_order), (SortKey::Modified, false, FolderOrder::FilesFirst));
        // Back to the default view: nothing is kept for the folder.
        t.apply_view(&crate::views::default_view());
        t.set_sort(SortKey::Size, true);
        t.remember_view();
        t.set_sort(SortKey::Name, true);
        t.remember_view();
        assert!(crate::views::snapshot().0.is_empty());
        crate::views::clear();
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn filter_matching() {
        assert_eq!(match_name("fi", "file1.log"), Some(vec![(0, 2)]));
        assert_eq!(match_name("log", "File1.LOG"), Some(vec![(6, 9)]));
        assert_eq!(match_name("fl", "file1.log"), Some(vec![(0, 1), (2, 3)]));
        assert_eq!(match_name("資料", "会議資料.docx"), Some(vec![(2, 4)]));
        assert!(match_name("zz", "file1.log").is_none());
        assert!(match_name("*.log", "a.log").is_some());
        assert!(match_name("*.log", "a.txt").is_none());
    }

    #[test]
    fn navigation_history_and_tail() {
        let base = std::env::temp_dir().join(format!("filer_tab_{}", std::process::id()));
        let deep = base.join("a").join("b");
        std::fs::create_dir_all(&deep).unwrap();
        let ctx = egui::Context::default();
        let mut t = Tab::new(&ctx, deep.clone(), ViewMode::Details);
        t.go_up();
        assert_eq!(t.path, base.join("a"));
        assert_eq!(t.crumb_tail.as_deref(), Some(deep.as_path()));
        t.go_up();
        assert_eq!(t.crumb_tail.as_deref(), Some(deep.as_path()));
        t.go_back();
        assert_eq!(t.path, base.join("a"));
        t.go_forward();
        assert_eq!(t.path, base);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn locked_tab_keeps_its_folder() {
        let base = std::env::temp_dir().join(format!("filer_lock_{}", std::process::id()));
        let a = base.join("a");
        std::fs::create_dir_all(&a).unwrap();
        let ctx = egui::Context::default();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        t.navigate(a.clone());
        t.locked = true;
        t.go_back();
        t.go_up();
        t.go_forward();
        t.navigate(base.clone());
        // Refreshing the folder itself is no move.
        t.navigate(a.clone());
        assert_eq!(t.path, a);
        assert_eq!(t.back, vec![base.clone()]);
        assert_eq!(t.redirect, vec![Nav::Back, Nav::Up, Nav::To(base.clone())]);
        // A copy is not locked, and makes the moves.
        let mut d = t.duplicate();
        assert!(!d.locked);
        for n in std::mem::take(&mut t.redirect) {
            d.apply_nav(n);
        }
        assert_eq!(d.path, base);
        std::fs::remove_dir_all(&base).unwrap();
    }
}
