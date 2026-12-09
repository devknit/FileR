//! State of one tab: a folder listing with history, sorting, filtering,
//! selection, tree expansion and the "include subfolders" mode.

use crate::folder_stats::{Found, Measure};
use crate::fsutil::{self, Entry};
use crate::listing::Chunk;
use crate::settings::ViewMode;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

mod selection;
pub use selection::Selection;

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
/// within a volume and copies to another one (all of them, when some are on
/// another one). Into the folder the items are all already in, only a copy
/// (Ctrl) or a shortcut does something; items from several folders (as the
/// tree selects them) move but for those already there. Only a folder
/// spelled the same is known to be the one they are in without asking the
/// file system (this runs every frame of a drag): `a` and `A` may be two
/// folders; whether they are is `drop_sources`' to say. The volumes are
/// found out in the background (see `volume_known`), `ctx` drawn again
/// once one is.
pub fn drop_op(ctx: &egui::Context, paths: &[PathBuf], dest: &Path, mods: egui::Modifiers) -> DropOp {
    op_by(paths, dest, mods, |p| volume_known(ctx, p))
}

/// Whether the folders `a` and `b` are spelled alike: their names in the
/// same case (a drive letter in any).
fn spelled_alike(a: &Path, b: &Path) -> bool {
    fn names(p: &Path) -> impl Iterator<Item = std::path::Component<'_>> {
        p.components().filter(|c| matches!(c, std::path::Component::Normal(_)))
    }
    crate::fsutil::same_spelling(a, b) && names(a).eq(names(b))
}

/// As `drop_op`, asking the file system for the volumes (which may wait on
/// a share that does not answer): for the drop itself, off the UI thread
/// when on the network (see `fsutil::on_network`).
pub fn drop_op_asked(paths: &[PathBuf], dest: &Path, mods: egui::Modifiers) -> DropOp {
    op_by(paths, dest, mods, volume_asked)
}

fn op_by(paths: &[PathBuf], dest: &Path, mods: egui::Modifiers, volume: impl Fn(&Path) -> String) -> DropOp {
    let ctrl = mods.ctrl || mods.command;
    if mods.alt || (ctrl && mods.shift) {
        DropOp::Link
    } else if ctrl {
        DropOp::Copy
    } else if !paths.is_empty() && paths.iter().all(|p| p.parent().is_some_and(|d| spelled_alike(d, dest))) {
        DropOp::Nothing
    } else if mods.shift {
        DropOp::Move
    } else if on_another_volume(paths, dest, volume) {
        DropOp::Copy
    } else {
        DropOp::Move
    }
}

/// Some of `paths` are on another volume than `dest`. The volume is asked
/// for one item of each folder only.
fn on_another_volume(paths: &[PathBuf], dest: &Path, volume: impl Fn(&Path) -> String) -> bool {
    let dest_volume = volume(dest);
    let mut folders = HashSet::new();
    paths.iter().any(|p| folders.insert(p.parent().unwrap_or(p)) && volume(p) != dest_volume)
}

fn volume_asked(path: &Path) -> String {
    #[cfg(test)]
    crate::fsutil::wait_while_held(path);
    crate::platform::volume_of(path)
}

/// The volumes found out for `drop_op` (`None` while being asked).
static VOLUMES: Mutex<Option<HashMap<PathBuf, Option<String>>>> = Mutex::new(None);

/// The volume of `path` as found out (`None` until then).
#[cfg(test)]
fn known_volume(path: &Path) -> Option<String> {
    VOLUMES.lock().ok()?.as_ref()?.get(path).cloned().flatten()
}

/// The volume `path` is on, for what runs every frame: asked once, on a
/// thread of its own (a share that does not answer takes about 20 seconds,
/// #474); its root (drive or share) until it answers, which is its volume
/// but for a drive mounted in a folder. Once it answers, `ctx` is drawn
/// again (the pointer may stay still over where it drops).
fn volume_known(ctx: &egui::Context, path: &Path) -> String {
    let root = || path.components().take(2).collect::<PathBuf>().to_string_lossy().trim_end_matches(['\\', '/']).to_lowercase();
    let Ok(mut m) = VOLUMES.lock() else { return root() };
    let m = m.get_or_insert_with(HashMap::new);
    if let Some(v) = m.get(path) {
        return v.clone().unwrap_or_else(root);
    }
    if m.len() > 256 {
        m.clear();
    }
    m.insert(path.to_path_buf(), None);
    let (p, ctx) = (path.to_path_buf(), ctx.clone());
    std::thread::spawn(move || {
        let v = volume_asked(&p);
        if let Ok(mut m) = VOLUMES.lock() {
            m.get_or_insert_with(HashMap::new).insert(p, Some(v));
        }
        ctx.request_repaint();
    });
    root()
}

/// The items a drop into `dest` (not of shortcuts) copies or moves: those
/// already in `dest` are left out, but for a copy asked for with Ctrl, which
/// makes a duplicate there as in Explorer.
pub fn drop_sources(paths: Vec<PathBuf>, dest: &Path, mods: egui::Modifiers) -> Vec<PathBuf> {
    let duplicate = mods.ctrl || mods.command;
    paths.into_iter().filter(|p| duplicate || !p.parent().is_some_and(|d| crate::fsutil::same_place(d, dest))).collect()
}

/// Takes dropped paths if (and only if) the payload being released is a
/// `DragPaths`. egui's `dnd_release_payload::<T>()` removes *any* payload
/// before checking its type, which would silently swallow a dragged tab.
pub fn take_dropped_paths(resp: &egui::Response) -> Option<std::sync::Arc<DragPaths>> {
    take_dropped::<DragPaths>(resp)
}

/// Takes the payload dropped on `resp` if it is a `P` and the left button
/// was let go. egui ends a drag when any button is let go: another button
/// clicked while the left one drags cancels it (as in Explorer) instead of
/// dropping there.
pub fn take_dropped<P: std::any::Any + Send + Sync>(resp: &egui::Response) -> Option<std::sync::Arc<P>> {
    if egui::DragAndDrop::has_payload_of_type::<P>(&resp.ctx) && resp.ctx.input(|i| i.pointer.primary_released()) {
        resp.dnd_release_payload::<P>()
    } else {
        None
    }
}

/// One visible row.
#[derive(Clone, Debug)]
pub struct Row {
    pub e: Arc<Entry>,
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
    pub focus: crate::widgets::FieldFocus,
}

struct LoadResult {
    gen: u64,
    result: Result<Vec<Entry>, String>,
    mtime: Option<SystemTime>,
    /// The items' `items_sign` (a folder of files), and how long they took
    /// to read.
    items: Option<u64>,
    took: Duration,
    /// What was found so far; more follows (the network).
    partial: bool,
    /// The expanded tree folders asked for, and those read.
    tree_asked: Vec<PathBuf>,
    children: Vec<(PathBuf, Vec<Entry>)>,
}

/// Folders of the tree read off the UI thread when one is expanded.
struct TreeRead {
    top: PathBuf,
    /// Expanded too (the folders in `top`, when expanding all).
    expand: Vec<PathBuf>,
    read: Vec<(PathBuf, Vec<Entry>)>,
}

/// Background recursive listing used by "include subfolders".
struct Walk {
    /// Found and not taken yet (used on once a panic poisoned the lock,
    /// #570).
    results: Arc<Mutex<Vec<Arc<Entry>>>>,
    done: Arc<AtomicBool>,
    cancel: Arc<AtomicBool>,
    /// What was taken from `results` so far.
    found: Vec<Chunk>,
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
    /// Folders are sized (the option): sorted by their sizes.
    pub folder_sizes: bool,
}

pub struct Tab {
    pub id: u64,
    pub path: PathBuf,
    ctx: egui::Context,
    pub back: Vec<PathBuf>,
    pub forward: Vec<PathBuf>,
    /// Deepest path visited below `path`, shown greyed in the breadcrumbs.
    pub crumb_tail: Option<PathBuf>,
    entries: Chunk,
    pub rows: Vec<Row>,
    pub counts: Counts,
    /// The rows must be built again.
    dirty: bool,
    /// The walk found more since the rows were asked for.
    grown: bool,
    /// The folders counted or sized (when sorted by a count or the size;
    /// see `take_counts`), and those since the rows were asked for (added
    /// as they are).
    folder_counts: crate::listing::Measures,
    counts_gen: u64,
    counts_new: Vec<(PathBuf, Found)>,
    /// Counted or sized since the rows were asked for, and when the rows
    /// were last asked for so.
    recounted: bool,
    counts_at: Option<Instant>,
    /// How far the folders listed were asked for.
    counts_scan: Option<CountScan>,
    /// The item chosen when the folder was read, kept in sight while the
    /// rows are sorted again as folders are counted (until then).
    follow: Option<(PathBuf, Instant)>,
    /// Rows were asked for that may leave out items chosen (filtered,
    /// folded, hidden or read again): what is chosen is checked against
    /// them once they come. Rows asked for only as the walk found more
    /// keep all the rows before, so they leave nothing out.
    check_shown: bool,
    /// Builds the rows (see `listing`).
    worker: crate::listing::Worker,
    /// The rows asked for last, and whether they are still being built.
    gen: u64,
    building: bool,
    /// Changes when the items are replaced.
    data_gen: u64,
    /// The cursor when the rows were asked for.
    asked_cursor: Option<PathBuf>,
    /// The anchor when the rows were asked for.
    asked_anchor: Option<PathBuf>,
    after_load: Option<AfterLoad>,
    last_list_opts: (bool, bool, bool),
    /// The items chosen, the cursor and where Shift chooses from (the
    /// anchor). The anchor is kept by its item when the rows are built
    /// again; with the item gone, Shift chooses from the cursor.
    pub sel: Selection,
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
    /// The walk made again when the folder is read again: `walk` stays in
    /// sight until it is done.
    next_walk: Option<Walk>,
    /// The folder was read again while a walk was under way.
    walk_again: bool,
    /// Items below chosen when the folder was read again with the walk
    /// started over: chosen again once the walk finds them.
    reselect: Option<Reselect>,
    pub error: Option<String>,
    loading: Option<Receiver<LoadResult>>,
    load_gen: u64,
    pub load_started: Instant,
    dir_mtime: Option<SystemTime>,
    /// The `items_sign` of the items listed, how often they are read again
    /// to see that one changed, and when they were last.
    dir_sign: Option<u64>,
    sign_every: Duration,
    last_sign: Instant,
    /// What the watch found changed in the folder (asked off the UI thread).
    mtime_rx: Option<Receiver<Seen>>,
    /// The folder as the watch compares it, shared with the thread asking
    /// it (see `tell_watch`): the thread ends once let go of.
    watched: Option<Watch>,
    pub expanded: HashSet<PathBuf>,
    children: HashMap<PathBuf, Vec<Entry>>,
    tree_tx: Sender<TreeRead>,
    tree_rx: Receiver<TreeRead>,
    pub scroll_to_cursor: bool,
    select_after_load: Option<PathBuf>,
    rename_after_load: Option<PathBuf>,
    pub renaming: Option<Rename>,
    /// Locked: the tab neither closes nor leaves its folder.
    pub locked: bool,
    /// Moves asked of the tab while locked, to make in a new tab.
    pub redirect: Vec<Nav>,
}

/// What the watch found of the folder (see `poll`).
struct Seen {
    path: PathBuf,
    mtime: Option<SystemTime>,
    /// The items' `items_sign`, when they were read too, and how long that
    /// took.
    items: Option<(Option<u64>, Duration)>,
}

/// How often the items are read again to see that one changed, at the
/// least, and in times the reading takes (so a large or slow folder is not
/// read all the time).
const SIGN_EVERY: Duration = Duration::from_millis(1000);
const SIGN_TIMES: u32 = 20;

/// How often the folder shown is asked whether it changed.
const CHECK_EVERY: Duration = Duration::from_millis(1000);

/// The folder a tab shows, as the watch compares it with what it finds.
struct Watched {
    path: PathBuf,
    /// The folder's time and its items' `items_sign` as listed (no sign:
    /// the items are not read again).
    mtime: Option<SystemTime>,
    sign: Option<u64>,
    /// How often the items are read again, and when they were last.
    sign_every: Duration,
    last_sign: Instant,
    /// Not asked meanwhile: the tab is not shown, the folder is being read,
    /// or an item renamed.
    paused: bool,
    /// The tab is not shown: once it is again, the folder is asked at once
    /// (it may have changed meanwhile).
    hidden: bool,
    /// When the folder is asked next.
    due: Instant,
    /// The tab let go of it: the thread ends.
    gone: bool,
    /// The tab's `dir_mtime`, `dir_sign`, `last_sign` and `sign_every` last
    /// told: told again only once they change (the items read by the watch
    /// are not taken for unread).
    told: (Option<SystemTime>, Option<u64>, Instant, Duration),
}

/// A tab's watch of its folder: one thread for as long as the tab stays
/// on the folder, shown or not (see `watch_folder`); it ends once this
/// goes. Its lock is used on once a panic poisoned it (#570).
struct Watch(Arc<(Mutex<Watched>, Condvar)>);

impl Drop for Watch {
    fn drop(&mut self) {
        let (watched, wake) = &*self.0;
        watched.lock().unwrap_or_else(|e| e.into_inner()).gone = true;
        wake.notify_all();
    }
}

/// Asks the folder `watched` holds when due (every `CHECK_EVERY`, at once
/// when the tab is shown again), until the tab lets go of it; waits,
/// asking nothing, while paused. Only a change from what is listed is sent
/// (and a frame asked for): a folder that stays as it is costs the app no
/// frames.
fn watch_folder(watched: Arc<(Mutex<Watched>, Condvar)>, tx: Sender<Seen>, ctx: egui::Context) {
    let (lock, wake) = &*watched;
    loop {
        let (path, items) = {
            let mut w = lock.lock().unwrap_or_else(|e| e.into_inner());
            loop {
                let now = Instant::now();
                if w.gone {
                    return;
                } else if w.paused {
                    w = wake.wait(w).unwrap_or_else(|e| e.into_inner());
                } else if now < w.due {
                    let wait = w.due - now;
                    w = wake.wait_timeout(w, wait).unwrap_or_else(|e| e.into_inner()).0;
                } else {
                    break;
                }
            }
            w.due = Instant::now() + CHECK_EVERY;
            let items = w.sign.is_some() && w.last_sign.elapsed() >= w.sign_every;
            if items {
                w.last_sign = Instant::now();
            }
            (w.path.clone(), items)
        };
        let mtime = fsutil::asked(&path, || std::fs::metadata(fsutil::exact(&path))).and_then(|m| m.modified()).ok();
        let items = items.then(|| {
            let from = Instant::now();
            let sign = folder_sign(&path);
            (sign, from.elapsed())
        });
        let changed = {
            let mut w = lock.lock().unwrap_or_else(|e| e.into_inner());
            if w.gone {
                return;
            }
            if let Some((_, took)) = items {
                w.sign_every = SIGN_EVERY.max(took * SIGN_TIMES);
            }
            // Compared with the folder as listed now (it may have been read
            // again meanwhile).
            !w.paused && (mtime != w.mtime || items.is_some_and(|(s, _)| s != w.sign))
        };
        if changed {
            if tx.send(Seen { path, mtime, items }).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    }
}

/// Whether the items of `path` are read again to see that one changed: a
/// folder of files, on a drive or shared (`\\server\share\...`); not This
/// PC, the Network, a server's shares (`\\server`) nor the top of WSL
/// (`\\wsl.localhost`, read as a server's).
fn signed(path: &Path) -> bool {
    !fsutil::is_this_pc(path) && !fsutil::is_network(path) && fsutil::unc_server(path).is_none()
}

/// What an item is like (name, size, time, attributes), for `items_sign`.
fn item_sign(e: &Entry) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (&e.path, e.is_dir, e.size, e.modified, e.hidden, e.system).hash(&mut h);
    h.finish()
}

/// What the items of a folder are like, to see that one changed: a file
/// written over where it is (an editor saving it) leaves the folder's time
/// as it was. The order of the items does not count.
fn items_sign(entries: &[Entry]) -> u64 {
    entries.iter().map(item_sign).fold(0, u64::wrapping_add)
}

/// `items_sign` of the items of `path` as `fsutil::read_dir` reads them,
/// without keeping them.
fn folder_sign(path: &Path) -> Option<u64> {
    let mut sign = 0u64;
    for entry in fsutil::items(path).ok()? {
        let Ok(md) = entry.metadata() else { continue };
        sign = sign.wrapping_add(item_sign(&Entry::from_metadata(path.join(entry.file_name()), &md)));
    }
    Some(sign)
}

/// Listings up to this many items are built while the frame waits.
const SMALL_LISTING: usize = 20_000;

/// How often the rows sorted by a count or the size are sorted again as
/// more folders are counted or sized.
const RECOUNT_EVERY: Duration = Duration::from_millis(300);

/// Folders a tab sorted by a count (the size) leaves waiting to be counted
/// (sized) at most (`FolderStats` lets go of the oldest of a long queue).
const ASK_AT_ONCE: usize = 1000;

/// How long the item chosen when the folder was read is kept in sight.
const FOLLOW_FOR: Duration = Duration::from_secs(2);

/// How far the folders listed were asked for their counts (sizes).
struct CountScan {
    /// What is asked for: the counts, or the sizes.
    measure: Measure,
    /// Sorted by the size off a local fixed drive: the folders are not
    /// sized (taken as "--", as empty) and not asked for.
    not_sized: bool,
    /// The items scanned (see `Tab::data_gen`).
    data_gen: u64,
    /// The counts (sizes) taken in so far (see `FolderStats::found`).
    seen: (u64, usize),
    /// The next item whose count known is taken in, and the next one asked
    /// for (a few at a time): (chunk, item), the chunk of the folder's items
    /// (0) or of what the walk found (1 on).
    take: (usize, usize),
    ask: (usize, usize),
    /// The folders taken in (listed), and `seen` when they were last all
    /// asked for again (some let go of by `FolderStats` are not counted).
    folders: usize,
    asked_again: Option<(u64, usize)>,
    /// The tree folders read when the children were taken in.
    children: usize,
    /// The counts before the items were replaced, kept until those of the
    /// folders listed are known again.
    before: crate::listing::Measures,
}

/// What was chosen below when the walk started over (see `reselect`).
struct Reselect {
    items: HashSet<PathBuf>,
    cursor: Option<PathBuf>,
    anchor: Option<PathBuf>,
    /// The selection (its size and `choice_sum`), cursor and anchor left
    /// last: changed by the user, the items are not chosen again.
    seen: (usize, u64, Option<PathBuf>, Option<PathBuf>),
    /// Once walked: the first rows where the cursor and anchor go back.
    gen: Option<u64>,
}

/// What to do once the rows include the items just loaded.
struct AfterLoad {
    /// The first rows built for this.
    gen: u64,
    /// The item to put the cursor on (and select).
    keep: Option<PathBuf>,
    select: bool,
    /// The item to rename.
    rename: Option<PathBuf>,
}

impl Tab {
    pub fn new(ctx: &egui::Context, path: PathBuf, view: ViewMode) -> Self {
        let (tree_tx, tree_rx) = channel();
        let mut t = Tab {
            id: next_id(),
            path,
            ctx: ctx.clone(),
            back: Vec::new(),
            forward: Vec::new(),
            crumb_tail: None,
            entries: Chunk::default(),
            rows: Vec::new(),
            counts: Counts::default(),
            dirty: true,
            grown: false,
            folder_counts: Default::default(),
            counts_gen: 0,
            counts_new: Vec::new(),
            recounted: false,
            counts_at: None,
            counts_scan: None,
            follow: None,
            check_shown: false,
            worker: crate::listing::Worker::new(ctx.clone()),
            gen: 0,
            building: false,
            data_gen: 0,
            asked_cursor: None,
            asked_anchor: None,
            after_load: None,
            last_list_opts: (false, false, false),
            sel: Selection::default(),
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
            next_walk: None,
            walk_again: false,
            reselect: None,
            error: None,
            loading: None,
            load_gen: 0,
            load_started: Instant::now(),
            dir_mtime: None,
            dir_sign: None,
            sign_every: SIGN_EVERY,
            last_sign: Instant::now(),
            mtime_rx: None,
            watched: None,
            expanded: HashSet::new(),
            children: HashMap::new(),
            tree_tx,
            tree_rx,
            scroll_to_cursor: false,
            select_after_load: None,
            rename_after_load: None,
            renaming: None,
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
        self.loading.is_some() || self.building || self.renewing() || self.walk.as_ref().is_some_and(|w| !w.done.load(Ordering::Relaxed))
    }

    /// Whether the rows have all that was read: nothing being read, walked
    /// or built, nor found by the walk and not taken yet (it is done once
    /// its last items are put by, before they are taken).
    pub fn settled(&self) -> bool {
        !self.is_loading() && !self.dirty && !self.grown && !self.recounted && self.walk.as_ref().is_none_or(|w| w.done.load(Ordering::Acquire) && w.results.lock().unwrap_or_else(|e| e.into_inner()).is_empty())
    }

    /// The walk is being made again behind the items found before.
    fn renewing(&self) -> bool {
        self.next_walk.is_some() || self.walk_again
    }

    pub fn reload(&mut self) {
        self.read_again(false);
    }

    /// Read again as from a place that does not answer: the reading goes on
    /// while what is returned is kept.
    #[cfg(test)]
    pub(crate) fn read_held(&mut self) -> Box<dyn std::any::Any> {
        let (tx, rx) = channel::<LoadResult>();
        self.load_gen += 1;
        self.loading = Some(rx);
        self.load_started = Instant::now();
        Box::new(tx)
    }

    /// With `keep_walk` (the folder changed, seen by the watch), the items
    /// found below stay in sight until walked again; otherwise (F5, after
    /// an operation) the walk starts over, so nothing gone stays listed.
    fn read_again(&mut self, keep_walk: bool) {
        self.read_folder();
        if self.subfolders {
            if keep_walk && self.walk.is_some() {
                self.renew_walk();
            } else {
                if self.select_after_load.is_some() || self.rename_after_load.is_some() {
                    // Another item is chosen once read.
                    self.reselect = None;
                } else if self.walk.is_some() {
                    self.keep_below();
                }
                self.start_walk();
            }
        }
    }

    /// Reads the folder's own items (and the tree folders expanded), off
    /// the UI thread; what the walk found stays as it is.
    fn read_folder(&mut self) {
        self.load_gen += 1;
        let gen = self.load_gen;
        let path = self.path.clone();
        let ctx = self.ctx.clone();
        let (tx, rx) = channel();
        self.loading = Some(rx);
        // Expanded tree folders are read again with the folder.
        let tree_asked: Vec<PathBuf> = self.expanded.iter().cloned().collect();
        // Reading the network again (F5) keeps what was found before:
        // devices do not turn up on every search.
        let found_before: Vec<Entry> = if fsutil::is_network(&path) { self.entries.iter().filter(|e| e.kind.is_some()).map(|e| (**e).clone()).collect() } else { Vec::new() };
        self.load_started = Instant::now();
        std::thread::spawn(move || {
            let read_from = Instant::now();
            let mtime = if fsutil::is_this_pc(&path) {
                None
            } else {
                fsutil::asked(&path, || std::fs::metadata(fsutil::exact(&path))).and_then(|m| m.modified()).ok()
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
                    let _ = tx2.send(LoadResult { gen, result: Ok(merged(so_far)), mtime: None, items: None, took: Duration::ZERO, partial: true, tree_asked: Vec::new(), children: Vec::new() });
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
            let took = read_from.elapsed();
            let items = match &result {
                Ok(v) if signed(&path) => Some(items_sign(v)),
                _ => None,
            };
            let children = tree_asked.iter().filter_map(|p| fsutil::read_dir(p).ok().map(|c| (p.clone(), c))).collect();
            let _ = tx.send(LoadResult { gen, result, mtime, items, took, partial: false, tree_asked, children });
            ctx.request_repaint();
        });
    }

    pub fn refresh(&mut self) {
        self.children.clear();
        self.reload();
    }

    /// With `rename`, `path` was made just now and is named next.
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
        self.sel.reset();
        self.entries = Chunk::default();
        self.data_gen += 1;
        self.rows.clear();
        self.counts = Counts::default();
        self.error = None;
        self.renaming = None;
        self.expanded.clear();
        self.children.clear();
        self.hidden_types.clear();
        self.walk = None;
        self.next_walk = None;
        self.walk_again = false;
        self.reselect = None;
        self.select_after_load = select;
        self.rename_after_load = None;
        self.dir_mtime = None;
        self.dir_sign = None;
        self.sign_every = SIGN_EVERY;
        // What is being asked of the folder left is not waited for.
        self.mtime_rx = None;
        self.watched = None;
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
        self.forward.clear();
        self.go(path, false, None);
    }

    /// Goes to `path` (as `navigate` does) and selects `item` in it.
    pub fn navigate_select(&mut self, path: PathBuf, item: PathBuf) {
        if path == self.path {
            self.reload_and_select(item, false);
            return;
        }
        if self.held(Nav::To(path.clone())) {
            return;
        }
        self.forward.clear();
        self.go(path, false, Some(item));
    }

    pub fn go_back(&mut self) {
        if self.back.is_empty() || self.held(Nav::Back) {
            return;
        }
        if let Some(p) = self.back.pop() {
            let left = self.path.clone();
            self.go(p, true, Some(left));
        }
    }

    pub fn go_forward(&mut self) {
        if self.forward.is_empty() || self.held(Nav::Forward) {
            return;
        }
        if let Some(p) = self.forward.pop() {
            let left = self.path.clone();
            self.go(p, false, Some(left));
        }
    }

    pub fn go_up(&mut self) {
        if fsutil::is_this_pc(&self.path) || self.held(Nav::Up) {
            return;
        }
        let parent = fsutil::parent_dir(&self.path);
        self.forward.clear();
        let left = self.path.clone();
        self.go(parent, false, Some(left));
    }

    /// Goes to `path`, the folder left put on `forward` (going back) or on
    /// `back`, and selects `select` there once read.
    fn go(&mut self, path: PathBuf, onto_forward: bool, select: Option<PathBuf>) {
        let old = std::mem::replace(&mut self.path, path.clone());
        if onto_forward {
            self.forward.push(old.clone());
        } else {
            self.back.push(old.clone());
        }
        self.update_tail(&old);
        self.change_path(path, select);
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
        self.reselect = None;
        if self.subfolders {
            self.start_walk();
        } else {
            self.walk = None;
            self.next_walk = None;
            self.walk_again = false;
            self.data_gen += 1;
        }
        self.dirty = true;
    }

    fn start_walk(&mut self) {
        self.walk = Some(self.spawn_walk());
        self.next_walk = None;
        self.walk_again = false;
        self.data_gen += 1;
    }

    /// Takes the items chosen below (and the cursor and anchor on one) out
    /// of the listing's choice until the walk started over finds them.
    fn keep_below(&mut self) {
        let path = self.path.clone();
        let below = |p: &Option<PathBuf>| p.clone().filter(|p| p.parent() != Some(path.as_path()));
        let (cursor, anchor) = (below(&self.cursor_path()), below(&self.anchor_path()));
        let items: HashSet<PathBuf> = self.sel.set.iter().filter(|p| p.parent() != Some(path.as_path())).cloned().collect();
        self.sel.set.retain(|p| !items.contains(p));
        if items.is_empty() && cursor.is_none() && anchor.is_none() {
            return;
        }
        let r = self.reselect.get_or_insert_with(|| Reselect { items: HashSet::new(), cursor: None, anchor: None, seen: Default::default(), gen: None });
        r.items.extend(items);
        r.cursor = cursor.or(r.cursor.take());
        r.anchor = anchor.or(r.anchor.take());
        r.gen = None;
        self.note_choice();
    }

    /// Tells selections apart without copying them (the order of a set
    /// does not count).
    fn choice_sum(&self) -> u64 {
        use std::hash::BuildHasher;
        let h = std::hash::BuildHasherDefault::<std::collections::hash_map::DefaultHasher>::default();
        self.sel.set.iter().fold(0u64, |s, p| s.wrapping_add(h.hash_one(p)))
    }

    /// Remembers the choice left, to notice the user changing it.
    fn note_choice(&mut self) {
        if self.reselect.is_some() {
            let seen = (self.sel.set.len(), self.choice_sum(), self.cursor_path(), self.anchor_path());
            if let Some(r) = &mut self.reselect {
                r.seen = seen;
            }
        }
    }

    /// Walks again, the items found before staying in sight until done (a
    /// folder that keeps changing would otherwise never be listed whole).
    fn renew_walk(&mut self) {
        let busy = self.next_walk.is_some() || self.walk.as_ref().is_some_and(|w| !w.done.load(Ordering::Relaxed));
        if busy {
            self.walk_again = true;
        } else {
            self.next_walk = Some(self.spawn_walk());
        }
    }

    fn spawn_walk(&self) -> Walk {
        let results = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new(AtomicBool::new(false));
        let cancel = Arc::new(AtomicBool::new(false));
        let (r, d, c) = (results.clone(), done.clone(), cancel.clone());
        let root = self.path.clone();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let mut last = Instant::now();
            let mut batch = Vec::new();
            for (path, e) in fsutil::walked_exactly(&root, |w| w.min_depth(2).follow_links(false)) {
                if c.load(Ordering::Relaxed) {
                    return;
                }
                if let Ok(md) = e.metadata() {
                    batch.push(Arc::new(Entry::from_metadata(path, &md)));
                }
                if last.elapsed() > Duration::from_millis(200) {
                    r.lock().unwrap_or_else(|e| e.into_inner()).append(&mut batch);
                    ctx.request_repaint();
                    last = Instant::now();
                }
            }
            r.lock().unwrap_or_else(|e| e.into_inner()).append(&mut batch);
            d.store(true, Ordering::Release);
            ctx.request_repaint();
        });
        Walk {
            results,
            done,
            cancel,
            found: Vec::new(),
        }
    }

    /// The walk made again replaces the one in sight once done.
    fn take_next_walk(&mut self) {
        if self.next_walk.as_ref().is_some_and(|n| n.done.load(Ordering::Acquire)) {
            let mut n = self.next_walk.take().unwrap();
            let batch = std::mem::take(&mut *n.results.lock().unwrap_or_else(|e| e.into_inner()));
            n.found = vec![Arc::new(batch)];
            if !self.sel.set.is_empty() {
                let found: HashSet<&PathBuf> = n.found.iter().flat_map(|c| c.iter()).map(|e| &e.path).collect();
                let existing: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
                let children_paths: HashSet<&PathBuf> = self.children.values().flatten().map(|e| &e.path).collect();
                self.sel.set.retain(|p| existing.contains(p) || found.contains(p) || children_paths.contains(p));
            }
            self.walk = Some(n);
            self.data_gen += 1;
            self.dirty = true;
        }
        if self.walk_again && self.next_walk.is_none() && self.walk.as_ref().is_some_and(|w| w.done.load(Ordering::Relaxed)) {
            self.walk_again = false;
            self.next_walk = Some(self.spawn_walk());
        }
    }

    /// Integrates background results; `watch` enables change detection.
    /// `stats` gives the counts of the folders (to sort by them).
    pub fn poll(&mut self, opts: &ListOptions, watch: bool, mut stats: Option<&mut crate::folder_stats::FolderStats>) {
        // Chosen otherwise meanwhile: what was chosen below is not again.
        if self.reselect.as_ref().is_some_and(|r| r.seen.0 != self.sel.set.len() || r.seen.2 != self.cursor_path() || r.seen.3 != self.anchor_path() || r.seen.1 != self.choice_sum()) {
            self.reselect = None;
        }
        // Items a copy or move works on cannot stay chosen.
        if !self.sel.set.is_empty() {
            self.sel.set.retain(|p| crate::ops::busy_of(p).is_none());
        }
        while let Some(rx) = &self.loading {
            match rx.try_recv() {
                Ok(res) => {
                    if !res.partial {
                        self.loading = None;
                    }
                    if res.gen == self.load_gen {
                        self.apply_load(res, opts, stats.as_deref_mut());
                    }
                }
                Err(TryRecvError::Disconnected) => self.loading = None,
                Err(TryRecvError::Empty) => break,
            }
        }
        // What the walk found so far joins the listing.
        if let Some(w) = &mut self.walk {
            let done = w.done.load(Ordering::Acquire);
            let batch = std::mem::take(&mut *w.results.lock().unwrap_or_else(|e| e.into_inner()));
            if !batch.is_empty() {
                w.found.push(Arc::new(batch));
                self.grown = true;
            }
            if let Some(r) = self.reselect.as_mut().filter(|r| done && r.gen.is_none()) {
                let found: HashSet<&PathBuf> = w.found.iter().flat_map(|c| c.iter()).map(|e| &e.path).collect();
                let before = self.sel.set.len();
                self.sel.set.extend(r.items.drain().filter(|p| found.contains(p)));
                // Those filtered out or hidden meanwhile are let go again.
                if self.sel.set.len() != before {
                    self.dirty = true;
                }
                if r.cursor.is_some() || r.anchor.is_some() {
                    r.gen = Some(self.gen + 1);
                    self.dirty = true;
                } else {
                    self.reselect = None;
                }
            }
        }
        self.take_next_walk();
        // Asked off the UI thread (a drive that does not answer would stall
        // it), and again only once answered (see `watch_folder`). The
        // folder's time changes as items come and go; the items are read too
        // (less often when that takes long) to see one written over where it
        // is. Only that changed (a file written over), the items below are not
        // walked again: a log written all the time would keep the walk going.
        let mut seen = None;
        let mut gone = false;
        if let Some(rx) = &self.mtime_rx {
            loop {
                match rx.try_recv() {
                    Ok(s) => seen = Some(s),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        gone = true;
                        break;
                    }
                }
            }
        }
        if gone {
            // The thread asking is gone: another one is started.
            self.mtime_rx = None;
            self.watched = None;
        }
        if let Some(seen) = seen.filter(|s| s.path == self.path) {
            if let Some((_, took)) = seen.items {
                self.sign_every = SIGN_EVERY.max(took * SIGN_TIMES);
            }
            if self.loading.is_none() && self.renaming.is_none() {
                if seen.mtime != self.dir_mtime {
                    self.read_again(true);
                } else if seen.items.is_some_and(|(s, _)| s != self.dir_sign) {
                    self.read_folder();
                }
            }
        }
        self.tell_watch(watch);
        while let Ok(t) = self.tree_rx.try_recv() {
            if self.expanded.contains(&t.top) {
                self.children.extend(t.read);
                self.expanded.extend(t.expand);
                self.dirty = true;
            }
        }
        let lo = (opts.show_hidden, opts.show_system, opts.folder_sizes);
        if lo != self.last_list_opts {
            self.last_list_opts = lo;
            self.dirty = true;
        }
        if let Some(s) = stats {
            self.take_counts(s, opts);
        }
        // More counted: sorted again, at most every `RECOUNT_EVERY`.
        let recount = self.recounted
            && !self.building
            && match self.counts_at.map(|at| at.elapsed()) {
                Some(gone) if gone < RECOUNT_EVERY => {
                    self.ctx.request_repaint_after(crate::repaint::once_due(RECOUNT_EVERY - gone));
                    false
                }
                _ => true,
            };
        // A change asks for new rows at once (those being built for the
        // old state are dropped); more found by the walk or counted waits
        // for the rows being built, or they would never be finished.
        if self.dirty || (self.grown && !self.building) || recount {
            self.rebuild(opts);
        } else {
            self.take_built(Duration::ZERO);
        }
        self.note_choice();
    }

    /// With `watch` (the tab is shown), has the folder watched and tells
    /// the watch what is listed: a thread asks the folder every
    /// `CHECK_EVERY` and sends only what changed (see `watch_folder`), so
    /// the app draws nothing while it stays as it is. Not shown, the watch
    /// waits (the same thread, a share that does not answer keeping it
    /// for a while), and asks at once once shown again. This PC is not
    /// watched.
    fn tell_watch(&mut self, watch: bool) {
        if fsutil::is_this_pc(&self.path) {
            self.watched = None;
            self.mtime_rx = None;
            return;
        }
        let told = (self.dir_mtime, self.dir_sign, self.last_sign, self.sign_every);
        let paused = !watch || self.loading.is_some() || self.renaming.is_some();
        if let Some(Watch(shared)) = &self.watched {
            let (lock, wake) = &**shared;
            let mut w = lock.lock().unwrap_or_else(|e| e.into_inner());
            if w.told != told {
                w.told = told;
                (w.mtime, w.sign, w.last_sign, w.sign_every) = told;
            }
            if w.hidden && watch {
                w.due = Instant::now();
            }
            w.hidden = !watch;
            if w.paused != paused {
                w.paused = paused;
                wake.notify_all();
            }
            return;
        }
        // Watched once first shown.
        if !watch {
            return;
        }
        let (mtime, sign, last_sign, sign_every) = told;
        let watched = Watched { path: self.path.clone(), mtime, sign, sign_every, last_sign, paused, hidden: false, due: Instant::now(), gone: false, told };
        let shared = Arc::new((Mutex::new(watched), Condvar::new()));
        let (tx, rx) = channel();
        let (thread, ctx) = (shared.clone(), self.ctx.clone());
        std::thread::spawn(move || watch_folder(thread, tx, ctx));
        self.mtime_rx = Some(rx);
        self.watched = Some(Watch(shared));
    }

    /// Sorted by a count (or the size, the folders sized): takes in the
    /// counts (sizes) of the folders listed, and asks `stats` for those not
    /// counted yet, a few at a time (see `ASK_AT_ONCE`). Only what is new
    /// is looked at: the folders counted since (`FolderStats::found_since`),
    /// the items found since, and all of them only when they are replaced
    /// or the counts forgotten. The counts known are taken in whatever
    /// waits to be counted. Those taken in are added to the rows when they
    /// are next asked for (see `poll`); a count forgotten stays until
    /// counted again.
    fn take_counts(&mut self, stats: &mut crate::folder_stats::FolderStats, opts: &ListOptions) {
        let measure = match self.sort {
            SortKey::Folders | SortKey::Files => Some(Measure::Counts),
            SortKey::Size if opts.folder_sizes => Some(Measure::Size),
            _ => None,
        };
        // Sorted otherwise, or by the other measure: what is known is not
        // sorted by any longer.
        if self.counts_scan.as_ref().is_some_and(|s| Some(s.measure) != measure) {
            self.counts_scan = None;
            self.folder_counts = Default::default();
            self.counts_gen += 1;
            self.counts_new.clear();
            self.recounted = false;
            self.follow = None;
        }
        let Some(measure) = measure else { return };
        let mut scan = match self.counts_scan.take() {
            Some(s) if s.data_gen == self.data_gen => s,
            old => {
                // The items replaced: the counts known so far stay until
                // those of the items now are known (even replaced again
                // before that, as a folder read in parts is).
                let mut before = std::mem::take(&mut self.folder_counts);
                if let Some(o) = old.filter(|o| !o.before.is_empty()) {
                    let mut all = (*o.before).clone();
                    all.extend(before.iter().map(|(p, c)| (p.clone(), *c)));
                    all.extend(self.counts_new.drain(..));
                    before = Arc::new(all);
                } else if !self.counts_new.is_empty() {
                    Arc::make_mut(&mut before).extend(self.counts_new.drain(..));
                }
                self.counts_gen += 1;
                let not_sized = measure == Measure::Size && !crate::folder_stats::local_fixed(&self.path);
                CountScan { measure, not_sized, data_gen: self.data_gen, seen: stats.found(), take: (0, 0), ask: (0, 0), folders: 0, asked_again: None, children: usize::MAX, before }
            }
        };
        match stats.found_since(scan.seen) {
            Some(new) => {
                for (p, c) in new {
                    if c.measure() == measure && self.listed_folder(p) {
                        self.note_count(p, *c);
                    }
                }
            }
            // Forgotten, or too many since: each folder asked for again.
            None => {
                scan.take = (0, 0);
                scan.ask = (0, 0);
                scan.folders = 0;
                scan.children = usize::MAX;
            }
        }
        scan.seen = stats.found();
        let chunks: Vec<Chunk> = std::iter::once(self.entries.clone()).chain(self.walk.iter().flat_map(|w| w.found.iter().cloned())).collect();
        // Known (counted, or before): taken in, all of them.
        while let Some(chunk) = chunks.get(scan.take.0) {
            for e in &chunk[scan.take.1.min(chunk.len())..] {
                if e.is_dir && e.drive.is_none() {
                    scan.folders += 1;
                    let known = if scan.not_sized { Some(Found::Size(None)) } else { stats.known_as(&e.path, measure).or_else(|| scan.before.get(&e.path).copied()) };
                    if let Some(c) = known {
                        self.note_count(&e.path, c);
                    }
                }
            }
            scan.take = (scan.take.0 + 1, 0);
        }
        scan.take = (chunks.len() - 1, chunks.last().map_or(0, |c| c.len()));
        // Not counted yet: asked for while few wait.
        let mut room = if scan.not_sized { 0 } else { ASK_AT_ONCE.saturating_sub(stats.waiting(measure)) };
        while let Some(chunk) = chunks.get(scan.ask.0).filter(|_| room > 0) {
            while room > 0 && scan.ask.1 < chunk.len() {
                let e = &chunk[scan.ask.1];
                scan.ask.1 += 1;
                if e.is_dir && e.drive.is_none() && stats.ask(&e.path, measure) {
                    room -= 1;
                }
            }
            if scan.ask.1 >= chunk.len() && scan.ask.0 + 1 < chunks.len() {
                scan.ask = (scan.ask.0 + 1, 0);
            } else if scan.ask.1 >= chunk.len() {
                break;
            }
        }
        // All asked for and none waits, yet some are not counted (let go of
        // from a long queue): asked for again, once for each count come.
        let asked_all = scan.ask.0 + 1 >= chunks.len() && chunks.last().is_some_and(|c| scan.ask.1 >= c.len());
        if asked_all && !scan.not_sized && room == ASK_AT_ONCE && self.counts_new.is_empty() && self.folder_counts.len() < scan.folders && scan.asked_again != Some(scan.seen) {
            scan.asked_again = Some(scan.seen);
            scan.ask = (0, 0);
            self.ctx.request_repaint();
        }
        if scan.children != self.children.len() {
            scan.children = self.children.len();
            let kids: Vec<PathBuf> = self.children.values().flatten().filter(|e| e.is_dir && e.drive.is_none()).map(|e| e.path.clone()).collect();
            for p in kids {
                if scan.not_sized {
                    self.note_count(&p, Found::Size(None));
                    continue;
                }
                if let Some(c) = stats.known_as(&p, measure).or_else(|| scan.before.get(&p).copied()) {
                    self.note_count(&p, c);
                }
                stats.ask(&p, measure);
            }
        }
        // Everything listed taken in: what was before is no longer needed.
        let walking = self.walk.as_ref().is_some_and(|w| !w.done.load(Ordering::Acquire));
        if !walking && self.loading.is_none() && !scan.before.is_empty() {
            scan.before = Default::default();
        }
        self.counts_scan = Some(scan);
    }

    /// A folder whose counts the listing sorts by: in the folder (anywhere
    /// below it with the subfolders), or in a tree folder read.
    fn listed_folder(&self, p: &Path) -> bool {
        if fsutil::is_this_pc(&self.path) {
            return false;
        }
        match p.parent() {
            _ if self.walk.is_some() => p.starts_with(&self.path) && p != self.path,
            Some(q) => q == self.path || self.children.contains_key(q),
            None => false,
        }
    }

    /// The listing was scrolled by hand (the wheel, the scroll bar, ...):
    /// the item chosen when the folder was read is no longer kept in sight.
    pub fn scrolled_by_hand(&mut self) {
        self.follow = None;
    }

    fn note_count(&mut self, path: &Path, c: Found) {
        if self.folder_counts.get(path) != Some(&c) {
            self.counts_new.push((path.to_path_buf(), c));
            self.recounted = true;
        }
    }
    fn apply_load(&mut self, res: LoadResult, opts: &ListOptions, stats: Option<&mut crate::folder_stats::FolderStats>) {
        self.dir_mtime = res.mtime;
        self.dir_sign = res.items;
        self.sign_every = SIGN_EVERY.max(res.took * SIGN_TIMES);
        self.last_sign = Instant::now();
        match res.result {
            Ok(entries) => {
                self.error = None;
                self.entries = Arc::new(entries.into_iter().map(Arc::new).collect());
            }
            Err(e) => {
                self.error = Some(e);
                self.entries = Chunk::default();
            }
        }
        self.data_gen += 1;
        // Expanded tree folders, read again with the folder (those
        // expanded meanwhile keep what they have).
        if !res.partial {
            let asked: HashSet<&PathBuf> = res.tree_asked.iter().collect();
            self.children.retain(|p, _| !asked.contains(p));
            self.children.extend(res.children);
        }
        let (keep, select) = match self.select_after_load.take() {
            Some(p) => (Some(p), true),
            None => (self.cursor_path(), false),
        };
        let existing: HashSet<&PathBuf> = self.entries.iter().map(|e| &e.path).collect();
        let children_paths: HashSet<&PathBuf> =
            self.children.values().flatten().map(|e| &e.path).collect();
        // Items below are known from the walk made again (`take_next_walk`),
        // or from the walk in sight when it was done before the folder was
        // read (walked again, or started over by F5).
        let below = self.renewing();
        let unknown: HashSet<&PathBuf> = if below {
            HashSet::new()
        } else {
            self.sel.set.iter().filter(|p| p.parent() != Some(self.path.as_path()) && !existing.contains(p) && !children_paths.contains(p)).collect()
        };
        let walked: HashSet<PathBuf> = match &self.walk {
            Some(w) if !unknown.is_empty() => w.found.iter().flat_map(|c| c.iter()).map(|e| &e.path).filter(|p| unknown.contains(p)).cloned().collect(),
            _ => HashSet::new(),
        };
        self.sel.set.retain(|p| {
            existing.contains(p) || children_paths.contains(p) || walked.contains(p) || (below && p.parent() != Some(self.path.as_path()))
        });
        // Taken care of by the first rows built with the items loaded.
        self.after_load = Some(AfterLoad { gen: self.gen + 1, keep, select, rename: self.rename_after_load.take() });
        self.check_shown = true;
        // Sorted by the counts known from the first rows.
        if let Some(s) = stats {
            self.take_counts(s, opts);
        }
        self.rebuild(opts);
    }

    /// Asks for the rows to be built again. Small listings are waited for
    /// (shown in the same frame); large ones come in a later frame.
    fn rebuild(&mut self, opts: &ListOptions) {
        self.gen += 1;
        let mut chunks = vec![self.entries.clone()];
        if let Some(w) = &self.walk {
            chunks.extend(w.found.iter().cloned());
        }
        let size: usize = chunks.iter().map(|c| c.len()).sum();
        let tree = (self.view == ViewMode::Tree).then(|| crate::listing::Tree {
            expanded: self.expanded.clone(),
            children: self.children.iter().map(|(k, v)| (k.clone(), v.iter().cloned().map(Arc::new).collect())).collect(),
        });
        self.asked_cursor = self.cursor_path();
        self.asked_anchor = self.anchor_path();
        if !self.counts_new.is_empty() {
            Arc::make_mut(&mut self.folder_counts).extend(self.counts_new.drain(..));
            self.counts_gen += 1;
        }
        if self.recounted {
            self.recounted = false;
            self.counts_at = Some(Instant::now());
        }
        let after = self.after_load.as_ref();
        self.worker.send(crate::listing::Request {
            gen: self.gen,
            data_gen: self.data_gen,
            chunks,
            query: self.filter.trim().to_lowercase(),
            order: crate::listing::Order { key: self.sort, ascending: self.ascending, folders: self.folder_order, folder_sizes: opts.folder_sizes },
            counts: self.folder_counts.clone(),
            counts_gen: self.counts_gen,
            show: crate::listing::Show {
                hidden: opts.show_hidden,
                system: opts.show_system,
                hidden_types: self.hidden_types.clone(),
                hide_dirs: self.hide_dirs,
                hide_files: self.hide_files,
            },
            tree,
            find: vec![
                self.asked_cursor.clone(),
                after.and_then(|a| a.keep.clone()),
                after.and_then(|a| a.rename.clone()),
                self.asked_anchor.clone(),
            ],
        });
        self.building = true;
        self.check_shown |= self.dirty;
        self.dirty = false;
        self.grown = false;
        let wait = if size < SMALL_LISTING { Duration::from_millis(500) } else { Duration::ZERO };
        self.take_built(wait);
    }

    /// Shows the rows built last, when they are for the state asked last.
    fn take_built(&mut self, wait: Duration) {
        if !self.building {
            return;
        }
        let Some(b) = self.worker.take(self.gen, wait) else { return };
        if b.gen != self.gen {
            return;
        }
        self.building = false;
        let cur = self.cursor_path();
        let anchor = self.anchor_path();
        let old = std::mem::replace(&mut self.rows, b.rows);
        // Freeing millions of rows takes a while too.
        if old.len() > SMALL_LISTING {
            std::thread::spawn(move || drop(old));
        }
        self.counts = b.counts;
        // The rows of the cursor and the anchor, found once for the rows.
        let cursor = if cur == self.asked_cursor { b.found[0] } else { cur.and_then(|p| self.index_of(&p)) };
        let anchor = if anchor == self.asked_anchor { b.found[3] } else { anchor.and_then(|p| self.index_of(&p)) };
        self.sel.set_cursor(&self.rows, cursor);
        self.sel.set_anchor(&self.rows, anchor);
        let query = !self.filter.trim().is_empty();
        if self.cursor().is_none() && !query && !self.rows.is_empty() {
            self.sel.set_cursor(&self.rows, Some(0));
        }
        if self.after_load.as_ref().is_some_and(|a| b.gen >= a.gen) {
            let a = self.after_load.take().unwrap();
            if a.select || a.rename.is_some() {
                self.reselect = None;
            }
            // Only to choose an item: read again, the cursor and the anchor
            // are already back on their own items (`found[0]`, `found[3]`).
            if let (true, Some(k), Some(i)) = (a.select, a.keep, b.found[1]) {
                self.move_cursor_and_anchor(i);
                if self.counts_scan.is_some() {
                    self.follow = Some((k.clone(), Instant::now()));
                }
                self.sel.set = HashSet::from([k]);
                self.scroll_to_cursor = true;
            }
            if let (Some(r), Some(i)) = (a.rename, b.found[2]) {
                self.move_cursor_and_anchor(i);
                self.sel.set = HashSet::from([r.clone()]);
                self.scroll_to_cursor = true;
                self.renaming = Some(Rename {
                    text: fsutil::display_name(&r),
                    path: r,
                    focus: crate::widgets::FieldFocus::Give,
                });
            }
        }
        // Sorted again as folders are counted: the item chosen when the
        // folder was read stays in sight, until chosen otherwise.
        if let Some((p, at)) = &self.follow {
            if at.elapsed() > FOLLOW_FOR || self.cursor_path().as_ref() != Some(p) {
                self.follow = None;
            } else {
                self.scroll_to_cursor = true;
            }
        }
        // Walked again: the cursor and anchor go back on their items.
        if self.reselect.as_ref().is_some_and(|r| r.gen.is_some_and(|g| b.gen >= g)) {
            let r = self.reselect.take().unwrap();
            // The anchor left in the folder stays there (`found[3]`).
            if let Some(i) = r.cursor.and_then(|p| self.index_of(&p)) {
                self.set_cursor(i);
                self.scroll_to_cursor = true;
            }
            if let Some(i) = r.anchor.and_then(|p| self.index_of(&p)) {
                self.sel.set_anchor(&self.rows, Some(i));
            }
        }
        // Filtered with the cursor on no match: the first match is chosen
        // instead; not while the walk started over is to find the items
        // chosen below (the folder read before or after it is done, or the
        // walk having found some of the matches only, comes to the same).
        if query && !self.rows.is_empty() && self.cursor().is_none() && self.reselect.is_none() {
            self.move_cursor_and_anchor(0);
            self.sel.set = HashSet::from([self.rows[0].e.path.clone()]);
            self.scroll_to_cursor = true;
        }
        // Out of sight, out of the choice; not while the rows wait for
        // more (found by the walk, or changed since they were asked for).
        if self.check_shown && !self.dirty && !self.grown {
            self.check_shown = false;
            self.sel.keep_shown(&self.rows);
        }
    }

    pub fn index_of(&self, p: &Path) -> Option<usize> {
        self.rows.iter().position(|r| r.e.path == p)
    }

    /// The cursor's row.
    pub fn cursor(&self) -> Option<usize> {
        self.sel.cursor_row()
    }

    /// Puts the cursor on row `i`, leaving the selection and the anchor.
    pub fn set_cursor(&mut self, i: usize) {
        self.sel.set_cursor(&self.rows, Some(i));
    }

    fn anchor_path(&self) -> Option<PathBuf> {
        self.sel.anchor_path().map(Path::to_path_buf)
    }

    /// The cursor's item, busy or not: where the cursor stays when the
    /// rows are built again. What may be worked on is `cursor_entry`.
    pub fn cursor_path(&self) -> Option<PathBuf> {
        self.sel.cursor_path().map(Path::to_path_buf)
    }

    /// The names of the items read in its folder (shown or not), asking
    /// nothing of the file system: `None` until its folder is read (being
    /// read, or it could not be), when they are not all known.
    pub fn listed_names(&self) -> Option<HashSet<std::ffi::OsString>> {
        if self.is_loading() || self.error.is_some() {
            return None;
        }
        Some(self.entries.iter().filter(|e| e.path.parent() == Some(self.path.as_path())).filter_map(|e| e.path.file_name().map(|n| n.to_os_string())).collect())
    }

    pub fn cursor_entry(&self) -> Option<&Entry> {
        self.cursor().and_then(|c| self.rows.get(c)).map(|r| &*r.e).filter(|e| crate::ops::busy_of(&e.path).is_none())
    }

    pub fn selected_entries(&self) -> Vec<&Entry> {
        // Items a copy or move is working on take no other operation.
        self.rows
            .iter()
            .map(|r| &*r.e)
            .filter(|e| self.sel.set.contains(&e.path) && crate::ops::busy_of(&e.path).is_none())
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
        self.sel.set = self.rows.iter().map(|r| r.e.path.clone()).filter(|p| crate::ops::busy_of(p).is_none()).collect();
    }

    pub fn clear_selection(&mut self) {
        self.sel.set.clear();
    }

    pub fn toggle_cursor_selection(&mut self) {
        // Items a copy or move works on cannot be chosen.
        if let Some(p) = self.cursor_entry().map(|e| e.path.clone()) {
            if !self.sel.set.remove(&p) {
                self.sel.set.insert(p);
            }
        }
    }

    pub fn click(&mut self, i: usize, ctrl: bool, shift: bool) {
        let Some(row) = self.rows.get(i) else { return };
        let path = row.e.path.clone();
        if ctrl {
            if !self.sel.set.remove(&path) {
                self.sel.set.insert(path);
            }
            self.sel.set_anchor(&self.rows, Some(i));
        } else if shift {
            let a = self.shift_from().unwrap_or(i);
            self.sel.select_range(&self.rows, a, i);
        } else {
            self.sel.set = HashSet::from([path]);
            self.sel.set_anchor(&self.rows, Some(i));
        }
        self.set_cursor(i);
    }

    pub fn toggle_check(&mut self, i: usize) {
        let Some(row) = self.rows.get(i) else { return };
        let path = row.e.path.clone();
        if !self.sel.set.remove(&path) {
            self.sel.set.insert(path);
        }
        self.move_cursor_and_anchor(i);
    }

    /// Moves the cursor to row `i` and makes it where Shift chooses from.
    pub fn move_cursor_and_anchor(&mut self, i: usize) {
        self.sel.set_cursor(&self.rows, Some(i));
        self.sel.set_anchor(&self.rows, Some(i));
    }

    /// The row Shift chooses from: the anchor, else the cursor.
    fn shift_from(&self) -> Option<usize> {
        self.sel.anchor_row().or(self.cursor())
    }

    pub fn move_cursor(&mut self, target: isize, extend: bool) {
        let n = self.rows.len();
        if n == 0 {
            return;
        }
        let new = target.clamp(0, n as isize - 1) as usize;
        if extend {
            let a = self.shift_from().unwrap_or(new);
            self.sel.set_anchor(&self.rows, Some(a));
            self.sel.select_range(&self.rows, a, new);
        } else {
            self.sel.set = HashSet::from([self.rows[new].e.path.clone()]);
            self.sel.set_anchor(&self.rows, Some(new));
        }
        self.set_cursor(new);
        self.scroll_to_cursor = true;
    }

    pub fn start_rename(&mut self) {
        let Some(p) = self.targets().first().cloned() else { return };
        if fsutil::is_this_pc(&self.path) {
            return;
        }
        if let Some(i) = self.index_of(&p) {
            self.set_cursor(i);
            self.scroll_to_cursor = true;
        }
        self.renaming = Some(Rename {
            text: fsutil::display_name(&p),
            path: p,
            focus: crate::widgets::FieldFocus::Give,
        });
    }

    // -- tree

    pub fn is_expanded(&self, p: &Path) -> bool {
        self.expanded.contains(p)
    }

    /// The folder's items are read off the UI thread and shown once read.
    pub fn expand(&mut self, p: &Path, recursive: bool) {
        let known = self.expanded.contains(p);
        self.expanded.insert(p.to_path_buf());
        self.dirty = true;
        if known && !recursive {
            return;
        }
        let (top, tx, ctx) = (p.to_path_buf(), self.tree_tx.clone(), self.ctx.clone());
        std::thread::spawn(move || {
            let mut t = TreeRead { top, expand: Vec::new(), read: Vec::new() };
            if let Ok(kids) = fsutil::read_dir(&t.top) {
                if recursive {
                    t.expand = kids.iter().filter(|e| e.is_dir).map(|e| e.path.clone()).take(200).collect();
                }
                t.read.push((t.top.clone(), kids));
                for d in &t.expand {
                    if let Ok(k) = fsutil::read_dir(d) {
                        t.read.push((d.clone(), k));
                    }
                }
            }
            let _ = tx.send(t);
            ctx.request_repaint();
        });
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
    Query::new(query).matches(name)
}

/// Filter text (lower case) made ready once for matching many names.
pub struct Query {
    chars: Vec<char>,
    wild: Option<fsutil::Matcher>,
}

impl Query {
    pub fn new(query: &str) -> Self {
        let wild = (query.contains('*') || query.contains('?')).then(|| fsutil::Matcher::new(query));
        Query { chars: query.chars().collect(), wild }
    }

    /// The character ranges of `name` that match, or `None`.
    pub fn matches(&self, name: &str) -> Option<Vec<(usize, usize)>> {
        if let Some(m) = &self.wild {
            return m.matches(name).then(Vec::new);
        }
        let q = &self.chars;
        if q.is_empty() {
            return Some(Vec::new());
        }
        // Most names do not match: whether the characters are in them, in
        // order, is seen first without allocating (a name with the text in
        // one piece has them too).
        let mut wanted = q.iter();
        let mut want = wanted.next();
        for c in name.chars().flat_map(|c| c.to_lowercase().next()) {
            if want == Some(&c) {
                want = wanted.next();
            }
        }
        if want.is_some() {
            return None;
        }
        let n: Vec<char> = name.chars().flat_map(|c| c.to_lowercase().next()).collect();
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
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drops_move_within_a_volume_and_copy_across_unless_a_key_says_otherwise() {
        let (ctx, none) = (egui::Context::default(), egui::Modifiers::NONE);
        let file = [PathBuf::from(r"C:\Users\a\Downloads\x.json")];
        assert_eq!(drop_op(&ctx, &file, Path::new(r"E:\Projects"), none), DropOp::Copy, "another drive");
        assert_eq!(drop_op(&ctx, &file, Path::new(r"E:\Projects"), egui::Modifiers::SHIFT), DropOp::Move);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"E:\Projects"), egui::Modifiers::CTRL | egui::Modifiers::SHIFT), DropOp::Link);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"C:\Users\a"), none), DropOp::Move);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"C:\Users\a\Downloads"), none), DropOp::Nothing, "its own folder");
        assert_eq!(drop_op(&ctx, &file, Path::new(r"C:\Users\a\Downloads"), egui::Modifiers::CTRL), DropOp::Copy);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"E:\Projects"), egui::Modifiers::CTRL), DropOp::Copy);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"E:\Projects"), egui::Modifiers::ALT), DropOp::Link);
        assert_eq!(drop_op(&ctx, &file, Path::new(r"C:\Users\a\Downloads"), egui::Modifiers::SHIFT), DropOp::Nothing);
    }

    #[test]
    fn drops_of_items_from_several_folders_look_at_all_of_them() {
        let (ctx, none) = (egui::Context::default(), egui::Modifiers::NONE);
        let mixed = [PathBuf::from(r"C:\x\aaa"), PathBuf::from(r"C:\x\sub\b.txt")];
        assert_eq!(drop_op(&ctx, &mixed, Path::new(r"C:\x"), none), DropOp::Move, "b.txt is not there yet");
        assert_eq!(drop_op(&ctx, &mixed, Path::new(r"C:\x"), egui::Modifiers::SHIFT), DropOp::Move);
        assert_eq!(drop_op(&ctx, &mixed, Path::new(r"C:\x\sub"), none), DropOp::Move);
        let together = [PathBuf::from(r"C:\x\aaa"), PathBuf::from(r"c:\x\b.txt")];
        assert_eq!(drop_op(&ctx, &together, Path::new(r"C:\x"), none), DropOp::Nothing, "all already there");
        // Spelled in another case, the folder may be another one: the file
        // system says when they are dropped.
        let other_case = vec![PathBuf::from(r"C:\x\aaa"), PathBuf::from(r"C:\X\b.txt")];
        assert_eq!(drop_op(&ctx, &other_case, Path::new(r"C:\x"), none), DropOp::Move);
        assert!(drop_sources(other_case, Path::new(r"C:\x"), none).is_empty(), "C:\\ does not tell case apart");
        let drives = [PathBuf::from(r"C:\x\a.txt"), PathBuf::from(r"E:\y\b.txt")];
        assert_eq!(drop_op(&ctx, &drives, Path::new(r"C:\z"), none), DropOp::Copy, "b.txt is on another drive");
        assert_eq!(drop_op(&ctx, &drives, Path::new(r"C:\z"), egui::Modifiers::SHIFT), DropOp::Move);
        let into_one = vec![PathBuf::from(r"C:\x\aaa"), PathBuf::from(r"E:\y\b.txt")];
        assert_eq!(drop_op(&ctx, &into_one, Path::new(r"C:\x"), none), DropOp::Copy);
        assert_eq!(drop_sources(into_one.clone(), Path::new(r"C:\x"), none), [PathBuf::from(r"E:\y\b.txt")], "aaa is not duplicated");
        assert_eq!(drop_sources(mixed.to_vec(), Path::new(r"C:\x"), none), [PathBuf::from(r"C:\x\sub\b.txt")]);
        assert_eq!(drop_sources(into_one.clone(), Path::new(r"C:\x"), egui::Modifiers::CTRL), into_one, "Ctrl duplicates");
    }

    /// What a drag shows every frame does not wait for a share that does
    /// not answer (#474): its volume is found out on a thread of its own,
    /// from its root until then.
    #[test]
    fn what_a_drop_does_is_told_without_waiting_for_the_volume() {
        let (ctx, none) = (egui::Context::default(), egui::Modifiers::NONE);
        let dir = TestFolder(std::env::temp_dir().join(format!("filer_drop_volume_{}", std::process::id())));
        std::fs::create_dir_all(dir.join("dest")).unwrap();
        let (dest, file) = (dir.join("dest"), [dir.join("a.txt")]);
        crate::fsutil::HELD_PATHS.lock().unwrap().push(dest.clone());
        let held = dest.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_secs(1));
            crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| *p != held);
        });
        let start = Instant::now();
        for _ in 0..3 {
            assert_eq!(drop_op(&ctx, &file, &dest, none), DropOp::Move, "the same drive");
        }
        assert!(start.elapsed() < Duration::from_millis(500), "waited {:?}", start.elapsed());
        assert_eq!(drop_op(&egui::Context::default(), &file, Path::new(r"\\server\share\x"), none), DropOp::Copy, "another volume, by its root");
        assert!(start.elapsed() < Duration::from_millis(500), "waited {:?}", start.elapsed());
        // The item's volume found out first (it is not held), the frame it
        // asks for drawn.
        while start.elapsed() < Duration::from_secs(5) && known_volume(&file[0]).is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        let item_found = Instant::now();
        while !ctx.has_requested_repaint() && item_found.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(10));
        }
        draw_asked(&ctx);
        let asked_before = ctx.has_requested_repaint();
        release.join().unwrap();
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) && known_volume(&dest).is_none() {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(known_volume(&dest), Some(crate::platform::volume_of(&dest)), "found out meanwhile");
        // Drawn again once found out, with nothing else coming in (the
        // pointer still over where it drops).
        let found = Instant::now();
        while !ctx.has_requested_repaint() && found.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!((asked_before, ctx.has_requested_repaint()), (false, true), "a frame asked for once the volume is found out");
        assert_eq!(drop_op(&ctx, &file, &dest, none), DropOp::Move);
    }

    /// An item named as a device (`nul`, made otherwise) is on the volume
    /// of the folder it is in, as one dropped into a folder so named: Win32
    /// took a path ending in `nul` for the device NUL, of a "volume"
    /// `\\.\nul\` of its own, and such a drop copied within a drive (#608).
    #[test]
    fn a_drop_of_or_into_an_item_named_as_a_device_moves_within_its_volume() {
        let none = egui::Modifiers::NONE;
        let dir = std::env::temp_dir().join(format!("filer_drop_device_{}", std::process::id()));
        let at = |rel: &str| crate::fsutil::verbatim(&dir.join(rel)).into_owned();
        let _ = std::fs::remove_dir_all(at(""));
        for d in ["into", r"q\nul"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        for f in ["nul", "a.txt"] {
            std::fs::write(at(f), f).unwrap();
        }
        let q_nul = dir.join("q").join("nul");
        assert_eq!(drop_op_asked(&[dir.join("nul")], &dir.join("into"), none), DropOp::Move, "nul into a folder beside it");
        assert_eq!(drop_op_asked(&[dir.join("a.txt")], &q_nul, none), DropOp::Move, "into the folder nul");
        assert_eq!(drop_op_asked(&[q_nul.clone()], &dir.join("into"), none), DropOp::Move, "the folder nul");
        std::fs::remove_dir_all(at("")).unwrap();
    }

    /// Run only where a folder can be made to tell case apart.
    #[test]
    fn drops_from_a_into_capital_a_move_where_the_folder_tells_them_apart() {
        let (ctx, none) = (egui::Context::default(), egui::Modifiers::NONE);
        let dir = std::env::temp_dir().join(format!("filer_drop_case_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if !crate::fsutil::make_case_sensitive(&dir) {
            eprintln!("skipped: a folder cannot be made to tell case apart here");
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        std::fs::create_dir(dir.join("a")).unwrap();
        std::fs::create_dir(dir.join("A")).unwrap();
        std::fs::write(dir.join("a").join("x.txt"), b"x").unwrap();
        let file = vec![dir.join("a").join("x.txt")];
        assert_eq!(drop_op(&ctx, &file, &dir.join("A"), none), DropOp::Move);
        assert_eq!(drop_sources(file.clone(), &dir.join("A"), none), file);
        assert_eq!(drop_op(&ctx, &file, &dir.join("a"), none), DropOp::Nothing, "its own folder");
        // The folders above do not tell case apart.
        let upper = PathBuf::from(dir.to_string_lossy().to_uppercase());
        assert_eq!(drop_op(&ctx, &file, &upper.join("a"), none), DropOp::Move);
        assert!(drop_sources(file, &upper.join("a"), none).is_empty(), "the same folder");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn each_folder_keeps_how_it_was_last_shown() {
        let _guard = crate::test_lock();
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
    fn tree_folders_are_read_off_the_ui_thread() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_tree_{}", std::process::id()));
        let (sub, inner) = (base.join("sub"), base.join("sub").join("inner"));
        std::fs::create_dir_all(&inner).unwrap();
        std::fs::write(sub.join("a.txt"), "x").unwrap();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Tree);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.expand(&sub, true);
        assert!(t.is_expanded(&sub), "shown open at once");
        let start = Instant::now();
        while !t.children.contains_key(&inner) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let names: Vec<&str> = t.children.get(&sub).map(|k| k.iter().map(|e| e.name.as_str()).collect()).unwrap_or_default();
        assert!(names.contains(&"a.txt") && names.contains(&"inner"), "{names:?}");
        assert!(t.is_expanded(&inner), "expanding all opens the folders inside");
        // Closed before its items came: it stays closed.
        t.collapse(&sub);
        t.expand(&inner, false);
        t.collapse(&inner);
        std::thread::sleep(Duration::from_millis(200));
        t.poll(&opts, false, None);
        assert!(!t.is_expanded(&inner));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn shift_chooses_from_the_same_item_after_the_rows_are_built_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_anchor_{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        for n in 0..50 {
            std::fs::write(base.join(format!("f{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.set_sort(SortKey::Name, true);
        let start = Instant::now();
        while t.rows.len() < 50 && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let names = |t: &Tab| {
            let mut v: Vec<String> = t.sel.set.iter().map(|p| fsutil::display_name(p)).collect();
            v.sort();
            v
        };
        // Reversed: Shift+Down goes on from the item clicked, now at 47.
        t.click(2, false, false);
        t.set_sort(SortKey::Name, false);
        t.poll(&opts, false, None);
        assert_eq!(t.cursor(), Some(47));
        t.move_cursor(48, true);
        assert_eq!(names(&t), ["f01.txt", "f02.txt"]);
        // Shift+click left the anchor elsewhere than the cursor.
        t.click(47, false, false);
        t.click(44, false, true);
        t.set_sort(SortKey::Name, true);
        t.poll(&opts, false, None);
        t.move_cursor(4, true);
        assert_eq!(names(&t), ["f02.txt", "f03.txt", "f04.txt"]);
        // The anchor filtered out: Shift chooses from the cursor.
        t.click(2, false, false);
        t.click(5, false, true);
        t.set_filter("*5.txt".into());
        t.poll(&opts, false, None);
        assert_eq!(t.cursor_path(), Some(base.join("f05.txt")));
        t.move_cursor(1, true);
        assert_eq!(names(&t), ["f05.txt", "f15.txt"]);
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn rows_sorted_by_a_count_are_sorted_again_as_folders_are_counted() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_by_count_{}", std::process::id()));
        // Folders and files in each folder.
        for (name, dirs, files) in [("a", 1, 3), ("b", 3, 0), ("c", 0, 2), ("d", 2, 1)] {
            for n in 0..dirs {
                std::fs::create_dir_all(base.join(name).join(format!("s{n}"))).unwrap();
            }
            std::fs::create_dir_all(base.join(name)).unwrap();
            for n in 0..files {
                std::fs::write(base.join(name).join(format!("f{n}.txt")), "x").unwrap();
            }
        }
        std::fs::write(base.join("z.txt"), "x").unwrap();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let mut stats = crate::folder_stats::FolderStats::new(&ctx);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let shown = |t: &Tab| t.rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
        // As the app does each frame.
        let frame = |t: &mut Tab, stats: &mut crate::folder_stats::FolderStats| {
            stats.poll();
            t.poll(&opts, false, Some(stats));
        };
        let settle = |t: &mut Tab, stats: &mut crate::folder_stats::FolderStats, want: &[&str]| {
            let start = Instant::now();
            while !(shown(t) == want && t.settled() && !t.building) && start.elapsed() < Duration::from_secs(10) {
                frame(t, stats);
                std::thread::sleep(Duration::from_millis(16));
            }
            shown(t)
        };
        t.set_sort(SortKey::Name, true);
        assert_eq!(settle(&mut t, &mut stats, &["a", "b", "c", "d", "z.txt"]), ["a", "b", "c", "d", "z.txt"]);
        assert_eq!(stats.asked(), 0, "sorted otherwise: no folder asked for");
        // "c" chosen; sorted by a count before any is known: by name.
        t.click(2, false, false);
        t.set_sort(SortKey::Folders, false);
        frame(&mut t, &mut stats);
        assert_eq!(shown(&t), ["a", "b", "c", "d", "z.txt"]);
        assert_eq!(settle(&mut t, &mut stats, &["b", "d", "a", "c", "z.txt"]), ["b", "d", "a", "c", "z.txt"]);
        assert_eq!((t.cursor_path(), t.sel.set.len()), (Some(base.join("c")), 1), "the choice kept");
        assert!(t.sel.set.contains(&base.join("c")));
        // Nothing counted since: the rows are not asked for again.
        let (gen, counts_gen) = (t.gen, t.counts_gen);
        for _ in 0..1000 {
            frame(&mut t, &mut stats);
        }
        assert_eq!((t.gen, t.counts_gen), (gen, counts_gen));
        // Sorted otherwise and back: the counts known sort the first rows.
        t.set_sort(SortKey::Name, true);
        frame(&mut t, &mut stats);
        assert_eq!(shown(&t), ["a", "b", "c", "d", "z.txt"]);
        t.set_sort(SortKey::Folders, false);
        frame(&mut t, &mut stats);
        assert_eq!(shown(&t), ["b", "d", "a", "c", "z.txt"]);
        // Into "a" and back (the folder opens sorted so again): the first
        // rows are by the counts already, and "a" (chosen again) is kept in
        // sight as the rows are sorted again.
        t.remember_view();
        t.navigate(base.join("a"));
        settle(&mut t, &mut stats, &["s0", "f0.txt", "f1.txt", "f2.txt"]);
        t.go_back();
        let start = Instant::now();
        while (t.after_load.is_some() || t.rows.len() != 5) && start.elapsed() < Duration::from_secs(5) {
            frame(&mut t, &mut stats);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(shown(&t), ["b", "d", "a", "c", "z.txt"], "the first rows after going back");
        assert_eq!(t.cursor_path(), Some(base.join("a")));
        assert!(t.follow.is_some());
        // Sorted again while followed: scrolled to "a" (the view takes the
        // flag each frame).
        t.scroll_to_cursor = false;
        t.set_sort(SortKey::Folders, true);
        assert_eq!(settle(&mut t, &mut stats, &["c", "a", "d", "b", "z.txt"]), ["c", "a", "d", "b", "z.txt"]);
        assert!(t.scroll_to_cursor, "kept in sight");
        // Scrolled by hand (the wheel): sorted again, left where it is.
        t.scroll_to_cursor = false;
        t.scrolled_by_hand();
        t.set_sort(SortKey::Files, true);
        assert_eq!(settle(&mut t, &mut stats, &["b", "d", "c", "a", "z.txt"]), ["b", "d", "c", "a", "z.txt"]);
        assert!(!t.scroll_to_cursor, "the place scrolled to kept");
        assert_eq!(t.cursor_path(), Some(base.join("a")));
        // The counts forgotten (as after a copy): the rows stay as they are.
        let gen = t.gen;
        stats.clear();
        for _ in 0..30 {
            frame(&mut t, &mut stats);
            std::thread::sleep(Duration::from_millis(16));
        }
        assert_eq!((t.gen, t.folder_counts.len()), (gen, 4), "kept, and counted again the same");
        assert_eq!(shown(&t), ["b", "d", "c", "a", "z.txt"]);
        crate::views::clear();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_counts_known_sort_the_rows_however_many_wait_to_be_counted() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_by_count_many_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // More folders than are asked for at once; k % 3 folders in each.
        let n = ASK_AT_ONCE + 200;
        for k in 0..n {
            let d = base.join(format!("d{k:04}"));
            std::fs::create_dir_all(&d).unwrap();
            for s in 0..k % 3 {
                std::fs::create_dir(d.join(format!("s{s}"))).unwrap();
            }
        }
        let mut want: Vec<(usize, String)> = (0..n).map(|k| (k % 3, format!("d{k:04}"))).collect();
        want.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        let want: Vec<String> = want.into_iter().map(|(_, s)| s).collect();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let mut stats = crate::folder_stats::FolderStats::idle(&ctx);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let shown = |t: &Tab| t.rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
        let loaded = |t: &mut Tab, stats: &mut crate::folder_stats::FolderStats, rows: usize| {
            let start = Instant::now();
            while (t.after_load.is_some() || t.is_loading() || t.rows.len() != rows || t.building) && start.elapsed() < Duration::from_secs(10) {
                stats.poll();
                t.poll(&opts, false, Some(stats));
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        t.set_sort(SortKey::Folders, false);
        t.remember_view();
        loaded(&mut t, &mut stats, n);
        // All counted, a part at a time.
        let start = Instant::now();
        while shown(&t) != want && start.elapsed() < Duration::from_secs(20) {
            stats.count_waiting();
            std::thread::sleep(RECOUNT_EVERY);
            t.poll(&opts, false, Some(&mut stats));
            loaded(&mut t, &mut stats, n);
        }
        assert_eq!(shown(&t), want);
        // Many waiting to be counted (other folders shown): into a folder and
        // back, the counts known sort the first rows.
        let fill = |stats: &mut crate::folder_stats::FolderStats| {
            for i in 0..ASK_AT_ONCE + 500 {
                stats.get(&PathBuf::from(format!("Z:/nowhere/{i}")), false);
            }
        };
        fill(&mut stats);
        t.navigate(base.join("d0002"));
        loaded(&mut t, &mut stats, 2);
        t.go_back();
        loaded(&mut t, &mut stats, n);
        assert!(shown(&t) == want, "the first rows after going back");
        // Read again with the counts forgotten (F5): those before sort them.
        stats.clear();
        fill(&mut stats);
        t.refresh();
        loaded(&mut t, &mut stats, n);
        assert!(shown(&t) == want, "the first rows read again");
        assert_eq!(t.folder_counts.len() + t.counts_new.len(), n);
        crate::views::clear();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_folders_let_go_of_before_they_are_counted_are_asked_for_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_by_count_again_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for (name, subs) in [("a", 1), ("b", 3), ("c", 0), ("d", 2)] {
            let d = base.join(name);
            std::fs::create_dir_all(&d).unwrap();
            for s in 0..subs {
                std::fs::create_dir(d.join(format!("s{s}"))).unwrap();
            }
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let mut stats = crate::folder_stats::FolderStats::idle(&ctx);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let shown = |t: &Tab| t.rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
        let loaded = |t: &mut Tab, stats: &mut crate::folder_stats::FolderStats| {
            let start = Instant::now();
            while (t.after_load.is_some() || t.is_loading() || t.rows.len() != 4 || t.building) && start.elapsed() < Duration::from_secs(10) {
                stats.poll();
                t.poll(&opts, false, Some(stats));
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        t.set_sort(SortKey::Folders, false);
        loaded(&mut t, &mut stats);
        for _ in 0..10 {
            t.poll(&opts, false, Some(&mut stats));
        }
        assert_eq!(stats.asked(), 4, "all asked for");
        // Let go of from a long queue before they are counted, and the rest
        // counted: none of them waits any longer.
        for i in 0..3001 {
            stats.get(&PathBuf::from(format!("Z:/nowhere/{i}")), false);
        }
        stats.count_waiting();
        assert_eq!(stats.waiting(Measure::Counts), 0);
        assert!(base.read_dir().unwrap().all(|e| stats.known(&e.unwrap().path()).is_none()), "none counted");
        // Asked for again, and sorted by the counts.
        let want = ["b", "d", "a", "c"];
        let start = Instant::now();
        while shown(&t) != want && start.elapsed() < Duration::from_secs(10) {
            for _ in 0..3 {
                t.poll(&opts, false, Some(&mut stats));
            }
            stats.count_waiting();
            std::thread::sleep(RECOUNT_EVERY);
            t.poll(&opts, false, Some(&mut stats));
            loaded(&mut t, &mut stats);
        }
        assert_eq!(shown(&t), want);
        crate::views::clear();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn folders_off_a_local_fixed_drive_are_not_asked_for_to_sort_by_the_size() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_by_size_unsized_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        for (name, bytes) in [("a", 300), ("b", 10), ("c", 1000)] {
            std::fs::create_dir_all(base.join(name)).unwrap();
            std::fs::write(base.join(name).join("f.bin"), vec![0u8; bytes]).unwrap();
        }
        std::fs::write(base.join("x.txt"), vec![0u8; 50]).unwrap();
        std::fs::write(base.join("y.txt"), vec![0u8; 5]).unwrap();
        // Spelled as a path that is not sized (starting with two backslashes,
        // as a network path does).
        let far = PathBuf::from(format!(r"\\?\{}", base.display()));
        assert!(!crate::folder_stats::local_fixed(&far));
        let mut t = Tab::new(&ctx, far, ViewMode::Details);
        let mut stats = crate::folder_stats::FolderStats::idle(&ctx);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let shown = |t: &Tab| t.rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
        t.set_sort(SortKey::Size, false);
        let start = Instant::now();
        loop {
            stats.poll();
            t.poll(&opts, false, Some(&mut stats));
            if (t.rows.len() == 5 && t.settled() && !t.building) || start.elapsed() > Duration::from_secs(10) {
                break;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        for _ in 0..10 {
            stats.poll();
            t.poll(&opts, false, Some(&mut stats));
        }
        // As empty ("--"), by name; the files by their sizes.
        assert_eq!(shown(&t), ["a", "b", "c", "x.txt", "y.txt"]);
        assert_eq!((stats.asked(), stats.waiting(Measure::Size), stats.waiting(Measure::Counts)), (0, 0, 0), "none asked for");
        crate::views::clear();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn rows_sorted_by_the_size_are_sorted_again_as_folders_are_sized() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_by_size_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        // Bytes in each folder (one below in "d"); "c" is empty.
        for (name, bytes) in [("a", 300), ("b", 10), ("c", 0), ("d", 1000)] {
            let d = if name == "d" { base.join(name).join("deep") } else { base.join(name) };
            std::fs::create_dir_all(&d).unwrap();
            if bytes > 0 {
                std::fs::write(d.join("f.bin"), vec![0u8; bytes]).unwrap();
            }
        }
        std::fs::write(base.join("x.txt"), vec![0u8; 50]).unwrap();
        std::fs::write(base.join("y.txt"), vec![0u8; 5]).unwrap();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let mut stats = crate::folder_stats::FolderStats::idle(&ctx);
        let (on, off) = (ListOptions { show_hidden: false, show_system: false, folder_sizes: true }, ListOptions { show_hidden: false, show_system: false, folder_sizes: false });
        let shown = |t: &Tab| t.rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
        // As the app does each frame (once at least), until the rows are
        // `want` (or a while).
        let settle = |t: &mut Tab, stats: &mut crate::folder_stats::FolderStats, opts: &ListOptions, want: &[&str]| {
            let start = Instant::now();
            loop {
                stats.poll();
                t.poll(opts, false, Some(stats));
                if (shown(t) == want && t.settled() && !t.building) || start.elapsed() > Duration::from_secs(10) {
                    return shown(t);
                }
                std::thread::sleep(Duration::from_millis(16));
            }
        };
        // The folders not sized (the option off): as empty, by name; none
        // is asked for.
        t.set_sort(SortKey::Size, false);
        assert_eq!(settle(&mut t, &mut stats, &off, &["a", "b", "c", "d", "x.txt", "y.txt"]), ["a", "b", "c", "d", "x.txt", "y.txt"]);
        assert_eq!((stats.asked(), stats.waiting(Measure::Size)), (0, 0), "nothing asked for");
        // Sized (the option on): asked for, by name until they are sized.
        assert_eq!(settle(&mut t, &mut stats, &on, &["a", "b", "c", "d", "x.txt", "y.txt"]), ["a", "b", "c", "d", "x.txt", "y.txt"]);
        assert_eq!((stats.waiting(Measure::Size), stats.waiting(Measure::Counts)), (4, 0), "all asked for, not counted");
        // Sized: sorted again by the sizes, the files as before.
        stats.size_waiting();
        assert_eq!(settle(&mut t, &mut stats, &on, &["d", "a", "b", "c", "x.txt", "y.txt"]), ["d", "a", "b", "c", "x.txt", "y.txt"]);
        t.set_sort(SortKey::Size, true);
        assert_eq!(settle(&mut t, &mut stats, &on, &["c", "b", "a", "d", "y.txt", "x.txt"]), ["c", "b", "a", "d", "y.txt", "x.txt"]);
        // Mixed with the files, by size.
        t.folder_order = FolderOrder::Mixed;
        t.dirty = true;
        assert_eq!(settle(&mut t, &mut stats, &on, &["c", "y.txt", "b", "x.txt", "a", "d"]), ["c", "y.txt", "b", "x.txt", "a", "d"]);
        t.folder_order = FolderOrder::FoldersFirst;
        // A new folder (not sized yet): last, then in its place once sized.
        std::fs::create_dir_all(base.join("e")).unwrap();
        std::fs::write(base.join("e").join("f.bin"), vec![0u8; 100]).unwrap();
        t.refresh();
        assert_eq!(settle(&mut t, &mut stats, &on, &["c", "b", "a", "d", "e", "y.txt", "x.txt"]), ["c", "b", "a", "d", "e", "y.txt", "x.txt"]);
        assert_eq!(stats.waiting(Measure::Size), 1, "the new folder asked for");
        stats.size_waiting();
        assert_eq!(settle(&mut t, &mut stats, &on, &["c", "b", "e", "a", "d", "y.txt", "x.txt"]), ["c", "b", "e", "a", "d", "y.txt", "x.txt"]);
        // Sorted by a count, then by the size again: the sizes known sort
        // the first rows.
        t.set_sort(SortKey::Folders, true);
        t.poll(&on, false, Some(&mut stats));
        assert_eq!(stats.waiting(Measure::Counts), 5, "counted only now");
        stats.count_waiting();
        assert_eq!(settle(&mut t, &mut stats, &on, &["a", "b", "c", "e", "d", "x.txt", "y.txt"]), ["a", "b", "c", "e", "d", "x.txt", "y.txt"]);
        t.set_sort(SortKey::Size, false);
        stats.poll();
        t.poll(&on, false, Some(&mut stats));
        assert_eq!(shown(&t), ["d", "a", "e", "b", "c", "x.txt", "y.txt"]);
        // The option switched off (everything forgotten, as the app does):
        // as empty again, by name.
        stats.clear();
        assert_eq!(settle(&mut t, &mut stats, &off, &["a", "b", "c", "d", "e", "x.txt", "y.txt"]), ["a", "b", "c", "d", "e", "x.txt", "y.txt"]);
        assert_eq!(stats.waiting(Measure::Size), 0, "none asked for");
        crate::views::clear();
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn shift_goes_on_from_the_same_item_after_the_folder_is_read_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_anchor_reload_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for n in 0..10 {
            std::fs::write(base.join(format!("f{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let settle = |t: &mut Tab, until: &dyn Fn(&Tab) -> bool| {
            let start = Instant::now();
            while !(until(t) && t.settled()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        t.set_sort(SortKey::Name, true);
        settle(&mut t, &|t| t.rows.len() == 10);
        let names = |t: &Tab| {
            let mut v: Vec<String> = t.sel.set.iter().map(|p| fsutil::display_name(p)).collect();
            v.sort();
            v
        };
        // Shift+Down from the item clicked, then read again (F5).
        t.click(2, false, false);
        for i in 3..=5 {
            t.move_cursor(i, true);
        }
        t.refresh();
        settle(&mut t, &|t| t.after_load.is_none());
        let kept = (t.cursor(), names(&t));
        // Read again with an item added before them: still from f02.
        std::fs::write(base.join("e.txt"), "x").unwrap();
        t.refresh();
        settle(&mut t, &|t| t.after_load.is_none() && t.rows.len() == 11);
        let moved = t.cursor();
        t.move_cursor(7, true);
        let grown = names(&t);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(kept, (Some(5), vec!["f02.txt".to_string(), "f03.txt".into(), "f04.txt".into(), "f05.txt".into()]));
        assert_eq!(moved, Some(6));
        assert_eq!(grown, ["f02.txt", "f03.txt", "f04.txt", "f05.txt", "f06.txt"]);
    }

    #[test]
    fn the_cursor_moved_while_the_rows_are_built_stays_with_the_anchor() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_anchor_late_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for n in 0..10 {
            std::fs::write(base.join(format!("f{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.set_sort(SortKey::Name, true);
        let start = Instant::now();
        while !(t.rows.len() == 10 && t.settled()) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        // Read again with the cursor on f02, then moved to f05 before the
        // rows came (a large listing is built in a later frame).
        t.click(2, false, false);
        t.after_load = Some(AfterLoad { gen: t.gen + 1, keep: t.cursor_path(), select: false, rename: None });
        t.move_cursor(5, false);
        t.rebuild(&opts);
        let start = Instant::now();
        while t.after_load.is_some() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let spots = (t.cursor_path(), t.anchor_path());
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(spots, (Some(base.join("f05.txt")), Some(base.join("f05.txt"))));
    }

    #[test]
    fn shift_goes_on_from_an_item_in_the_folder_after_the_items_below_are_found_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_anchor_below_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        for n in 0..10 {
            std::fs::write(sub.join(format!("d{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.set_sort(SortKey::Name, true);
        t.toggle_subfolders();
        let settle = |t: &mut Tab, until: &dyn Fn(&Tab) -> bool| {
            let start = Instant::now();
            while !(until(t) && !t.is_loading() && t.reselect.is_none() && t.settled()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let (top, deep) = (base.join("a.txt"), sub.join("d05.txt"));
        settle(&mut t, &|t| t.index_of(&deep).is_some());
        // The anchor in the folder, the cursor below it; then F5.
        t.click(t.index_of(&top).unwrap(), false, false);
        t.click(t.index_of(&deep).unwrap(), false, true);
        let chosen = t.sel.set.clone();
        t.reload();
        settle(&mut t, &|t| t.index_of(&deep).is_some());
        let spots = (t.cursor_path(), t.anchor_path(), t.sel.set == chosen);
        let (a, c) = (t.index_of(&top).unwrap(), t.index_of(&deep).unwrap());
        let further = if c > a { c + 1 } else { c - 1 };
        t.move_cursor(further as isize, true);
        let grown = t.sel.set.len();
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(spots, (Some(deep.clone()), Some(top.clone()), true));
        assert_eq!(grown, c.abs_diff(a) + 2);
    }

    #[test]
    fn items_out_of_sight_are_not_chosen() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_unseen_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("in.txt"), "x").unwrap();
        for n in 0..10 {
            std::fs::write(base.join(format!("f{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let settle = |t: &mut Tab, until: &dyn Fn(&Tab) -> bool| {
            let start = Instant::now();
            while !(until(t) && t.settled()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        t.set_sort(SortKey::Name, true);
        t.set_view(ViewMode::Tree);
        settle(&mut t, &|t| t.rows.len() == 11);
        t.expand(&sub, false);
        settle(&mut t, &|t| t.rows.len() == 12);
        let all = |t: &Tab| t.rows.iter().map(|r| r.e.path.clone()).collect::<HashSet<_>>();
        // Filtered with the cursor on a match: the others are let go.
        t.click(t.index_of(&base.join("f03.txt")).unwrap(), false, false);
        t.select_all();
        assert_eq!(t.sel.set.len(), 12);
        t.set_filter("*3.txt".into());
        settle(&mut t, &|t| t.rows.len() == 1);
        assert_eq!(t.sel.set, HashSet::from([base.join("f03.txt")]));
        // Not chosen again when the filter goes.
        t.set_filter(String::new());
        settle(&mut t, &|t| t.rows.len() == 12);
        assert_eq!(t.sel.set, HashSet::from([base.join("f03.txt")]));
        // Folded away in the tree.
        t.select_all();
        t.collapse(&sub);
        settle(&mut t, &|t| t.rows.len() == 11);
        assert!(!t.sel.set.contains(&sub.join("in.txt")));
        assert_eq!(t.sel.set, all(&t));
        // Files hidden from the bottom bar.
        t.select_all();
        t.toggle_hide_files();
        settle(&mut t, &|t| t.rows.len() == 1);
        assert_eq!(t.sel.set, HashSet::from([sub.clone()]));
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_cursor_stays_on_an_item_a_copy_works_on() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_busy_cursor_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        for n in 0..10 {
            std::fs::write(base.join(format!("f{n:02}.txt")), "x").unwrap();
        }
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let settle = |t: &mut Tab, until: &dyn Fn(&Tab) -> bool| {
            let start = Instant::now();
            while !(until(t) && t.settled()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        t.set_sort(SortKey::Name, true);
        settle(&mut t, &|t| t.rows.len() == 10);
        let busy = base.join("f05.txt");
        t.click(t.index_of(&busy).unwrap(), false, false);
        crate::ops::set_busy_here(Some(vec![(busy.clone(), 0.5, crate::ops::Role::CopyFrom)]));
        t.poll(&opts, false, None);
        // Read again (F5), and built again in another order.
        t.refresh();
        settle(&mut t, &|t| t.after_load.is_none());
        let on_busy = (t.cursor_path(), t.cursor());
        t.set_sort(SortKey::Name, false);
        settle(&mut t, &|_| true);
        let reversed = (t.cursor_path(), t.cursor());
        // Still not worked on, nor chosen.
        let entry = t.cursor_entry().is_some();
        t.toggle_cursor_selection();
        let chosen = t.sel.set.clone();
        crate::ops::set_busy_here(None);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(on_busy, (Some(busy.clone()), Some(5)));
        assert_eq!(reversed, (Some(busy.clone()), Some(4)));
        assert!(!entry);
        assert!(chosen.is_empty(), "{chosen:?}");
    }

    #[test]
    fn settled_only_once_the_rows_have_what_the_walk_found() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_settled_{}", std::process::id()));
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(sub.join("a.txt"), "x").unwrap();
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.toggle_subfolders();
        let start = Instant::now();
        while !t.settled() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.index_of(&sub.join("a.txt")).is_some());
        // Being read: not settled.
        t.read_again(false);
        assert!(!t.settled(), "being read");
        let start = Instant::now();
        while !t.settled() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.index_of(&sub.join("a.txt")).is_some());
        // The walk done with its last items not taken yet: not loading, but
        // not settled until they are in the rows.
        let late = Arc::new(Entry::from_metadata(sub.join("late.txt"), &std::fs::metadata(sub.join("a.txt")).unwrap()));
        t.walk.as_ref().unwrap().results.lock().unwrap().push(late);
        assert!(!t.is_loading());
        assert!(!t.settled(), "found and not taken");
        t.poll(&opts, false, None);
        let start = Instant::now();
        while !t.settled() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.index_of(&sub.join("late.txt")).is_some(), "in the rows once settled");
        // Being walked: not settled.
        t.walk = Some(Walk { results: Arc::new(Mutex::new(Vec::new())), done: Arc::new(AtomicBool::new(false)), cancel: Arc::new(AtomicBool::new(false)), found: Vec::new() });
        assert!(!t.settled(), "being walked");
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn reading_the_folder_again_keeps_what_the_walk_found_until_it_is_found_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_walk_{}", std::process::id()));
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        for n in 0..20 {
            std::fs::write(sub.join(format!("d{n:02}.txt")), "x").unwrap();
        }
        let deep = sub.join("d10.txt");
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.toggle_subfolders();
        let settle = |t: &mut Tab, until: &dyn Fn(&Tab) -> bool| {
            let start = Instant::now();
            while !(until(t) && !t.is_loading() && t.reselect.is_none() && t.settled()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        settle(&mut t, &|t| t.index_of(&deep).is_some());
        let i = t.index_of(&deep).unwrap();
        t.click(i, false, false);
        // Read again as the folder changed: the items below stay, with the
        // cursor and the selection on them.
        std::fs::write(base.join("new.txt"), "x").unwrap();
        std::fs::remove_file(sub.join("d00.txt")).unwrap();
        t.read_again(true);
        assert!(t.is_loading(), "walked again behind");
        let start = Instant::now();
        while (t.loading.is_some() || t.next_walk.is_some()) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            assert!(t.index_of(&deep).is_some(), "the walk does not start over in sight");
            assert_eq!(t.cursor_path(), Some(deep.clone()));
            assert_eq!(t.sel.set, HashSet::from([deep.clone()]));
            std::thread::sleep(Duration::from_millis(5));
        }
        settle(&mut t, &|t| t.index_of(&base.join("new.txt")).is_some());
        assert!(t.index_of(&sub.join("d00.txt")).is_none(), "what is gone below goes once found again");
        assert_eq!(t.cursor_path(), Some(deep.clone()));
        assert_eq!(t.sel.set, HashSet::from([deep.clone()]));
        // Read again while walked again: walked once more after that.
        t.read_again(true);
        std::fs::write(sub.join("late.txt"), "x").unwrap();
        t.read_again(true);
        assert!(t.walk_again);
        settle(&mut t, &|t| t.index_of(&sub.join("late.txt")).is_some());
        assert!(t.index_of(&sub.join("late.txt")).is_some());
        assert!(!t.walk_again && t.next_walk.is_none());
        // F5 (or the end of an operation): what is gone below goes at once;
        // what is still there is chosen again once found.
        t.sel.set = HashSet::from([deep.clone(), sub.join("d01.txt"), base.join("new.txt")]);
        std::fs::remove_file(sub.join("d01.txt")).unwrap();
        t.reload();
        let start = Instant::now();
        while t.loading.is_some() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(5));
        }
        while t.is_loading() && start.elapsed() < Duration::from_secs(5) {
            assert!(t.index_of(&sub.join("d01.txt")).is_none());
            assert!(t.sel.set.iter().all(|p| p.exists()), "{:?}", t.sel.set);
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(t.index_of(&sub.join("d01.txt")).is_none());
        settle(&mut t, &|_| true);
        assert_eq!(t.sel.set, HashSet::from([deep.clone(), base.join("new.txt")]));
        // Left while walked again: that walk is called off.
        let other = base.join("other");
        std::fs::create_dir_all(&other).unwrap();
        t.read_again(true);
        let cancel = t.next_walk.as_ref().map(|n| n.cancel.clone()).unwrap();
        t.navigate(other.clone());
        assert!(cancel.load(Ordering::Relaxed));
        assert!(t.next_walk.is_none() && !t.walk_again);
        settle(&mut t, &|_| true);
        assert!(t.rows.iter().all(|r| r.e.path.starts_with(&other)), "nothing of the folder left");
        t.go_back();
        settle(&mut t, &|t| t.index_of(&deep).is_some());
        // F5: the cursor and the anchor go back on the items below too.
        let far = sub.join("d12.txt");
        t.click(t.index_of(&deep).unwrap(), false, false);
        t.click(t.index_of(&far).unwrap(), false, true);
        t.reload();
        settle(&mut t, &|_| true);
        assert_eq!(t.cursor_path(), Some(far.clone()));
        assert_eq!(t.anchor_path(), Some(deep.clone()));
        assert_eq!(t.sel.set.len(), 3);
        // Chosen otherwise before walked again: the user's choice stays.
        t.reload();
        let first = t.rows[0].e.path.clone();
        t.click(0, false, false);
        settle(&mut t, &|_| true);
        assert_eq!(t.sel.set, HashSet::from([first.clone()]));
        assert_eq!(t.cursor_path(), Some(first.clone()));
        // Read again to choose another item (a folder made, a rename): that
        // item alone is chosen.
        for (name, rename) in [("made", false), ("named.txt", true)] {
            t.click(t.index_of(&deep).unwrap(), false, false);
            let made = base.join(name);
            std::fs::write(&made, "x").unwrap();
            t.reload_and_select(made.clone(), rename);
            settle(&mut t, &|t| t.index_of(&made).is_some());
            assert_eq!(t.sel.set, HashSet::from([made.clone()]));
            assert_eq!(t.cursor_path(), Some(made.clone()));
            assert_eq!(t.renaming.is_some(), rename);
            t.renaming = None;
        }
        // Filtered, then F5: the choice stays as it was, whether the folder
        // is read before the walk is done (no match in sight for a while),
        // after it, or after the walk found some of the matches only.
        t.set_filter("d1".into());
        settle(&mut t, &|t| t.index_of(&far).is_some());
        let d13 = sub.join("d13.txt");
        let mut seen = Vec::new();
        for order in ["read first", "walked first", "walked in part first"] {
            t.click(t.index_of(&far).unwrap(), false, false);
            t.click(t.index_of(&d13).unwrap(), true, false);
            t.reload();
            // The walk made here: what it finds, and when, is set below.
            t.walk.as_ref().unwrap().cancel.store(true, Ordering::Relaxed);
            let w = Walk { results: Arc::new(Mutex::new(Vec::new())), done: Arc::new(AtomicBool::new(false)), cancel: Arc::new(AtomicBool::new(false)), found: Vec::new() };
            let (results, done) = (w.results.clone(), w.done.clone());
            t.walk = Some(w);
            let below: Vec<Arc<Entry>> = walkdir::WalkDir::new(&base).min_depth(2).into_iter().flatten().map(|e| Arc::new(Entry::from_metadata(e.path().to_path_buf(), &e.metadata().unwrap()))).collect();
            let (later, early): (Vec<_>, Vec<_>) = below.into_iter().partition(|e| e.path == far || e.path == d13);
            let poll_while = |t: &mut Tab, busy: &dyn Fn(&Tab) -> bool| {
                let start = Instant::now();
                while busy(t) && start.elapsed() < Duration::from_secs(5) {
                    t.poll(&opts, false, None);
                    std::thread::sleep(Duration::from_millis(10));
                }
            };
            let read = t.loading.take();
            if order == "walked in part first" {
                results.lock().unwrap().extend(early.iter().cloned());
                t.poll(&opts, false, None);
                poll_while(&mut t, &|t| t.grown || t.building);
                assert!(t.index_of(&sub.join("d10.txt")).is_some() && t.index_of(&d13).is_none(), "some matches in sight");
                results.lock().unwrap().extend(later.iter().cloned());
            } else {
                results.lock().unwrap().extend(early.iter().chain(&later).cloned());
            }
            if order == "read first" {
                let walk = t.walk.take();
                t.loading = read;
                poll_while(&mut t, &|t| t.loading.is_some() || t.building);
                t.walk = walk;
                done.store(true, Ordering::Release);
            } else {
                done.store(true, Ordering::Release);
                poll_while(&mut t, &|t| t.reselect.is_some() || t.building || t.grown || t.dirty);
                t.loading = read;
            }
            settle(&mut t, &|_| true);
            seen.push((order, t.sel.set.clone(), t.cursor_path()));
        }
        let want = (HashSet::from([far.clone(), d13.clone()]), Some(d13.clone()));
        assert_eq!(seen, ["read first", "walked first", "walked in part first"].map(|o| (o, want.0.clone(), want.1.clone())));
        t.set_filter(String::new());
        settle(&mut t, &|_| true);
        // Left after F5: what was chosen below is not chosen again.
        t.sel.set = HashSet::from([deep.clone()]);
        t.reload();
        assert!(t.reselect.as_ref().is_some_and(|r| r.items.contains(&deep)));
        t.navigate(other.clone());
        assert!(t.reselect.is_none());
        settle(&mut t, &|_| true);
        assert!(t.sel.set.is_empty());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_items_chosen_below_stay_when_walked_again_before_the_folder_is_read() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_walk_first_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        for n in 0..10 {
            std::fs::write(sub.join(format!("d{n:02}.txt")), "x").unwrap();
        }
        let (top, deep) = (base.join("a.txt"), sub.join("d05.txt"));
        let mut t = Tab::new(&ctx, base.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.set_sort(SortKey::Name, true);
        t.toggle_subfolders();
        let settle = |t: &mut Tab| {
            let start = Instant::now();
            while !(t.settled() && t.reselect.is_none() && t.after_load.is_none()) && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        settle(&mut t);
        // The folder changed (the watch), then F5: each time the walk is
        // done and taken before the folder's own items come. A chosen item
        // removed below meanwhile is let go.
        let mut seen = Vec::new();
        for (keep_walk, gone) in [(true, "d03.txt"), (false, "d04.txt")] {
            t.click(t.index_of(&top).unwrap(), false, false);
            t.click(t.index_of(&deep).unwrap(), false, true);
            let mut chosen = t.sel.set.clone();
            let gone = sub.join(gone);
            assert!(chosen.remove(&gone));
            std::fs::remove_file(&gone).unwrap();
            t.read_again(keep_walk);
            let read = t.loading.take();
            settle(&mut t);
            let walked = (t.walk.as_ref().is_some_and(|w| w.done.load(Ordering::Acquire)), t.renewing());
            t.loading = read;
            settle(&mut t);
            seen.push((walked, t.sel.set == chosen, t.cursor_path(), t.anchor_path()));
        }
        std::fs::remove_dir_all(&base).unwrap();
        let want = ((true, false), true, Some(deep.clone()), Some(top.clone()));
        assert_eq!(seen, [want.clone(), want]);
    }

    #[test]
    fn files_saved_by_another_program_are_shown_with_their_new_size() {
        use std::io::Write;
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_saved_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        let (a, b) = (base.join("a.txt"), base.join("b.txt"));
        std::fs::write(&a, "x").unwrap();
        std::fs::write(&b, "x").unwrap();
        // The views are only read as the tab opens: not held for the
        // seconds of polling (the UI tests wait for them).
        let mut t = {
            let _guard = crate::test_lock();
            Tab::new(&ctx, base.clone(), ViewMode::Details)
        };
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let size_of = |t: &Tab, p: &Path| t.entries.iter().find(|e| e.path == p).map(|e| e.size);
        // Polled as the app does while nothing happens: once a second.
        let wait_for = |t: &mut Tab, p: &Path, size: u64| {
            let start = Instant::now();
            while size_of(t, p) != Some(size) && start.elapsed() < Duration::from_secs(10) {
                t.poll(&opts, true, None);
                std::thread::sleep(Duration::from_millis(1000));
            }
            size_of(t, p)
        };
        assert_eq!(wait_for(&mut t, &a, 1), Some(1));
        let folder_time = std::fs::metadata(&base).unwrap().modified().unwrap();
        // Written over where it is (the folder's time does not change).
        let mut f = std::fs::OpenOptions::new().write(true).open(&a).unwrap();
        f.write_all(b"written over").unwrap();
        drop(f);
        assert_eq!(std::fs::metadata(&base).unwrap().modified().unwrap(), folder_time);
        let in_place = wait_for(&mut t, &a, 12);
        // Written to a file of its own, put in place of the item.
        let tmp = base.join("b.txt.tmp");
        std::fs::write(&tmp, "replaced").unwrap();
        std::fs::rename(&tmp, &b).unwrap();
        let replaced = wait_for(&mut t, &b, 8);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!((in_place, replaced), (Some(12), Some(8)));
    }

    #[test]
    fn what_is_asked_of_the_folder_left_does_not_watch_the_next_one() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_left_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let (a, b) = (base.join("a"), base.join("b"));
        std::fs::create_dir_all(&a).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        let mut t = Tab::new(&ctx, a.clone(), ViewMode::Details);
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let settle = |t: &mut Tab| {
            let start = Instant::now();
            while t.loading.is_some() && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, false, None);
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        settle(&mut t);
        // The items of `a` being read (slowly) as the tab goes to `b`.
        let slow = |path: &Path| Seen { path: path.to_path_buf(), mtime: None, items: Some((Some(0), Duration::from_secs(2))) };
        let (tx, rx) = channel();
        t.mtime_rx = Some(rx);
        t.navigate(b.clone());
        settle(&mut t);
        let dropped = tx.send(slow(&a)).is_err();
        t.poll(&opts, false, None);
        let every_after_move = t.sign_every;
        // Answered for `a` once in `b`: `b` is read again as often as before.
        let (tx, rx) = channel();
        t.mtime_rx = Some(rx);
        tx.send(slow(&a)).unwrap();
        t.poll(&opts, false, None);
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!((dropped, every_after_move, t.sign_every), (true, SIGN_EVERY, SIGN_EVERY));
    }

    /// A test's folder in the temp folder, removed once dropped (by a test
    /// failing too).
    struct TestFolder(PathBuf);

    impl Drop for TestFolder {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    impl std::ops::Deref for TestFolder {
        type Target = Path;
        fn deref(&self) -> &Path {
            &self.0
        }
    }

    /// A tab on a folder of its own in the temp folder, read, its frames
    /// asked for so far drawn (as the app draws them).
    fn watched_tab(ctx: &egui::Context, name: &str) -> (Tab, TestFolder) {
        let base = std::env::temp_dir().join(format!("filer_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        let mut t = {
            let _guard = crate::test_lock();
            Tab::new(ctx, base.clone(), ViewMode::Details)
        };
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let start = Instant::now();
        while !(t.settled() && t.rows.len() == 1) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, true, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        draw_asked(ctx);
        (t, TestFolder(base))
    }

    /// Draws the frames asked for, as eframe does (an immediate repaint
    /// is two frames).
    fn draw_asked(ctx: &egui::Context) {
        for _ in 0..4 {
            if ctx.has_requested_repaint() {
                let _ = ctx.run(egui::RawInput::default(), |_| {});
            }
        }
    }

    #[test]
    fn the_watch_asks_for_no_frame_while_the_folder_stays_as_it_is() {
        let ctx = egui::Context::default();
        let (mut t, _folder) = watched_tab(&ctx, "still");
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        // Polled once a second (more often than the app now draws), the
        // items read again each time.
        let mut asked = 0;
        for _ in 0..4 {
            std::thread::sleep(Duration::from_millis(1100));
            t.poll(&opts, true, None);
            if ctx.has_requested_repaint() {
                asked += 1;
                draw_asked(&ctx);
            }
        }
        let listed = t.rows.len();
        drop(t);
        assert_eq!((asked, listed), (0, 1));
    }

    /// A thread that panics holding the watch of a tab or what its walk
    /// found leaves the lock poisoned: the tab is still watched and walked,
    /// and polled (#570).
    #[test]
    fn a_tab_is_still_watched_and_walked_once_a_panic_poisoned_their_locks() {
        let ctx = egui::Context::default();
        let (mut t, folder) = watched_tab(&ctx, "poisoned");
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        crate::background::poison(&t.watched.as_ref().unwrap().0 .0);
        std::fs::create_dir_all(folder.join("sub")).unwrap();
        std::fs::write(folder.join("sub").join("b.txt"), "x").unwrap();
        let start = Instant::now();
        while t.rows.len() != 2 && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, true, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(t.rows.len(), 2, "the folder made is seen");
        t.toggle_subfolders();
        crate::background::poison(&t.walk.as_ref().unwrap().results);
        let start = Instant::now();
        while !t.settled() && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, true, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(t.index_of(&folder.join("sub").join("b.txt")).is_some(), "what the walk found is listed");
        drop(t);
    }

    /// The folder is read and watched with the end of the process held off:
    /// one on Google Drive's drive asked as the process ends would leave it
    /// behind for good (#548).
    #[test]
    fn the_folder_is_read_and_watched_with_the_end_of_the_process_held_off() {
        use crate::platform::{asks_held, hold_asks, release_asks};
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_held_off_tab_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();
        std::fs::write(base.join("a.txt"), "x").unwrap();
        let folder = TestFolder(base.clone());
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        // Polled as the app does, until an ask of the folder waits (held).
        let held_within = |t: &mut Tab| {
            let start = Instant::now();
            while asks_held(&base) == 0 && start.elapsed() < Duration::from_secs(5) {
                t.poll(&opts, true, None);
                std::thread::sleep(Duration::from_millis(10));
            }
            asks_held(&base) > 0
        };
        hold_asks(&base);
        let mut t = {
            let _guard = crate::test_lock();
            Tab::new(&ctx, base.clone(), ViewMode::Details)
        };
        let read = held_within(&mut t);
        release_asks(&base);
        let start = Instant::now();
        while !(t.settled() && t.rows.len() == 1) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, true, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(read, "the folder read without holding the end off");
        assert_eq!(t.rows.len(), 1);
        // Watched: asked again (every `CHECK_EVERY`), held off each time.
        hold_asks(&base);
        let watched = held_within(&mut t);
        release_asks(&base);
        assert!(watched, "the folder watched without holding the end off");
        drop(t);
        drop(folder);
    }

    #[test]
    fn a_change_in_the_folder_asks_for_a_frame_with_none_drawn_since() {
        let ctx = egui::Context::default();
        let (mut t, base) = watched_tab(&ctx, "changed");
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        std::fs::write(base.join("b.txt"), "x").unwrap();
        // Nothing drawn until a frame is asked for.
        let start = Instant::now();
        while !ctx.has_requested_repaint() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        let asked_in = start.elapsed();
        // Then drawn as asked: the item comes.
        while t.rows.len() != 2 && start.elapsed() < Duration::from_secs(10) {
            if ctx.has_requested_repaint() {
                draw_asked(&ctx);
                t.poll(&opts, true, None);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let listed = t.rows.len();
        drop(t);
        assert!(asked_in < Duration::from_millis(2500), "asked for a frame after {asked_in:?}");
        assert_eq!(listed, 2);
    }

    #[test]
    fn a_tab_shown_again_lists_at_once_what_came_while_hidden_on_the_same_watch() {
        let ctx = egui::Context::default();
        let (mut t, base) = watched_tab(&ctx, "hidden");
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        let watch_of = |t: &Tab| t.watched.as_ref().map(|w| Arc::as_ptr(&w.0));
        let shown_first = watch_of(&t);
        let hide_for = |t: &mut Tab, ms: u64| {
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(ms) {
                t.poll(&opts, false, None);
                draw_asked(&ctx);
                std::thread::sleep(Duration::from_millis(50));
            }
        };
        hide_for(&mut t, 1500);
        std::fs::write(base.join("b.txt"), "x").unwrap();
        hide_for(&mut t, 1500);
        let listed_hidden = t.rows.len();
        let watch_hidden = watch_of(&t);
        // Shown again, polled as the app draws (the frames asked for).
        let from = Instant::now();
        while t.rows.len() != 2 && from.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, true, None);
            draw_asked(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        let listed_in = from.elapsed();
        let watch_shown = watch_of(&t);
        let listed = t.rows.len();
        drop(t);
        assert!(listed_in < Duration::from_millis(500), "listed after {listed_in:?}");
        assert_eq!((listed_hidden, listed), (1, 2));
        assert!(shown_first.is_some());
        assert_eq!((watch_hidden, watch_shown), (shown_first, shown_first));
    }

    #[test]
    fn a_file_written_over_does_not_walk_the_folders_below_again() {
        use std::io::Write;
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_log_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let sub = base.join("sub");
        std::fs::create_dir_all(&sub).unwrap();
        let (log, deep) = (base.join("log.txt"), sub.join("deep.txt"));
        std::fs::write(&log, "x").unwrap();
        std::fs::write(&deep, "x").unwrap();
        let mut t = {
            let _guard = crate::test_lock();
            Tab::new(&ctx, base.clone(), ViewMode::Details)
        };
        let opts = ListOptions { show_hidden: false, show_system: false, folder_sizes: true };
        t.toggle_subfolders();
        let start = Instant::now();
        while !(t.index_of(&deep).is_some() && t.settled()) && start.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let i = t.index_of(&deep).unwrap();
        t.click(i, false, false);
        let walk = t.walk.as_ref().map(|w| Arc::as_ptr(&w.results));
        let size_of = |t: &Tab| t.entries.iter().find(|e| e.path == log).map(|e| e.size);
        // A log written to where it is, as the app polls (once a second).
        let mut walked_again = false;
        let start = Instant::now();
        let mut n = 0u64;
        while start.elapsed() < Duration::from_secs(6) {
            n += 1;
            let mut f = std::fs::OpenOptions::new().append(true).open(&log).unwrap();
            f.write_all(b"y").unwrap();
            drop(f);
            t.poll(&opts, true, None);
            walked_again |= t.renewing() || t.walk.as_ref().map(|w| Arc::as_ptr(&w.results)) != walk;
            std::thread::sleep(Duration::from_millis(1000));
        }
        let settle = Instant::now();
        while !t.settled() && settle.elapsed() < Duration::from_secs(5) {
            t.poll(&opts, false, None);
            std::thread::sleep(Duration::from_millis(10));
        }
        let seen = (walked_again, size_of(&t).is_some_and(|s| s > 1 && s <= 1 + n), t.cursor_path(), t.sel.set.clone(), t.index_of(&deep).is_some());
        std::fs::remove_dir_all(&base).unwrap();
        assert_eq!(seen, (false, true, Some(deep.clone()), HashSet::from([deep.clone()]), true));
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
