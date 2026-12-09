//! Background file operations (copy / move / recycle / delete) with progress
//! reporting and cancellation. A name already in another folder is asked
//! about (`Clash`): overwritten (folders merged), kept as `name (2)`, or
//! skipped. Copies into the source's own folder are always `name (2)`, ...

use crate::fsutil;
use crate::i18n::tr;
use crate::platform::{DriveAsk, PathAsks};
use std::collections::{HashMap, HashSet};
use std::fmt::Display;
use std::ffi::c_void;
use std::fs::{self, OpenOptions};
use std::os::windows::fs::{FileTimesExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::Storage::FileSystem::{CopyFileExW, SetFileAttributesW, FILE_FLAG_BACKUP_SEMANTICS, FILE_WRITE_ATTRIBUTES};

pub mod unfinished;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OpKind {
    Copy,
    Move,
    Trash,
    Delete,
}

#[derive(Default)]
pub struct Progress {
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub total_items: u64,
    pub done_items: u64,
    pub current: String,
    pub finished: bool,
    pub errors: Vec<String>,
    /// Items the Recycle Bin did not take (with why), for asking whether to
    /// delete them permanently instead.
    pub not_trashed: Vec<(PathBuf, String)>,
    /// Each item being copied, moved or deleted (source and target), with
    /// its bytes: shown on the item in the listing, which takes no other
    /// operation meanwhile.
    pub busy: Vec<Busy>,
    /// A name already in the target folder: the job waits for `answer`.
    pub clash: Option<Clash>,
    pub answer: Option<(Choice, bool)>,
    /// The items chosen (and the job's sources) left out.
    pub skipped: usize,
    /// The items moved by renaming them (source, target): never busy.
    pub renamed: Vec<(PathBuf, PathBuf)>,
}

/// What to do with an item whose name is already in the target folder.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Choice {
    /// Replace the file; merge a folder into the one there.
    Overwrite,
    /// Copy it as `name (2)`.
    KeepBoth,
    Skip,
}

/// An item whose name is already in the target folder.
#[derive(Clone, Debug)]
pub struct Clash {
    pub target: PathBuf,
    pub src_dir: bool,
    pub target_dir: bool,
    /// More clashes may follow (offer to answer them all at once).
    pub more: bool,
    /// The operation's only item, a file: skipping it is cancelling.
    pub alone: bool,
    /// The size and time of change of each, if a file (looked up once, not
    /// in every frame the question is shown).
    pub src_file: Option<(u64, Option<std::time::SystemTime>)>,
    pub target_file: Option<(u64, Option<std::time::SystemTime>)>,
    /// The name is not there yet but to be taken by this item, another of
    /// those chosen (`target_dir` and `target_file` are of it).
    pub chosen: Option<PathBuf>,
}

impl Clash {
    /// A file and a folder: neither replaces the other.
    pub fn can_overwrite(&self) -> bool {
        self.src_dir == self.target_dir
    }
}

/// What a busy item is to its job.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    CopyFrom,
    MoveFrom,
    /// The copy being made.
    Target,
    /// Going to the Recycle Bin or being deleted.
    Remove,
}

/// Where an item of a job stands.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemState {
    Waiting,
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Clone)]
pub struct Busy {
    pub path: PathBuf,
    pub role: Role,
    /// Something went wrong with this item.
    pub failed: bool,
    pub total: u64,
    pub done: u64,
    /// Not finished yet (a finished item takes operations again at once,
    /// while the rest of the job goes on).
    pub active: bool,
    /// Which item of the job (a source and its target share it).
    pub item: usize,
    /// The user called this item off.
    pub cancel: bool,
}

impl Busy {
    fn fraction(&self) -> f32 {
        if !self.active && !self.cancel && !self.failed {
            1.0
        } else if self.total > 0 {
            (self.done as f32 / self.total as f32).min(1.0)
        } else {
            0.0
        }
    }
}

/// One item of a running job, for the list of the job's items.
pub struct JobItem {
    pub path: PathBuf,
    pub fraction: f32,
    pub state: ItemState,
}

static NEXT_JOB: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// How many times an item of a job was called off (`Job::cancel_item`), of
/// any job: a folder being deleted looks at it between its items, an atomic
/// read, and at its own item (under its job's lock) only once it changed
/// (see `Worker::called_off`).
static CALLED_OFF: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// The items every running job works on, with how far along each is (0..1).
/// Kept for all windows; set once a frame.
static BUSY: Mutex<Vec<(PathBuf, f32, Role)>> = Mutex::new(Vec::new());

pub fn set_busy(items: Vec<(PathBuf, f32, Role)>) {
    if let Ok(mut b) = BUSY.lock() {
        *b = items;
    }
}

/// How far along a running job is with `path` (or the folder it is in),
/// if one is working on it.
pub fn busy_of(path: &Path) -> Option<f32> {
    busy_info(path).map(|(f, _)| f)
}

/// As `busy_of`, with what the item is to its job.
pub fn busy_info(path: &Path) -> Option<(f32, Role)> {
    #[cfg(test)]
    if let Some(found) = TEST_BUSY.with(|t| t.borrow().as_ref().map(|b| find_busy(b, path))) {
        return found;
    }
    let b = BUSY.lock().ok()?;
    find_busy(&b, path)
}

fn find_busy(b: &[(PathBuf, f32, Role)], path: &Path) -> Option<(f32, Role)> {
    if b.is_empty() {
        return None;
    }
    b.iter().find(|(p, ..)| p == path).or_else(|| b.iter().find(|(p, ..)| path.starts_with(p))).map(|(_, f, r)| (*f, *r))
}

// The items busy for a test's thread alone, in place of `BUSY` (which the
// UI tests running alongside set every frame).
#[cfg(test)]
thread_local! {
    static TEST_BUSY: std::cell::RefCell<Option<Vec<(PathBuf, f32, Role)>>> = const { std::cell::RefCell::new(None) };
}

/// Makes `items` the busy ones for this thread (`None`: back to `BUSY`).
#[cfg(test)]
pub fn set_busy_here(items: Option<Vec<(PathBuf, f32, Role)>>) {
    TEST_BUSY.with(|t| *t.borrow_mut() = items);
}

// Files whose copy waits (until taken out, or called off), for a test to
// act while a job is under way.
#[cfg(test)]
static TEST_HOLD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

// Files whose copy calls the job off once under way (some bytes written,
// within `CopyFileExW`).
#[cfg(test)]
static TEST_CANCEL_IN: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

// Files whose copy waits once under way (some bytes written, within
// `CopyFileExW`) until taken out, or called off, with whether it waits: what
// is there then is what a process ended meanwhile leaves.
#[cfg(test)]
static TEST_PAUSE_IN: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn test_pause(src: &Path, mut off: impl FnMut() -> bool) {
    let paused = || TEST_PAUSE_IN.lock().unwrap().iter_mut().find(|(p, _)| p == src).map(|(_, waits)| *waits = true).is_some();
    while !off() && paused() {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

// Files whose copy, once written aside, finds what is aside held open (not
// to be deleted, as a virus scanner might hold it) for the time paired with
// it.
#[cfg(test)]
static TEST_HELD_ASIDE: Mutex<Vec<(PathBuf, std::time::Duration)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn test_held_aside(src: &Path, tmp: &Path) {
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
    let Some(held) = TEST_HELD_ASIDE.lock().unwrap().iter().find(|(p, _)| p == src).map(|(_, d)| *d) else { return };
    let f = OpenOptions::new().read(true).share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE).open(tmp).unwrap();
    std::thread::spawn(move || {
        std::thread::sleep(held);
        drop(f);
    });
}

// Files whose copy panics as it is about to start (as a bug in the job
// would), with whether it holds the job's progress then (poisoning it).
#[cfg(test)]
static TEST_PANIC_IN: Mutex<Vec<(PathBuf, bool)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn test_panic(src: &Path, progress: &Mutex<Progress>) {
    let Some(held) = TEST_PANIC_IN.lock().unwrap().iter().find(|(p, _)| p == src).map(|(_, held)| *held) else { return };
    let _held = held.then(|| progress.lock().unwrap());
    panic!("a test's panic copying {}", src.display());
}

/// Makes the copy of `file` panic (see `TEST_PANIC_IN`), holding the job's
/// progress or not (`None`: not to panic).
#[cfg(test)]
pub fn panic_in(file: &Path, held: Option<bool>) {
    let mut p = TEST_PANIC_IN.lock().unwrap();
    p.retain(|(f, _)| f != file);
    if let Some(held) = held {
        p.push((file.to_path_buf(), held));
    }
}

/// Makes the copy of `file`, or its removal from a folder being deleted,
/// wait once under way until called off (see `TEST_PAUSE_IN`); `false`: lets
/// it go on.
#[cfg(test)]
pub fn pause_in(file: &Path, on: bool) {
    let mut p = TEST_PAUSE_IN.lock().unwrap();
    p.retain(|(f, _)| f != file);
    if on {
        p.push((file.to_path_buf(), false));
    }
}

/// Whether the copy or removal of `file` waits under way (see `pause_in`).
#[cfg(test)]
pub fn paused_in(file: &Path) -> bool {
    TEST_PAUSE_IN.lock().unwrap().iter().any(|(f, waits)| f == file && *waits)
}

// Sources whose move finds a file (`true`: a folder holding one) made at
// the path paired with it, just before it is moved (each once, in turn): as
// if another program had made it meanwhile.
#[cfg(test)]
static TEST_APPEAR: Mutex<Vec<(PathBuf, PathBuf, bool)>> = Mutex::new(Vec::new());

#[cfg(test)]
fn test_appear(src: &Path) {
    let mut a = TEST_APPEAR.lock().unwrap();
    if let Some(i) = a.iter().position(|(s, ..)| s == src) {
        let (_, path, folder) = a.remove(i);
        if folder {
            fs::create_dir(&path).unwrap();
            fs::write(path.join("y.txt"), b"made meanwhile").unwrap();
        } else {
            fs::write(path, b"made meanwhile").unwrap();
        }
    }
}

pub struct Job {
    pub id: u64,
    pub kind: OpKind,
    pub count: usize,
    pub progress: Arc<Mutex<Progress>>,
    pub cancel: Arc<AtomicBool>,
}

impl Job {
    /// The job's progress, as its thread left it: one that panicked holding
    /// it (poisoned) too (see `Done`), not to panic in turn (the UI asks it
    /// every frame).
    pub fn lock(&self) -> MutexGuard<'_, Progress> {
        self.progress.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The items this job works on, with how far along each is.
    pub fn busy(&self) -> Vec<(PathBuf, f32, Role)> {
        let p = self.lock();
        p.busy.iter().filter(|b| b.active && !b.cancel).map(|b| (b.path.clone(), b.fraction(), b.role)).collect()
    }


    /// Every item of the job (by its source), in order, finished ones too
    /// (the list keeps its rows where they are).
    pub fn items(&self) -> Vec<JobItem> {
        let p = self.lock();
        let mut seen = std::collections::HashSet::new();
        p.busy
            .iter()
            .filter(|b| seen.insert(b.item))
            .map(|b| {
                let state = if b.cancel {
                    ItemState::Cancelled
                } else if !b.active && b.failed {
                    ItemState::Failed
                } else if !b.active {
                    ItemState::Done
                } else if b.done > 0 {
                    ItemState::Running
                } else {
                    ItemState::Waiting
                };
                JobItem { path: b.path.clone(), fraction: b.fraction(), state }
            })
            .collect()
    }

    /// Calls off the item `path` belongs to (its source or target, or
    /// something inside a folder being copied). Returns whether this job
    /// had it.
    pub fn cancel_item(&self, path: &Path) -> bool {
        let mut p = self.lock();
        let items: Vec<usize> = p.busy.iter().filter(|b| b.active && (b.path == path || path.starts_with(&b.path))).map(|b| b.item).collect();
        for b in p.busy.iter_mut() {
            if items.contains(&b.item) {
                b.cancel = true;
            }
        }
        // Counted as the job's lock is held: once it sees the count change,
        // the job sees the item called off.
        if !items.is_empty() {
            CALLED_OFF.fetch_add(1, Ordering::Relaxed);
        }
        !items.is_empty()
    }

    /// The name the job is waiting on, if any.
    pub fn clash(&self) -> Option<Clash> {
        self.lock().clash.clone()
    }

    /// Answers the clash the job waits on; `all` answers the ones that
    /// follow too.
    pub fn answer(&self, choice: Choice, all: bool) {
        let mut p = self.lock();
        if p.clash.take().is_some() {
            p.answer = Some((choice, all));
        }
    }

    pub fn fraction(&self) -> f32 {
        let p = self.lock();
        if p.total_bytes > 0 {
            p.done_bytes as f32 / p.total_bytes as f32
        } else if p.total_items > 0 {
            p.done_items as f32 / p.total_items as f32
        } else {
            0.0
        }
    }
}

pub fn start(
    kind: OpKind,
    sources: Vec<PathBuf>,
    dest: Option<PathBuf>,
    ctx: egui::Context,
) -> Job {
    start_holding(kind, sources, dest, ctx, None)
}

/// As `start`, the folder `held` holding the sources (dropped by 7-Zip,
/// see `shell::Held`) removed on the job's thread as it ends, before it is
/// told done: FileR closing once its jobs are done waits for that too.
/// What of them could not be held (`Held::missed`, gone with 7-Zip's
/// folder) is among the job's errors from the start: told as it ends,
/// which a message as it dropped would give way to at once (#602).
pub fn start_holding(kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>, ctx: egui::Context, held: Option<crate::shell::Held>) -> Job {
    let missed = held.as_ref().map(crate::shell::Held::missed).unwrap_or_default();
    let errors = missed.iter().map(|p| format!("{}: {}", p.display(), tr("drag.not_held"))).collect();
    let progress = Arc::new(Mutex::new(Progress { errors, ..Progress::default() }));
    let cancel = Arc::new(AtomicBool::new(false));
    let count = sources.len();
    let done = Done { progress: progress.clone(), ctx: ctx.clone(), panicked: tr("job.panicked") };
    let mut worker = Worker {
        progress: progress.clone(),
        cancel: cancel.clone(),
        ctx,
        last_repaint: Instant::now(),
        current: Vec::new(),
        policy: None,
        merge_policy: None,
        kept: Vec::new(),
        copied_from: None,
        copied_to: None,
        items: 0,
        called_off_seen: 0,
        records: unfinished::store(),
        asks: job_asks(&sources, dest.as_deref()),
        held: held.as_ref().map(|h| h.dirs().to_vec()).unwrap_or_default(),
    };
    std::thread::spawn(move || {
        // Dropped last, however the job ends.
        let _done = done;
        // Let go before it, removed on a thread of its own should the job
        // panic.
        let held = held;
        match kind {
            OpKind::Copy | OpKind::Move => {
                if let Some(dest) = dest {
                    worker.transfer(&sources, &dest, kind == OpKind::Move);
                }
            }
            OpKind::Trash => worker.trash(&sources),
            OpKind::Delete => worker.delete(&sources),
        }
        if let Some(h) = held {
            h.remove_now();
        }
    });
    Job {
        id: NEXT_JOB.fetch_add(1, Ordering::Relaxed),
        kind,
        count,
        progress,
        cancel,
    }
}

/// The asks of a job of `sources` (into `dest`), see `Worker::ask`: its
/// drives looked at once, which opens nothing.
fn job_asks(sources: &[PathBuf], dest: Option<&Path>) -> PathAsks {
    let places = sources.iter().map(PathBuf::as_path).chain(dest);
    #[cfg(test)]
    if let Some(asks) = TEST_ASKS.with(std::cell::Cell::get) {
        return PathAsks::of_any_in(asks, places);
    }
    PathAsks::of_any(places)
}

// The asks the jobs a test starts on its thread take, in place of the
// process's: those of a process of the test's own, which it ends.
#[cfg(test)]
thread_local! {
    static TEST_ASKS: std::cell::Cell<Option<&'static crate::platform::DriveAsks>> = const { std::cell::Cell::new(None) };
}

/// The jobs this test starts on its thread take the asks of `asks` (`None`:
/// those of the process).
#[cfg(test)]
pub fn ask_in(asks: Option<&'static crate::platform::DriveAsks>) {
    TEST_ASKS.with(|a| a.set(asks));
}

/// Tells a job done as its thread ends, however it ends (#560): a panic (a
/// bug) too, told as an error, or the job would run on for good, FileR
/// waiting for it (to close once the jobs are done, to restart for an
/// update, to let Windows shut down). Dropped once what the job held is let
/// go (a name taken for a file written aside, see `Writing`) and its record
/// taken away (see `unfinished::Recorded`).
struct Done {
    progress: Arc<Mutex<Progress>>,
    ctx: egui::Context,
    /// What a panic is told as (looked up beforehand, not while unwinding).
    panicked: String,
}

impl Drop for Done {
    fn drop(&mut self) {
        // Poisoned by the panic, if the job held it then: as it was left.
        let mut p = self.progress.lock().unwrap_or_else(PoisonError::into_inner);
        if std::thread::panicking() {
            let panicked = std::mem::take(&mut self.panicked);
            let error = if p.current.is_empty() { panicked } else { format!("{}: {panicked}", p.current) };
            p.errors.push(error);
            p.clash = None;
            // What it had not done is not done: it takes operations again.
            for b in p.busy.iter_mut().filter(|b| b.active) {
                b.active = false;
                b.failed = true;
            }
        }
        p.finished = true;
        // Cleared before it is let go, so whoever sees it finished sees it
        // whole. Taken as the thread panics, the guard does not poison it
        // again as it drops.
        self.progress.clear_poison();
        drop(p);
        self.ctx.request_repaint();
    }
}

struct Worker {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
    last_repaint: Instant,
    /// Indices in `Progress::busy` of the item being worked on.
    current: Vec<usize>,
    /// The answer given for every clash.
    policy: Option<Choice>,
    /// The answer given for every clash inside a folder merged into
    /// another of the items chosen: only until that is done.
    merge_policy: Option<Choice>,
    /// Sources inside a moved folder that were skipped: they stay.
    kept: Vec<PathBuf>,
    /// What the item being worked on has copied (with whether a folder),
    /// each folder before what it holds: only that is removed. Its sources
    /// (`Some` for a move: removed once moved) and its targets (`Some` for
    /// an item not over another: removed once called off).
    copied_from: Option<Vec<(PathBuf, bool)>>,
    copied_to: Option<Vec<(PathBuf, bool)>>,
    /// The items registered in `Progress::busy` so far (the next one's
    /// number).
    items: usize,
    /// `CALLED_OFF` as it was before the item being removed was looked at
    /// (see `called_off`).
    called_off_seen: u64,
    /// Where the job records the folder it writes into (#561).
    records: Option<Arc<unfinished::Store>>,
    /// The asks of the job's places (see `ask`).
    asks: PathAsks,
    /// The folders holding the sources (dropped by 7-Zip, see
    /// `shell::Held`): gone once the job ends.
    held: Vec<PathBuf>,
}

impl Worker {
    /// `src` is held for the job (see `held`).
    fn is_held(&self, src: &Path) -> bool {
        src.parent().is_some_and(|p| self.held.iter().any(|h| h == p))
    }

    /// Called off: by the user, or by FileR ending, which nothing more is
    /// begun for (see `ask`): a file being copied stops at once.
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed) || self.asks.ending()
    }

    /// One ask of the job's places (a file copied, a folder made or read,
    /// an item removed...), the end of the process held off meanwhile (see
    /// `platform::PathAsks`): a job's thread ended with its process in the
    /// middle of one on Google Drive's drive would leave the process behind
    /// for good (#555). `None` once FileR is ending: nothing more is begun.
    /// It may be held while the job asks about a clash: FileR ending, that
    /// is called off at once (`cancelled`).
    fn ask(&self) -> Option<DriveAsk<'static>> {
        self.asks.ask()
    }

    fn tick(&mut self) {
        if self.last_repaint.elapsed().as_millis() > 100 {
            self.ctx.request_repaint();
            self.last_repaint = Instant::now();
        }
    }

    fn error(&self, path: &Path, e: impl Display) {
        self.progress
            .lock()
            .unwrap()
            .errors
            .push(format!("{}: {}", path.display(), e));
    }

    fn set_current(&self, path: &Path) {
        self.progress.lock().unwrap().current = fsutil::display_name(path);
    }

    fn add_bytes(&mut self, n: u64) {
        {
            let mut p = self.progress.lock().unwrap();
            p.done_bytes += n;
            for &i in &self.current {
                if let Some(b) = p.busy.get_mut(i) {
                    b.done += n;
                }
            }
        }
        self.tick();
    }

    /// Registers the paths of one item (source, and target for a copy);
    /// returns their indices.
    fn mark_busy(&mut self, paths: &[(&Path, Role)], total: u64) -> Vec<usize> {
        let item = self.items;
        self.items += 1;
        let mut p = self.progress.lock().unwrap();
        paths
            .iter()
            .map(|(path, role)| {
                p.busy.push(Busy { path: path.to_path_buf(), role: *role, failed: false, total, done: 0, active: true, item, cancel: false });
                p.busy.len() - 1
            })
            .collect()
    }

    /// Something went wrong with item `ids`.
    fn fail_busy(&self, ids: &[usize]) {
        let mut p = self.progress.lock().unwrap();
        for &i in ids {
            if let Some(b) = p.busy.get_mut(i) {
                b.failed = true;
            }
        }
    }

    /// The user called off the item `ids` (or, without ids, the item being
    /// worked on).
    fn item_cancelled(&self, ids: Option<&[usize]>) -> bool {
        let p = self.progress.lock().unwrap();
        ids.unwrap_or(&self.current).iter().any(|&i| p.busy.get(i).is_some_and(|b| b.cancel))
    }

    /// Whether the user called off the job, or the item being removed
    /// (`seen`: `CALLED_OFF` as last looked at), looked at between the items
    /// of a folder being deleted (see `removal`): atomic reads, the item
    /// itself (under the job's lock) only once an item was called off since.
    /// Called off, it is so each time asked after.
    fn called_off(&self, seen: &mut u64) -> bool {
        if self.cancel.load(Ordering::Relaxed) {
            return true;
        }
        let now = CALLED_OFF.load(Ordering::Relaxed);
        if now == *seen {
            return false;
        }
        if self.item_cancelled(None) {
            return true;
        }
        *seen = now;
        false
    }

    /// Leaves the rest of a called-off item out of the job's total.
    fn drop_rest(&self, ids: &[usize]) {
        let mut p = self.progress.lock().unwrap();
        if let Some(b) = ids.first().and_then(|&i| p.busy.get(i)) {
            let rest = b.total.saturating_sub(b.done);
            p.total_bytes = p.total_bytes.saturating_sub(rest);
        }
    }

    /// The item is done (or failed): it takes operations again.
    fn finish_busy(&mut self, ids: &[usize]) {
        let mut p = self.progress.lock().unwrap();
        for &i in ids {
            if let Some(b) = p.busy.get_mut(i) {
                b.active = false;
            }
        }
        drop(p);
        self.current.clear();
        self.ctx.request_repaint();
    }

    fn add_item(&mut self) {
        self.progress.lock().unwrap().done_items += 1;
        self.tick();
    }

    /// What to do with `src`, whose name `target` already has. None: the
    /// job was cancelled while asking.
    /// With `each`, inside a folder merged into another of the items
    /// chosen: what was answered for all outside is not, and what is
    /// answered for all is so only inside it (`merge_policy`).
    fn resolve(&mut self, src: &Path, target: &Path, each: bool, more: bool, alone: bool) -> Option<Choice> {
        self.resolve_as(src, target, None, each, more, alone)
    }

    /// `resolve`, with `target` to be what `chosen` is (another chosen item
    /// of the same name, to be copied there first). That is asked about
    /// each time: answered for all, it would overwrite one chosen item with
    /// another unasked.
    fn resolve_as(&mut self, src: &Path, target: &Path, chosen: Option<&Path>, each: bool, more: bool, alone: bool) -> Option<Choice> {
        let more = more && chosen.is_none();
        let existing = chosen.unwrap_or(target);
        let is_dir = |p: &Path| fs::symlink_metadata(fsutil::verbatim(p)).map(|m| fsutil::is_dir_md(&m)).unwrap_or(false);
        let file = |p: &Path| fs::metadata(fsutil::verbatim(p)).ok().filter(|m| m.is_file()).map(|m| (m.len(), m.modified().ok()));
        let clash = Clash {
            target: target.to_path_buf(),
            src_dir: is_dir(src),
            target_dir: is_dir(existing),
            more,
            alone,
            src_file: file(src),
            // Being written aside by another job: as written so far.
            target_file: file(existing).or_else(|| writing(existing).and_then(|a| file(&a))),
            chosen: chosen.map(Path::to_path_buf),
        };
        let policy = if chosen.is_some() {
            None
        } else if each {
            self.merge_policy
        } else {
            self.policy
        };
        let choice = match policy {
            Some(c) => c,
            None => {
                {
                    let mut p = self.progress.lock().unwrap();
                    p.answer = None;
                    p.clash = Some(clash.clone());
                }
                self.ctx.request_repaint();
                loop {
                    if self.cancelled() {
                        self.progress.lock().unwrap().clash = None;
                        return None;
                    }
                    let answer = self.progress.lock().unwrap().answer.take();
                    if let Some((c, all)) = answer {
                        if all && chosen.is_none() {
                            if each {
                                self.merge_policy = Some(c);
                            } else {
                                self.policy = Some(c);
                            }
                        }
                        self.ctx.request_repaint();
                        break c;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(20));
                }
            }
        };
        // Overwriting for all: a file and a folder are kept both instead.
        Some(if choice == Choice::Overwrite && !clash.can_overwrite() { Choice::KeepBoth } else { choice })
    }

    /// Counts a skipped item inside a folder as done.
    fn skip_inside(&mut self, src: &Path) {
        let bytes: u64 = fsutil::walked_by(self.asks.clone(), walkdir::WalkDir::new(fsutil::verbatim(src)).follow_links(false).into_iter())
            .filter(|e| e.file_type().is_file())
            .map(|e| e.metadata().map(|m| m.len()).unwrap_or(0))
            .sum();
        self.add_bytes(bytes);
        self.kept.push(src.to_path_buf());
    }

    /// Counts what is to be copied; returns the bytes of each source.
    fn scan(&mut self, sources: &[PathBuf]) -> Vec<u64> {
        let (mut items, mut bytes) = (0u64, 0u64);
        let mut each = Vec::with_capacity(sources.len());
        for s in sources {
            let mut b = 0u64;
            for e in fsutil::walked_by(self.asks.clone(), walkdir::WalkDir::new(fsutil::verbatim(s)).follow_links(false).into_iter()) {
                if self.cancelled() {
                    return each;
                }
                items += 1;
                if e.file_type().is_file() {
                    b += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
            bytes += b;
            each.push(b);
        }
        let mut p = self.progress.lock().unwrap();
        p.total_items += items;
        p.total_bytes += bytes;
        each
    }

    fn transfer(&mut self, sources: &[PathBuf], dest: &Path, mv: bool) {
        // (source, target, replace, merged into another chosen item)
        let mut pending: Vec<(PathBuf, PathBuf, bool, bool)> = Vec::new();
        // An item of another folder may have the name of one before it, not
        // copied yet: its name is taken as if it were there. By the name in
        // lower case, as `fsutil::same_spelling` compares (all go to `dest`),
        // but in a folder that tells case apart.
        let mut taken: HashMap<String, PathBuf> = HashMap::new();
        let Some(told_apart) = self.ask().map(|_ask| fsutil::case_sensitive(dest)) else { return };
        let key = |p: &Path| {
            let name = p.file_name().unwrap_or_default().to_string_lossy();
            if told_apart { name.into_owned() } else { name.to_lowercase() }
        };
        for (n, src) in sources.iter().enumerate() {
            if self.cancelled() {
                return;
            }
            let Some(name) = src.file_name() else { continue };
            // Where it goes is found out as one ask.
            let Some(_ask) = self.ask() else { return };
            // The same place spelled otherwise is the same too: merged into
            // itself, a folder would go when the source is removed.
            let same = src.parent().is_some_and(|p| fsutil::same_place(p, dest));
            if mv && same {
                continue;
            }
            // Given by a short (8.3) name, a folder is seen by its long one.
            let real = fs::symlink_metadata(fsutil::verbatim(src)).ok().filter(|m| entry_of(m) == Entry::Folder).and_then(|_| fs::canonicalize(fsutil::verbatim(src)).ok());
            if fsutil::is_within(dest, src) || real.is_some_and(|r| fsutil::is_within(dest, &r)) {
                self.error(src, tr("error.into_itself"));
                continue;
            }
            let is_dir = fs::symlink_metadata(fsutil::verbatim(src))
                .map(|m| fsutil::is_dir_md(&m))
                .unwrap_or(false);
            let first = dest.join(name);
            let before = taken.get(&key(&first)).cloned();
            // A name another job is writing a file aside for is taken too,
            // as it would be with the file under it.
            let unique = |taken: &HashMap<String, PathBuf>| {
                fsutil::unique_target_but(dest, &name.to_string_lossy(), is_dir, |p| taken.contains_key(&key(p)) || writing(p).is_some())
            };
            let mut replace = false;
            // A name taken after it was looked at (by another program, say)
            // is not replaced: asked about as a clash then, or, kept both,
            // another name is found.
            let (mut kept_both, mut taken_meanwhile) = (false, 0);
            let target = loop {
                let target = if kept_both || same || (before.is_none() && fs::symlink_metadata(fsutil::verbatim(&first)).is_err() && writing(&first).is_none()) {
                    unique(&taken)
                } else {
                    let more = is_dir || n + 1 < sources.len();
                    let choice = self.resolve_as(src, &first, before.as_deref(), false, more, !is_dir && sources.len() == 1);
                    match Placed::of(choice, &first, || unique(&taken)) {
                        Placed::Cancelled => return,
                        Placed::Skipped => {
                            self.progress.lock().unwrap().skipped += 1;
                            break None;
                        }
                        Placed::At(target, over) => {
                            replace = over;
                            kept_both = !over;
                            target
                        }
                    }
                };
                // A folder merged into one there is moved item by item. Only
                // on another drive is a move copied and the source removed: a
                // file in use would leave the source half removed. Over an
                // item not copied yet, it is copied after it.
                if !mv || (replace && (is_dir || before.is_some())) {
                    break Some(target);
                }
                #[cfg(test)]
                test_appear(src);
                // A name another job writes a file aside for is taken (that
                // job would fail once all is copied): not moved to, as a
                // copy is not written there.
                let moved = if writing(&target).is_some() {
                    Err(std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32))
                } else if replace {
                    replace_file(src, &target)
                } else {
                    fsutil::rename_no_replace(src, &target)
                };
                match moved {
                    Ok(()) => {
                        self.progress.lock().unwrap().renamed.push((src.clone(), target));
                        self.add_item();
                        break None;
                    }
                    Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE as i32) => break Some(target),
                    Err(e) if !replace && e.kind() == std::io::ErrorKind::AlreadyExists && taken_meanwhile < 2 => taken_meanwhile += 1,
                    Err(e) => {
                        self.error(src, e);
                        break None;
                    }
                }
            };
            let Some(target) = target else {
                continue;
            };
            taken.insert(key(&target), src.clone());
            pending.push((src.clone(), target, replace, replace && before.is_some()));
        }

        let srcs: Vec<PathBuf> = pending.iter().map(|(s, ..)| s.clone()).collect();
        let sizes = self.scan(&srcs);
        // Every item waits with an empty bar until its turn.
        let from = if mv { Role::MoveFrom } else { Role::CopyFrom };
        let ids: Vec<Vec<usize>> = pending
            .iter()
            .zip(sizes.iter().chain(std::iter::repeat(&0)))
            .map(|((s, t, ..), &n)| self.mark_busy(&[(s, from), (t, Role::Target)], n))
            .collect();
        // Written into from here on (what was moved by renaming alone is
        // whole where it is): cut short with its process, the job leaves
        // its targets half written, told where at the next start (#561).
        // Recorded once, not for each file; taken away as the job ends. A
        // folder held for the job is not told of as moved from: it goes
        // once the job ends, or as the next FileR starts (#599).
        let recorded = self
            .records
            .as_ref()
            .filter(|_| !pending.is_empty() && !self.cancelled())
            .map(|r| r.add(unfinished::Record::new(dest, mv, pending.iter().map(|(_, t, ..)| t.as_path()), srcs.iter().filter(|s| !self.is_held(s)).map(PathBuf::as_path))));
        let _recorded = JobRecord(recorded, self.asks.clone());

        for ((src, target, replace, each), ids) in pending.into_iter().zip(ids) {
            if self.cancelled() {
                return;
            }
            // Called off while waiting: skipped.
            if self.item_cancelled(Some(&ids)) {
                self.drop_rest(&ids);
                self.finish_busy(&ids);
                continue;
            }
            self.current = ids.clone();
            self.kept.clear();
            self.copied_from = mv.then(Vec::new);
            self.copied_to = (!replace).then(Vec::new);
            self.merge_policy = None;
            let ok = self.copy_tree(&src, &src, &target, replace, each);
            let (from, to) = (self.copied_from.take(), self.copied_to.take());
            // Called off while copying (the item or the whole job): what
            // was copied goes; the source stays. What was there before
            // (overwritten or merged into) stays too.
            if self.cancelled() || self.item_cancelled(None) {
                if let Some(to) = to {
                    remove_copied(&self.asks, to.iter().map(|(t, folder)| (t.as_path(), *folder)), &[]);
                }
                self.drop_rest(&ids);
                self.finish_busy(&ids);
                continue;
            }
            if !ok {
                self.fail_busy(&ids);
            }
            // A move is done once the source is gone: what was copied of it
            // (what came into it meanwhile, or was skipped, stays).
            if let Some(from) = from.filter(|_| ok && !self.cancelled()) {
                let left = remove_copied(&self.asks, from.iter().map(|(s, folder)| (s.as_path(), *folder)), &self.kept);
                if !left.is_empty() {
                    for (path, e) in left {
                        self.error(&path, e);
                    }
                    self.fail_busy(&ids);
                }
            }
            self.finish_busy(&ids);
        }
    }

    /// Copies `src` to `dst`. With `replace`, `dst` may be there already: a
    /// file is replaced, a folder merged into (its clashes asked about;
    /// with `each`, whatever was answered for all: it is another of the
    /// items chosen). `src` is in the chosen `item` (or is it).
    fn copy_tree(&mut self, item: &Path, src: &Path, dst: &Path, replace: bool, each: bool) -> bool {
        if self.cancelled() || self.item_cancelled(None) {
            return false;
        }
        // A file is copied as one ask; a folder is made and read as one,
        // and each item in it is another.
        let Some(ask) = self.ask() else { return false };
        let md = match fs::symlink_metadata(fsutil::verbatim(src)) {
            Ok(m) => m,
            Err(e) => {
                self.error(src, e);
                return false;
            }
        };
        self.set_current(src);
        if md.file_type().is_symlink() {
            self.error(src, tr("error.symlink_skipped"));
            return false;
        }
        if entry_of(&md) == Entry::Folder {
            let merge = replace && fs::symlink_metadata(fsutil::verbatim(dst)).is_ok_and(|m| entry_of(&m) == Entry::Folder);
            if !merge {
                if let Err(e) = fs::create_dir(fsutil::verbatim(dst)) {
                    self.error(dst, e);
                    return false;
                }
            }
            self.record_copied(src, dst, true);
            self.add_item();
            let rd = match fsutil::items_by(self.asks.clone(), &fsutil::verbatim(src)) {
                Ok(rd) => rd,
                Err(e) => {
                    self.error(src, e);
                    return false;
                }
            };
            let mut ok = true;
            // The names written here, in lower case: from a folder that
            // tells case apart, `T.txt` comes to the `t.txt` just copied
            // where `dst` does not. Not written over, as a copy into a
            // folder made here would not be.
            let mut written: HashSet<String> = HashSet::new();
            let lower = |p: &Path| p.file_name().unwrap_or_default().to_string_lossy().to_lowercase();
            let told_apart = merge && fsutil::case_sensitive(dst);
            drop(ask);
            for e in rd {
                let Some(ask) = self.ask() else { return false };
                let child = src.join(e.file_name());
                let mut target = dst.join(e.file_name());
                let mut child_replace = false;
                if merge && (fs::symlink_metadata(fsutil::verbatim(&target)).is_ok() || writing(&target).is_some()) {
                    if !told_apart && written.contains(&lower(&target)) {
                        self.error(&child, std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32));
                        ok = false;
                        continue;
                    }
                    // Merged into the item itself (`x\f\f` merged into
                    // `x\f`, its `f` into `x\f\f`): it would be written into
                    // as it is read. Not asked: only what was answered for
                    // all, keeping both or skipping, goes on.
                    let choice = if merges_into(&child, &target, item) {
                        match if each { self.merge_policy } else { self.policy } {
                            Some(c @ (Choice::KeepBoth | Choice::Skip)) => Some(c),
                            _ => {
                                self.error(&child, tr("error.into_itself"));
                                ok = false;
                                continue;
                            }
                        }
                    } else {
                        self.resolve(&child, &target, each, true, false)
                    };
                    let unique = || {
                        let is_dir = e.metadata().is_ok_and(|m| fsutil::is_dir_md(&m));
                        fsutil::unique_target_but(dst, &e.file_name().to_string_lossy(), is_dir, |p| writing(p).is_some())
                    };
                    match Placed::of(choice, &target, unique) {
                        Placed::Cancelled => return false,
                        Placed::Skipped => {
                            self.skip_inside(&child);
                            continue;
                        }
                        Placed::At(t, over) => {
                            target = t;
                            child_replace = over;
                        }
                    }
                }
                if merge {
                    written.insert(lower(&target));
                }
                drop(ask);
                if !self.copy_tree(item, &child, &target, child_replace, each) {
                    ok = false;
                }
            }
            // Called off, FileR ending among them (what is in it no longer
            // read): not all of it copied.
            if self.cancelled() {
                return false;
            }
            // Once the folder is filled: writing into it changes its times.
            if !merge {
                let Some(_ask) = self.ask() else { return false };
                copy_folder_meta(dst, &md);
            }
            ok
        } else {
            let over = replace && fs::symlink_metadata(fsutil::verbatim(dst)).is_ok();
            if !self.copy_file(src, dst, &md, over) {
                return false;
            }
            self.record_copied(src, dst, false);
            true
        }
    }

    /// `src` is copied to `dst` (a folder, made or merged into): kept of
    /// them what may be removed after.
    fn record_copied(&mut self, src: &Path, dst: &Path, folder: bool) {
        if let Some(from) = &mut self.copied_from {
            from.push((src.to_path_buf(), folder));
        }
        if let Some(to) = &mut self.copied_to {
            to.push((dst.to_path_buf(), folder));
        }
    }

    /// Copies the file `src` to `dst` with its attributes, alternate data
    /// streams and times. Over a file there (`over`), or of `ASIDE_FROM` or
    /// more, it is written aside (see `copy_aside`): a copy cut short, the
    /// process ended too, leaves no part of it under its name. A smaller
    /// one is written under its name, as `COPY_FILE_FAIL_IF_EXISTS` does
    /// (called off or failing, what was written goes).
    fn copy_file(&mut self, src: &Path, dst: &Path, md: &fs::Metadata, over: bool) -> bool {
        if !over && md.len() < ASIDE_FROM {
            // A name another job writes a file aside for is taken.
            let copied = match writing(dst) {
                Some(_) => Err(NotCopied { err: Some(std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32)), made: false }),
                None => self.copy_data(src, dst, md),
            };
            if let Err(n) = copied {
                if let Some(e) = n.err {
                    self.error(src, e);
                }
                return false;
            }
        } else if !self.copy_aside(src, dst, md, over) {
            return false;
        }
        // Once under its name: Windows gives what is put under a name
        // deleted moments before that file's creation time (tunneling).
        if let Ok(f) = OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).open(fsutil::verbatim(dst)) {
            let _ = f.set_times(times_of(md));
        }
        self.add_item();
        true
    }

    /// `copy_file` written aside (see `aside`), then put under its name
    /// once whole. With `over`, it replaces the file there, left as it was
    /// if the copy is called off or fails; without, a name taken meanwhile
    /// is not replaced, as `COPY_FILE_FAIL_IF_EXISTS` would not.
    fn copy_aside(&mut self, src: &Path, dst: &Path, md: &fs::Metadata, over: bool) -> bool {
        // A new name is taken for the copy from the start (as the file
        // under it would take it): one there already, or taken by another
        // job, is not this copy's.
        let taken = if over { None } else { Writing::claim(dst) };
        if !over && taken.is_none() {
            self.error(src, std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32));
            return false;
        }
        // Not looked for first (each look slows a copy down): a name there
        // already (another copy's aside, a folder), the next free one.
        let mut tmp = aside(dst, false);
        // The item's target, not there yet, is busy as what is aside (over
        // a file, that file stays busy).
        let shown_as = |w: &mut Worker, from: &Path, to: &Path| {
            if let Some(taken) = &taken {
                w.busy_as(from, to);
                taken.at(to);
            }
        };
        shown_as(self, dst, &tmp);
        let mut copied = self.copy_data(src, &tmp, md);
        if matches!(&copied, Err(NotCopied { err: Some(_), made: false })) && fs::symlink_metadata(fsutil::verbatim(&tmp)).is_ok() {
            let free = aside(dst, true);
            shown_as(self, &tmp, &free);
            tmp = free;
            copied = self.copy_data(src, &tmp, md);
        }
        let ok = match copied {
            Err(n) => {
                if let Some(e) = n.err {
                    self.error(src, e);
                }
                false
            }
            Ok(()) => {
                #[cfg(test)]
                test_held_aside(src, &tmp);
                // Held open just after it was written (by a virus scanner,
                // say), it is tried again for a while.
                let started = Instant::now();
                let placed = loop {
                    let placed = if over {
                        replace_file(&tmp, dst)
                    } else {
                        fsutil::rename_no_replace(&tmp, dst).map_err(|e| {
                            if e.kind() == std::io::ErrorKind::AlreadyExists { std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32) } else { e }
                        })
                    };
                    match placed {
                        Err(e) if e.raw_os_error() == Some(ERROR_SHARING_VIOLATION as i32) && started.elapsed() < std::time::Duration::from_secs(1) => {
                            std::thread::sleep(std::time::Duration::from_millis(50));
                        }
                        placed => break placed,
                    }
                };
                match placed {
                    Ok(()) => true,
                    Err(e) => {
                        remove_made(&tmp);
                        self.error(if over { dst } else { src }, e);
                        false
                    }
                }
            }
        };
        shown_as(self, &tmp, dst);
        ok
    }

    /// Shows the target `from` of the item being worked on (if it is that
    /// file, not inside a folder) as `to` in `Progress::busy`.
    fn busy_as(&self, from: &Path, to: &Path) {
        let mut p = self.progress.lock().unwrap();
        for &i in &self.current {
            if let Some(b) = p.busy.get_mut(i).filter(|b| b.role == Role::Target && b.path == from) {
                b.path = to.to_path_buf();
            }
        }
    }

    /// Copies a file with its attributes and alternate data streams
    /// (`CopyFileExW`). Called off or failing, nothing of it is left.
    fn copy_data(&mut self, src: &Path, dst: &Path, md: &fs::Metadata) -> Result<(), NotCopied> {
        struct Copying<'a> {
            worker: &'a mut Worker,
            size: u64,
            counted: u64,
            // Told its progress: `dst` was made by this copy.
            made: bool,
            #[cfg(test)]
            src: &'a Path,
        }
        unsafe extern "system" fn progress(
            _total: i64,
            done: i64,
            _stream_size: i64,
            _stream_done: i64,
            _stream: u32,
            _reason: u32,
            _from: HANDLE,
            _to: HANDLE,
            data: *const c_void,
        ) -> u32 {
            let c = unsafe { &mut *(data as *mut Copying) };
            c.made = true;
            // Past the size are the alternate streams, not counted.
            let done = (done.max(0) as u64).min(c.size);
            if done > c.counted {
                c.worker.add_bytes(done - c.counted);
                c.counted = done;
            }
            #[cfg(test)]
            if done > 0 && TEST_CANCEL_IN.lock().unwrap().iter().any(|p| p == c.src) {
                c.worker.cancel.store(true, Ordering::Relaxed);
            }
            #[cfg(test)]
            if done > 0 {
                test_pause(c.src, || c.worker.cancelled() || c.worker.item_cancelled(None));
            }
            if c.worker.cancelled() || c.worker.item_cancelled(None) {
                PROGRESS_CANCEL
            } else {
                PROGRESS_CONTINUE
            }
        }
        #[cfg(test)]
        while !(self.cancelled() || self.item_cancelled(None)) && TEST_HOLD.lock().unwrap().iter().any(|h| h == src) {
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        #[cfg(test)]
        test_panic(src, &self.progress);
        if self.cancelled() || self.item_cancelled(None) {
            return Err(NotCopied { err: None, made: false });
        }
        let mut c = Copying {
            worker: self,
            size: md.len(),
            counted: 0,
            made: false,
            #[cfg(test)]
            src,
        };
        let (from, to) = (fsutil::verbatim_wide(src), fsutil::verbatim_wide(dst));
        let flags = COPY_FILE_FAIL_IF_EXISTS | COPY_FILE_ALLOW_DECRYPTED_DESTINATION;
        let copied = unsafe {
            CopyFileExW(from.as_ptr(), to.as_ptr(), Some(progress), &mut c as *mut Copying as *const c_void, std::ptr::null_mut(), flags)
        } != 0;
        let err = std::io::Error::last_os_error();
        let (counted, made) = (c.counted, c.made);
        if !copied {
            // Called off or failing, CopyFileExW takes away what it wrote
            // (what it would leave goes too). Not made by it, what is there
            // is not this copy's: a file of the name, a folder (the source
            // not to be opened, it is not even looked at).
            if made {
                remove_made(dst);
            }
            let err = (!(self.cancelled() || self.item_cancelled(None))).then_some(err);
            return Err(NotCopied { err, made });
        }
        self.add_bytes(md.len().saturating_sub(counted));
        Ok(())
    }

    fn trash(&mut self, sources: &[PathBuf]) {
        self.remove_each(sources, |w, s| {
            // One ask: the shell moves a folder with what it holds at once.
            let Some(_ask) = w.ask() else { return };
            // A name ending in a dot or a space: the shell would put another
            // item in the Recycle Bin for it (`x` for `x.`, #583). Refused as
            // a name the shell does not take, to be deleted for good if asked.
            // So too a device's name alone (`CON`, `nul`), which the shell
            // takes no item by (it fails with ERROR_BAD_DEVICE, #608).
            if fsutil::win32_alters(s) {
                match fs::symlink_metadata(fsutil::verbatim(s)) {
                    Ok(_) => w.progress.lock().unwrap().not_trashed.push((s.to_path_buf(), format!("0x{ERROR_INVALID_NAME_HRESULT:08X}"))),
                    Err(e) => w.error(s, e),
                }
                return;
            }
            if let Err(e) = trash::delete(s) {
                let (code, text) = match &e {
                    trash::Error::Os { code, description } => (Some(*code as u32), description.clone()),
                    other => (None, other.to_string()),
                };
                let reason = code.map_or(text, |c| format!("0x{c:08X}"));
                // In use or not allowed: deleting it for good would fail too.
                const IN_USE: [u32; 5] = [0x8027_0027, 0x8027_0028, 0x8007_0020, 0x8007_0021, 0x8007_0005];
                if fs::symlink_metadata(fsutil::verbatim(s)).is_err() || code.is_some_and(|c| IN_USE.contains(&c)) {
                    w.error(s, crate::i18n::trf("job.not_trashed", &[("code", &reason)]));
                } else {
                    // Still there: the Recycle Bin refused it (a path too
                    // long for the shell, a drive without a Recycle Bin...).
                    w.progress.lock().unwrap().not_trashed.push((s.to_path_buf(), reason));
                }
            }
        });
    }

    fn delete(&mut self, sources: &[PathBuf]) {
        self.remove_each(sources, |w, s| {
            let mut seen = w.called_off_seen;
            // Called off, by the user or by FileR ending, between the items
            // of a folder (stopped as `Interrupted`): what is left of it
            // stays, as of a copy called off, and that is not an error.
            if let Err(e) = remove_entry(s, &w.asks, || w.called_off(&mut seen)) {
                if e.kind() != std::io::ErrorKind::Interrupted && !w.asks.ending() {
                    w.error(s, e);
                }
            }
        });
    }

    /// Removes each of `sources` with `remove` (to the Recycle Bin or for
    /// good), but for those called off.
    fn remove_each(&mut self, sources: &[PathBuf], mut remove: impl FnMut(&mut Self, &Path)) {
        self.progress.lock().unwrap().total_items = sources.len() as u64;
        let ids: Vec<Vec<usize>> = sources.iter().map(|s| self.mark_busy(&[(s, Role::Remove)], 0)).collect();
        for (s, ids) in sources.iter().zip(ids) {
            if self.cancelled() {
                return;
            }
            // Before the item is looked at: called off after, it is seen
            // as it is removed (see `called_off`).
            self.called_off_seen = CALLED_OFF.load(Ordering::Relaxed);
            if self.item_cancelled(Some(&ids)) {
                self.finish_busy(&ids);
                self.add_item();
                continue;
            }
            self.set_current(s);
            self.current = ids.clone();
            remove(self, s);
            self.finish_busy(&ids);
            self.add_item();
        }
    }
}

/// The record of a job writing (see `unfinished`), taken away as the job
/// ends, but for one cut short by FileR ending: what it copied, or was to
/// take away, is left where it is (its asks refused, see `Worker::ask`),
/// for the next FileR to tell where (#561). That one is kept in `KEPT`.
struct JobRecord(Option<unfinished::Recorded>, PathAsks);

impl Drop for JobRecord {
    fn drop(&mut self) {
        if let Some(r) = self.0.take().filter(|_| self.1.ending()) {
            KEPT.lock().unwrap_or_else(PoisonError::into_inner).push(r);
        }
    }
}

/// The records of the jobs cut short by FileR ending (see `JobRecord`).
static KEPT: Mutex<Vec<unfinished::Recorded>> = Mutex::new(Vec::new());

/// Where an item whose name is taken goes, by the answer to its clash.
enum Placed {
    /// The job was cancelled while asking.
    Cancelled,
    Skipped,
    /// To this target; with `true`, over what is there (a file replaced, a
    /// folder merged into).
    At(PathBuf, bool),
}

impl Placed {
    /// `choice` for the clash at `target`; kept both, the item goes to
    /// `unique`.
    fn of(choice: Option<Choice>, target: &Path, unique: impl FnOnce() -> PathBuf) -> Self {
        match choice {
            None => Placed::Cancelled,
            Some(Choice::Skip) => Placed::Skipped,
            Some(Choice::KeepBoth) => Placed::At(unique(), false),
            Some(Choice::Overwrite) => Placed::At(target.to_path_buf(), true),
        }
    }
}

const ERROR_NOT_SAME_DEVICE: u32 = 17;
const ERROR_FILE_EXISTS: u32 = 80;
const ERROR_SHARING_VIOLATION: u32 = 32;
const ERROR_DIR_NOT_EMPTY: u32 = 145;
/// `ERROR_INVALID_NAME` as the shell tells it: what a name the Recycle Bin
/// is not given is refused with (see `Worker::trash`).
const ERROR_INVALID_NAME_HRESULT: u32 = 0x8007_007B;
const PROGRESS_CONTINUE: u32 = 0;
const PROGRESS_CANCEL: u32 = 1;
const COPY_FILE_FAIL_IF_EXISTS: u32 = 1;
const COPY_FILE_ALLOW_DECRYPTED_DESTINATION: u32 = 8;
/// The attributes a copied folder takes (`desktop.ini` folders are read-only
/// or system, for one).
const FOLDER_ATTRIBUTES: u32 = 0x1 | 0x2 | 0x4 | 0x20 | 0x2000;

/// Where a copy to `dst` is written until whole: `name.filer-tmp` beside it
/// (with `free`, `name (2).filer-tmp`... if taken). A name too long for that
/// (255 UTF-16 units at most, with room for the number) is cut short.
fn aside(dst: &Path, free: bool) -> PathBuf {
    const SUFFIX: &str = ".filer-tmp";
    const ROOM: usize = 255 - SUFFIX.len() - " (99999)".len();
    let name = dst.file_name().unwrap_or_default().to_string_lossy();
    let mut units = 0;
    let kept: String = name.chars().take_while(|c| {
        units += c.len_utf16();
        units <= ROOM
    }).collect();
    let (dir, name) = (dst.parent().unwrap_or(Path::new("")), format!("{kept}{SUFFIX}"));
    if free { fsutil::unique_target(dir, &name, false) } else { dir.join(name) }
}

/// Takes away the file `path` a copy made: a file only (not a folder made
/// there meanwhile), a read-only one too.
fn remove_made(path: &Path) {
    if let Some(m) = fs::symlink_metadata(fsutil::verbatim(path)).ok().filter(|m| entry_of(m) == Entry::File) {
        let _ = remove_item(path, &m);
    }
}

/// What `Worker::copy_data` did not copy: called off (no error) or failing,
/// with whether it had made the file it was to write.
struct NotCopied {
    err: Option<std::io::Error>,
    made: bool,
}

/// Files of this size or more are written aside to be put under their name
/// once whole (see `Worker::copy_file`). A smaller one is copied in some
/// milliseconds on an SSD, and putting it under its name after (from some
/// tenths of a millisecond to one, measured) would slow a copy of many
/// down: by a tenth or so for 1 to 16 MiB, by less than it varies from
/// 32 MiB.
const ASIDE_FROM: u64 = 32 << 20;

/// The files the jobs of this process write aside for a new name: the name,
/// with where it is written. The name is taken as if the file were under
/// it: another job asks about it, or finds another.
static WRITING: Mutex<Vec<(PathBuf, PathBuf)>> = Mutex::new(Vec::new());

/// `WRITING`, as a job that panicked holding it left it (see `Done`): a
/// `Writing` dropped as that job's thread unwinds lets go of its name, and
/// the other jobs go on.
fn writing_names() -> MutexGuard<'static, Vec<(PathBuf, PathBuf)>> {
    WRITING.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where the file to be named `path` is written aside, if a job does.
fn writing(path: &Path) -> Option<PathBuf> {
    writing_names().iter().find(|(p, _)| fsutil::same_spelling(p, path)).map(|(_, at)| at.clone())
}

/// A name taken for a file written aside (see `WRITING`), until dropped.
struct Writing(PathBuf);

impl Writing {
    /// Takes the name `dst`, unless there is something under it or another
    /// job has it.
    fn claim(dst: &Path) -> Option<Writing> {
        if fs::symlink_metadata(fsutil::verbatim(dst)).is_ok() {
            return None;
        }
        let mut w = writing_names();
        if w.iter().any(|(p, _)| fsutil::same_spelling(p, dst)) {
            return None;
        }
        w.push((dst.to_path_buf(), PathBuf::new()));
        Some(Writing(dst.to_path_buf()))
    }

    /// The file is written at `at`.
    fn at(&self, at: &Path) {
        if let Some(w) = writing_names().iter_mut().find(|(p, _)| *p == self.0) {
            w.1 = at.to_path_buf();
        }
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        let mut w = writing_names();
        if let Some(i) = w.iter().position(|(p, _)| *p == self.0) {
            w.remove(i);
        }
    }
}

fn times_of(md: &fs::Metadata) -> fs::FileTimes {
    let mut t = fs::FileTimes::new();
    if let Ok(m) = md.modified() {
        t = t.set_modified(m);
    }
    if let Ok(a) = md.accessed() {
        t = t.set_accessed(a);
    }
    if let Ok(c) = md.created() {
        t = t.set_created(c);
    }
    t
}

/// Gives the folder `dst`, just made, the attributes and times of `md`.
fn copy_folder_meta(dst: &Path, md: &fs::Metadata) {
    if let Ok(f) = OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(fsutil::verbatim(dst)) {
        let _ = f.set_times(times_of(md));
    }
    let attributes = md.file_attributes() & FOLDER_ATTRIBUTES;
    if attributes != 0 {
        unsafe { SetFileAttributesW(fsutil::verbatim_wide(dst).as_ptr(), attributes) };
    }
}

/// What a path is, by its attributes. A junction or a link to a folder is a
/// folder too (`Metadata::is_dir` says no), but what it holds is elsewhere.
#[derive(PartialEq, Eq, Debug)]
enum Entry {
    Folder,
    FolderLink,
    File,
}

fn entry_of(md: &fs::Metadata) -> Entry {
    match (fsutil::is_dir_md(md), md.file_type().is_symlink()) {
        (true, false) => Entry::Folder,
        (true, true) => Entry::FolderLink,
        _ => Entry::File,
    }
}

/// Whether the folder `src` merged into `dst` would be merged into `item`:
/// `dst` is that folder (not a link to it), spelled however.
fn merges_into(src: &Path, dst: &Path, item: &Path) -> bool {
    let folder = |p: &Path| fs::symlink_metadata(fsutil::verbatim(p)).is_ok_and(|m| entry_of(&m) == Entry::Folder);
    folder(src) && folder(dst) && fsutil::same_place(dst, item)
}

/// Removes `path` for good: a folder with what it holds, a link (to a folder
/// or a file) by itself, a read-only one too. Asked with `asks` (a job's,
/// see `Worker::ask`): FileR ending, or the user calling it off (as
/// `called_off` tells, looked at between the items of a folder), what is
/// left stays.
fn remove_entry(path: &Path, asks: &PathAsks, called_off: impl FnMut() -> bool) -> std::io::Result<()> {
    let md = asks.ask().ok_or_else(fsutil::ending).and_then(|_ask| fs::symlink_metadata(fsutil::verbatim(path)))?;
    if entry_of(&md) == Entry::Folder {
        return removal::remove_folder(path, asks, called_off);
    }
    let _ask = asks.ask().ok_or_else(fsutil::ending)?;
    remove_item(path, &md)
}

/// What a folder being deleted stops with once the user calls it off (see
/// `removal`), as with `fsutil::ending` once FileR is ending: neither told
/// as an error.
fn called_off_error() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "called off")
}

/// Whether `e` is of a folder not empty.
fn not_empty(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::DirectoryNotEmpty || e.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY as i32)
}

/// Removes the file or the link to a folder `path` (`md` being of it), a
/// read-only one too.
fn remove_item(path: &Path, md: &fs::Metadata) -> std::io::Result<()> {
    let path = fsutil::verbatim(path);
    if md.permissions().readonly() {
        let mut p = md.permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        p.set_readonly(false);
        let _ = fs::set_permissions(&path, p);
    }
    match entry_of(md) {
        Entry::FolderLink => fs::remove_dir(&path),
        _ => fs::remove_file(&path),
    }
}

/// A folder removed with what it holds as `fs::remove_dir_all` removes it
/// (the standard library's `remove_dir_all_iterative`), but able to stop:
/// one of many files on Google Drive's drive could take longer than the end
/// of the process waits for it (#555). Each item is opened from the folder
/// holding it, by its name alone, never through a link: a folder made a
/// junction meanwhile goes by itself, not what it leads to. Removed at once
/// (POSIX semantics), read-only ones too; where the file system cannot, as
/// Windows removes it. What is listed at once (and what is done with it) is
/// one ask. Between the items, whether it is called off (by the user, or by
/// FileR ending) is only looked at (atomic reads): it stops there, what is
/// left staying, as Explorer stops (#581).
mod removal {
    use crate::fsutil;
    use crate::platform::PathAsks;
    use std::borrow::Cow;
    use std::io;
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use std::path::Path;
    use std::sync::atomic::{AtomicU32, Ordering};
    use windows_sys::Wdk::Foundation::OBJECT_ATTRIBUTES;
    use windows_sys::Wdk::Storage::FileSystem::{NtOpenFile, FILE_OPEN_REPARSE_POINT, FILE_SYNCHRONOUS_IO_NONALERT};
    use windows_sys::Win32::Foundation::{
        RtlNtStatusToDosError, ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME, ERROR_DIRECTORY, ERROR_DIR_NOT_EMPTY, ERROR_FILE_NOT_FOUND, ERROR_INVALID_DATA, ERROR_INVALID_FUNCTION, ERROR_INVALID_PARAMETER,
        ERROR_NOT_SUPPORTED, ERROR_NO_MORE_FILES, ERROR_PATH_NOT_FOUND, ERROR_SHARING_VIOLATION, STATUS_DELETE_PENDING, UNICODE_STRING,
    };
    use windows_sys::Win32::Storage::FileSystem::{
        FileDispositionInfo, FileDispositionInfoEx, FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, GetFileInformationByHandleEx, SetFileInformationByHandle, DELETE,
        FILE_ATTRIBUTE_DIRECTORY, FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE, FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO,
        FILE_DISPOSITION_INFO_EX, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_ID_BOTH_DIR_INFO, FILE_LIST_DIRECTORY, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE,
        FILE_SHARE_READ, FILE_SHARE_WRITE, SYNCHRONIZE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;

    /// The bytes of the items listed at once.
    const LISTED: usize = 16 * 1024;
    /// How many times an item busy a moment is tried (yielding between).
    const TRIES: usize = 50;
    /// `OBJ_DONT_REPARSE`: no link followed on the way to what is opened.
    const DONT_REPARSE: u32 = 0x1000;

    /// The removal of the folder `path` with what it holds (see `removal`),
    /// stopped once `called_off` (by the user) or FileR is ending.
    pub fn remove_folder(path: &Path, asks: &PathAsks, mut called_off: impl FnMut() -> bool) -> io::Result<()> {
        let top = {
            let _ask = asks.ask().ok_or_else(fsutil::ending)?;
            Folder::open(path)?
        };
        let mut listed = vec![0u64; LISTED / 8];
        let mut folders = vec![top];
        let mut restart = true;
        'folders: while let Some(dir) = folders.pop() {
            let _ask = asks.ask().ok_or_else(fsutil::ending)?;
            if !dir.list(&mut listed, restart)? {
                // Called off once emptied: it stays, empty.
                if called_off() {
                    return Err(super::called_off_error());
                }
                // Empty: what was removed may take a moment to be gone.
                retry(|| dir.remove(&[]), ERROR_DIR_NOT_EMPTY)?;
                // Closed while asked: removed as Windows removes it (not
                // POSIX semantics), it goes once no handle is left open.
                drop(dir);
                restart = true;
                continue;
            }
            for item in items(&listed) {
                let (name, folder) = item?;
                if asks.ending() {
                    return Err(fsutil::ending());
                }
                if called_off() {
                    return Err(super::called_off_error());
                }
                if folder {
                    // Emptied first; listed again from its start after.
                    let Some(sub) = dir.open_folder(&name)? else { continue };
                    folders.push(dir);
                    folders.push(sub);
                    continue 'folders;
                }
                retry(|| dir.remove(&name), ERROR_SHARING_VIOLATION)?;
                #[cfg(test)]
                {
                    use std::os::windows::ffi::OsStringExt;
                    super::test_pause(&dir.path.join(std::ffi::OsString::from_wide(&name)), || asks.ending() || called_off());
                }
            }
            folders.push(dir);
            restart = false;
        }
        Ok(())
    }

    /// Runs `f` again (yielding between) while it fails with `busy`, a few
    /// times: a file a virus scanner or an indexer opened a moment, a folder
    /// whose items take a moment to be gone.
    fn retry(mut f: impl FnMut() -> io::Result<()>, busy: u32) -> io::Result<()> {
        for _ in 1..TRIES {
            match f() {
                Err(e) if e.raw_os_error() == Some(busy as i32) => std::thread::yield_now(),
                r => return r,
            }
        }
        f()
    }

    /// A folder open to list what it holds and remove it: closed as dropped.
    struct Folder {
        handle: OwnedHandle,
        #[cfg(test)]
        path: std::path::PathBuf,
    }

    impl Folder {
        /// The folder `path` (a link to one by itself).
        fn open(path: &Path) -> io::Result<Self> {
            let file = std::fs::OpenOptions::new()
                .access_mode(FILE_LIST_DIRECTORY | FILE_READ_ATTRIBUTES)
                .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
                .open(fsutil::verbatim(path))?;
            if file.metadata()?.file_attributes() & FILE_ATTRIBUTE_DIRECTORY == 0 {
                return Err(io::Error::from_raw_os_error(ERROR_DIRECTORY as i32));
            }
            Ok(Self {
                handle: OwnedHandle::from(file),
                #[cfg(test)]
                path: path.to_path_buf(),
            })
        }

        /// The folder `name` in this one (a link to one by itself); `None`
        /// if gone.
        fn open_folder(&self, name: &[u16]) -> io::Result<Option<Self>> {
            Ok(self.open_in(name, SYNCHRONIZE | FILE_LIST_DIRECTORY, FILE_SYNCHRONOUS_IO_NONALERT)?.map(|handle| Self {
                handle,
                #[cfg(test)]
                path: {
                    use std::os::windows::ffi::OsStringExt;
                    self.path.join(std::ffi::OsString::from_wide(name))
                },
            }))
        }

        /// Removes the item `name` in this folder (empty: the folder itself,
        /// once empty). One gone already, or going, is not an error.
        fn remove(&self, name: &[u16]) -> io::Result<()> {
            match self.open_in(name, DELETE, 0)? {
                Some(item) => remove_open(item),
                None => Ok(()),
            }
        }

        /// Opens the item `name` in this folder (by itself, not where a link
        /// leads); `None` if gone or going.
        fn open_in(&self, name: &[u16], access: u32, options: u32) -> io::Result<Option<OwnedHandle>> {
            // Where `OBJ_DONT_REPARSE` is not known (before Windows 10), opened
            // without it, `FILE_OPEN_REPARSE_POINT` still opening a link itself.
            static ATTRIBUTES: AtomicU32 = AtomicU32::new(DONT_REPARSE);
            // An empty name (the folder itself) points at a 0, not nowhere:
            // hooks of security products read it without its length (as the
            // standard library does, rust-lang/rust#143078).
            static EMPTY: [u16; 1] = [0];
            let bytes = u16::try_from(std::mem::size_of_val(name)).map_err(|_| io::Error::from_raw_os_error(ERROR_INVALID_PARAMETER as i32))?;
            let name = if name.is_empty() {
                UNICODE_STRING { Length: 0, MaximumLength: 2, Buffer: EMPTY.as_ptr().cast_mut() }
            } else {
                UNICODE_STRING { Length: bytes, MaximumLength: bytes, Buffer: name.as_ptr().cast_mut() }
            };
            let open = |attributes: u32| {
                let object = OBJECT_ATTRIBUTES {
                    Length: std::mem::size_of::<OBJECT_ATTRIBUTES>() as u32,
                    RootDirectory: self.handle.as_raw_handle(),
                    ObjectName: &name,
                    Attributes: attributes,
                    SecurityDescriptor: std::ptr::null(),
                    SecurityQualityOfService: std::ptr::null(),
                };
                let mut handle = std::ptr::null_mut();
                // SAFETY: `object` and `name` (and the name it points to) live
                // through the call; the handle, if opened, is owned below.
                let status = unsafe {
                    let mut io_status: IO_STATUS_BLOCK = std::mem::zeroed();
                    NtOpenFile(&mut handle, access, &object, &mut io_status, FILE_SHARE_DELETE | FILE_SHARE_READ | FILE_SHARE_WRITE, FILE_OPEN_REPARSE_POINT | options)
                };
                if status >= 0 {
                    // SAFETY: opened just now, owned by nothing else.
                    Ok(unsafe { OwnedHandle::from_raw_handle(handle) })
                } else if status == STATUS_DELETE_PENDING {
                    Err(STATUS_DELETE_PENDING)
                } else {
                    Err(unsafe { RtlNtStatusToDosError(status) } as i32)
                }
            };
            let attributes = ATTRIBUTES.load(Ordering::Relaxed);
            let mut opened = open(attributes);
            if matches!(opened, Err(code) if code == ERROR_INVALID_PARAMETER as i32) && attributes == DONT_REPARSE {
                ATTRIBUTES.store(0, Ordering::Relaxed);
                opened = open(0);
            }
            match opened {
                Ok(h) => Ok(Some(h)),
                Err(STATUS_DELETE_PENDING) => Ok(None),
                Err(code) if [ERROR_FILE_NOT_FOUND, ERROR_PATH_NOT_FOUND, ERROR_BAD_NETPATH, ERROR_BAD_NET_NAME].contains(&(code as u32)) => Ok(None),
                Err(code) => Err(io::Error::from_raw_os_error(code)),
            }
        }

        /// Lists what this folder holds into `listed`, from its start if
        /// `restart`, else on from what was listed last: whether any was.
        fn list(&self, listed: &mut [u64], restart: bool) -> io::Result<bool> {
            let class = if restart { FileIdBothDirectoryRestartInfo } else { FileIdBothDirectoryInfo };
            // SAFETY: `listed` is writable for the length given.
            let ok = unsafe { GetFileInformationByHandleEx(self.handle.as_raw_handle(), class, listed.as_mut_ptr().cast(), std::mem::size_of_val(listed) as u32) };
            if ok != 0 {
                return Ok(true);
            }
            let e = io::Error::last_os_error();
            if e.raw_os_error() == Some(ERROR_NO_MORE_FILES as i32) {
                Ok(false)
            } else {
                Err(e)
            }
        }
    }

    /// Removes the item open as `item` (with `DELETE`), closing it: gone
    /// at once, a read-only one too, or as Windows removes it where the file
    /// system cannot (FAT).
    fn remove_open(item: OwnedHandle) -> io::Result<()> {
        let set = |class, info: *const std::ffi::c_void, size: usize| {
            // SAFETY: `info` points to `size` bytes of the kind `class` takes.
            unsafe { SetFileInformationByHandle(item.as_raw_handle(), class, info, size as u32) != 0 }
        };
        let posix = FILE_DISPOSITION_INFO_EX {
            Flags: FILE_DISPOSITION_FLAG_DELETE | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
        };
        if set(FileDispositionInfoEx, (&raw const posix).cast(), std::mem::size_of_val(&posix)) {
            return Ok(());
        }
        let e = io::Error::last_os_error();
        if ![ERROR_INVALID_PARAMETER, ERROR_NOT_SUPPORTED, ERROR_INVALID_FUNCTION].contains(&(e.raw_os_error().unwrap_or(0) as u32)) {
            return Err(e);
        }
        let plain = FILE_DISPOSITION_INFO { DeleteFile: 1 };
        if set(FileDispositionInfo, (&raw const plain).cast(), std::mem::size_of_val(&plain)) {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// The items `Folder::list` put in `listed`: each name, with whether it
    /// is a folder (a link to one too); `.` and `..` left out. An entry
    /// that would go past the end of `listed` is an error, the last.
    fn items(listed: &[u64]) -> impl Iterator<Item = io::Result<(Cow<'_, [u16]>, bool)>> {
        const HEAD: usize = std::mem::offset_of!(FILE_ID_BOTH_DIR_INFO, FileName);
        let start = listed.as_ptr().cast::<u8>();
        let size = std::mem::size_of_val(listed);
        let mut at = Some(0usize);
        std::iter::from_fn(move || loop {
            let offset = at?;
            at = None;
            if offset.checked_add(HEAD).is_none_or(|end| end > size) {
                return Some(Err(io::Error::from_raw_os_error(ERROR_INVALID_DATA as i32)));
            }
            // SAFETY: the head of the entry is in `listed` (just looked at);
            // read unaligned, as some file systems leave entries.
            let (next, bytes, attributes, first) = unsafe {
                let info = start.add(offset).cast::<FILE_ID_BOTH_DIR_INFO>();
                (
                    (&raw const (*info).NextEntryOffset).read_unaligned() as usize,
                    (&raw const (*info).FileNameLength).read_unaligned() as usize,
                    (&raw const (*info).FileAttributes).read_unaligned(),
                    (&raw const (*info).FileName).cast::<u16>(),
                )
            };
            if bytes > size - offset - HEAD {
                return Some(Err(io::Error::from_raw_os_error(ERROR_INVALID_DATA as i32)));
            }
            let length = bytes / 2;
            // SAFETY: the name is in `listed` too (just looked at).
            let name: Cow<'_, [u16]> = unsafe {
                if first.is_aligned() {
                    Cow::Borrowed(std::slice::from_raw_parts(first, length))
                } else {
                    Cow::Owned((0..length).map(|i| first.add(i).read_unaligned()).collect())
                }
            };
            // The next entry (none: 0), looked at as it is read.
            if next != 0 {
                at = Some(offset.saturating_add(next));
            }
            if !matches!(&name[..], [0x2E] | [0x2E, 0x2E]) {
                return Some(Ok((name, attributes & FILE_ATTRIBUTE_DIRECTORY != 0)));
            }
        })
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::mem::offset_of;

        /// Puts an entry at `offset` of `listed`: `name`, said to be
        /// `length` bytes long, the next `next` bytes on.
        fn put(listed: &mut [u64], offset: usize, next: u32, name: &str, length: u32, attributes: u32) {
            let size = std::mem::size_of_val(listed);
            // SAFETY: the bytes of `listed`, borrowed as such.
            let bytes = unsafe { std::slice::from_raw_parts_mut(listed.as_mut_ptr().cast::<u8>(), size) };
            let mut field = |at: usize, value: &[u8]| bytes[offset + at..][..value.len()].copy_from_slice(value);
            field(offset_of!(FILE_ID_BOTH_DIR_INFO, NextEntryOffset), &next.to_le_bytes());
            field(offset_of!(FILE_ID_BOTH_DIR_INFO, FileAttributes), &attributes.to_le_bytes());
            field(offset_of!(FILE_ID_BOTH_DIR_INFO, FileNameLength), &length.to_le_bytes());
            for (i, c) in name.encode_utf16().enumerate() {
                field(offset_of!(FILE_ID_BOTH_DIR_INFO, FileName) + 2 * i, &c.to_le_bytes());
            }
        }

        fn read(listed: &[u64]) -> Vec<Result<(String, bool), Option<i32>>> {
            items(listed).map(|r| r.map(|(n, f)| (String::from_utf16_lossy(&n), f)).map_err(|e| e.raw_os_error())).collect()
        }

        /// What is listed is read up to its end, not past it: an entry
        /// (its head or its name) going past the end is an error, the last.
        #[test]
        fn entries_are_read_within_what_was_listed() {
            let invalid = Err(Some(ERROR_INVALID_DATA as i32));
            let mut listed = vec![0u64; 64];
            put(&mut listed, 0, 128, ".", 2, FILE_ATTRIBUTE_DIRECTORY);
            put(&mut listed, 128, 128, "a.txt", 10, 0);
            put(&mut listed, 256, 0, "s", 2, FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(read(&listed), [Ok(("a.txt".into(), false)), Ok(("s".into(), true))]);
            put(&mut listed, 256, 0, "s", 512, FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(read(&listed), [Ok(("a.txt".into(), false)), invalid.clone()], "a name past the end");
            put(&mut listed, 256, 300, "s", 2, FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(read(&listed), [Ok(("a.txt".into(), false)), Ok(("s".into(), true)), invalid.clone()], "the next one past the end");
            put(&mut listed, 256, u32::MAX, "s", 2, FILE_ATTRIBUTE_DIRECTORY);
            assert_eq!(read(&listed), [Ok(("a.txt".into(), false)), Ok(("s".into(), true)), invalid], "far past the end");
        }
    }
}

/// Renames `from` to `to`, replacing a file there, a read-only one too (as
/// Explorer does): `to` then has the attributes `from` had. Failing, `to`
/// is left as it was, read-only still.
fn replace_file(from: &Path, to: &Path) -> std::io::Result<()> {
    let (from, to) = (fsutil::verbatim(from), fsutil::verbatim(to));
    let e = match fs::rename(&from, &to) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let readonly = |m: &fs::Metadata| m.is_file() && m.permissions().readonly();
    let md = match fs::symlink_metadata(&to) {
        Ok(m) if e.kind() == std::io::ErrorKind::PermissionDenied && readonly(&m) => m,
        _ => return Err(e),
    };
    let mut p = md.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    if fs::set_permissions(&to, p).is_err() {
        return Err(e);
    }
    fs::rename(&from, &to).inspect_err(|_| {
        let _ = fs::set_permissions(&to, md.permissions());
    })
}

/// Removes what was copied (each path with whether it is a folder, each
/// folder before what it holds), the last first: a file, and a folder once
/// empty, so what came into it meanwhile stays (as Explorer does). Returns
/// what is left, with why: a folder left as not empty only if it holds more
/// than `keep` (and the folders holding them) and what is left already.
/// Each is one ask of `asks` (a job's, see `Worker::ask`): FileR ending,
/// the rest stays.
fn remove_copied<'a>(asks: &PathAsks, entries: impl DoubleEndedIterator<Item = (&'a Path, bool)>, keep: &[PathBuf]) -> Vec<(PathBuf, std::io::Error)> {
    let mut left: Vec<(PathBuf, std::io::Error)> = Vec::new();
    for (path, folder) in entries.rev() {
        let Some(_ask) = asks.ask() else { break };
        let r = if folder {
            remove_empty_folder(path)
        } else {
            match fs::symlink_metadata(fsutil::verbatim(path)) {
                Ok(m) if entry_of(&m) == Entry::File => remove_item(path, &m),
                _ => fs::remove_file(fsutil::verbatim(path)),
            }
        };
        let Err(e) = r else { continue };
        if e.kind() == std::io::ErrorKind::NotFound {
            continue;
        }
        if folder && not_empty(&e) {
            let expected = |c: &Path| keep.iter().any(|k| k.starts_with(c)) || left.iter().any(|(l, _)| l == c);
            if fs::read_dir(fsutil::verbatim(path)).is_ok_and(|mut d| d.all(|c| c.is_ok_and(|c| expected(&path.join(c.file_name()))))) {
                continue;
            }
        }
        left.push((path.to_path_buf(), e));
    }
    left
}

/// Removes the folder `path` if empty, a read-only one too. Failing, it is
/// left as it was, read-only still.
fn remove_empty_folder(path: &Path) -> std::io::Result<()> {
    let path = fsutil::verbatim(path);
    let e = match fs::remove_dir(&path) {
        Ok(()) => return Ok(()),
        Err(e) => e,
    };
    let md = fs::symlink_metadata(&path)?;
    if e.kind() != std::io::ErrorKind::PermissionDenied || !md.permissions().readonly() {
        return Err(e);
    }
    let mut p = md.permissions();
    #[allow(clippy::permissions_set_readonly_false)]
    p.set_readonly(false);
    if fs::set_permissions(&path, p).is_err() {
        return Err(e);
    }
    fs::remove_dir(&path).inspect_err(|_| {
        let _ = fs::set_permissions(&path, md.permissions());
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait(job: &Job) {
        for _ in 0..500 {
            if job.progress.lock().unwrap().finished {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("job did not finish");
    }

    /// Waits for the job to ask about a clash.
    fn next_clash(job: &Job) -> Clash {
        for _ in 0..500 {
            if let Some(c) = job.clash() {
                return c;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the job did not ask");
    }

    /// Waits for the job to ask about a clash and answers it; returns it.
    fn answer(job: &Job, choice: Choice, all: bool) -> Clash {
        let c = next_clash(job);
        job.answer(choice, all);
        c
    }

    /// Answers each clash with `choice` until the job is done; returns
    /// what was asked about.
    fn answer_each(job: &Job, choice: Choice) -> Vec<PathBuf> {
        let mut asked = Vec::new();
        for _ in 0..1000 {
            if job.progress.lock().unwrap().finished {
                return asked;
            }
            if let Some(c) = job.clash() {
                job.answer(choice, false);
                asked.push(c.target);
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        panic!("job did not finish");
    }

    /// Holds the copy of `file` (`false`: lets it go on).
    fn hold(file: &Path, on: bool) {
        let mut h = TEST_HOLD.lock().unwrap();
        h.retain(|p| p != file);
        if on {
            h.push(file.to_path_buf());
        }
    }

    /// Makes the copy of `file` wait once under way (`false`: lets it go on).
    fn pause(file: &Path, on: bool) {
        pause_in(file, on);
    }

    /// Waits for the copy of `file` to wait under way (see `pause`).
    fn under_way(file: &Path) {
        for _ in 0..500 {
            if paused_in(file) {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the copy of {} did not get under way", file.display());
    }

    /// The names in `dir`, sorted.
    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        names
    }

    /// Waits for the job to come to the file `name` (held there).
    fn reach(job: &Job, name: &str) {
        for _ in 0..500 {
            if job.progress.lock().unwrap().current == name {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        panic!("the job did not come to {name}");
    }

    fn base(name: &str) -> PathBuf {
        let base = std::env::temp_dir().join(format!("filer_ops_{name}_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("src")).unwrap();
        fs::create_dir_all(base.join("dst")).unwrap();
        base
    }

    #[test]
    fn a_name_in_another_folder_is_asked_about() {
        let base = base("clash");
        let (src, dst) = (base.join("src"), base.join("dst"));
        fs::write(src.join("a.txt"), "new").unwrap();
        fs::write(dst.join("a.txt"), "old").unwrap();
        let ctx = egui::Context::default();

        let job = start(OpKind::Copy, vec![src.join("a.txt")], Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::Skip, false);
        assert_eq!(c.target, dst.join("a.txt"));
        assert!(!c.more && c.alone && c.can_overwrite());
        wait(&job);
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "old");
        assert_eq!(job.progress.lock().unwrap().skipped, 1);

        let job = start(OpKind::Copy, vec![src.join("a.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "new");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 1, "nothing is left aside");

        // Of two files, the last one asked about is not alone: skipping it
        // still copies the other.
        fs::write(src.join("b.txt"), "b").unwrap();
        let job = start(OpKind::Copy, vec![src.join("b.txt"), src.join("a.txt")], Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::Skip, false);
        assert!(!c.more && !c.alone);
        wait(&job);
        assert_eq!(fs::read_to_string(dst.join("b.txt")).unwrap(), "b");
        assert_eq!(job.progress.lock().unwrap().skipped, 1);

        // A copy into its own folder is not asked about.
        let job = start(OpKind::Copy, vec![src.join("a.txt")], Some(src.clone()), ctx.clone());
        wait(&job);
        assert!(src.join("a (2).txt").exists());

        // Moving over a file replaces it.
        fs::write(dst.join("a.txt"), "old").unwrap();
        let job = start(OpKind::Move, vec![src.join("a.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert!(!src.join("a.txt").exists());
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "new");

        // Cancelling while asked leaves everything as it was.
        fs::write(src.join("a.txt"), "new").unwrap();
        fs::write(dst.join("a.txt"), "old").unwrap();
        let job = start(OpKind::Move, vec![src.join("a.txt")], Some(dst.clone()), ctx);
        next_clash(&job);
        job.cancel.store(true, Ordering::Relaxed);
        wait(&job);
        assert!(job.clash().is_none());
        assert_eq!(fs::read_to_string(src.join("a.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "old");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_same_name_from_two_folders_is_asked_about() {
        let base = base("same_name");
        let (src, dst) = (base.join("src"), base.join("dst"));
        for (d, text) in [("x", "x"), ("y", "y")] {
            fs::create_dir_all(src.join(d).join("f")).unwrap();
            fs::write(src.join(d).join("a.txt"), text).unwrap();
            fs::write(src.join(d).join("f").join(format!("{d}.txt")), text).unwrap();
        }
        let both = |name: &str| vec![src.join("x").join(name), src.join("y").join(name)];
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        // The second is asked about as if the first were there already.
        let job = start(OpKind::Copy, both("a.txt"), Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::KeepBoth, false);
        assert_eq!(c.target, dst.join("a.txt"));
        assert!(!c.more && !c.alone && c.can_overwrite());
        assert_eq!(c.target_file.map(|f| f.0), Some(1));
        assert_eq!(c.chosen, Some(src.join("x").join("a.txt")));
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dst.join("a (2).txt")).unwrap(), "y");

        // Asked about the file already there, then about the first of the
        // two: kept both, neither takes the name of the other.
        fs::remove_file(dst.join("a (2).txt")).unwrap();
        let job = start(OpKind::Copy, both("a.txt"), Some(dst.clone()), ctx.clone());
        answer(&job, Choice::KeepBoth, false);
        answer(&job, Choice::KeepBoth, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("a (2).txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dst.join("a (3).txt")).unwrap(), "y");
        for n in ["a.txt", "a (2).txt", "a (3).txt"] {
            fs::remove_file(dst.join(n)).unwrap();
        }

        let job = start(OpKind::Copy, both("a.txt"), Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "y");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 1, "nothing is left aside");
        fs::remove_file(dst.join("a.txt")).unwrap();

        let job = start(OpKind::Copy, both("a.txt"), Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Skip, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "x");
        assert_eq!(job.progress.lock().unwrap().skipped, 1);
        fs::remove_file(dst.join("a.txt")).unwrap();

        // Overwriting the rest, answered for all, still asks about the
        // chosen items of the same name.
        fs::write(src.join("b.txt"), "new").unwrap();
        fs::write(dst.join("b.txt"), "old").unwrap();
        let mut three = vec![src.join("b.txt")];
        three.extend(both("a.txt"));
        let job = start(OpKind::Copy, three, Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::Overwrite, true);
        assert!(c.more && c.chosen.is_none());
        let c = answer(&job, Choice::KeepBoth, false);
        assert!(!c.more && c.chosen.is_some());
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("b.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "x");
        assert_eq!(fs::read_to_string(dst.join("a (2).txt")).unwrap(), "y");
        for n in ["a.txt", "a (2).txt", "b.txt"] {
            fs::remove_file(dst.join(n)).unwrap();
        }

        // Merging the chosen folders asks about what is in both too,
        // whatever was answered for all before.
        fs::write(src.join("x").join("f").join("c.txt"), "x").unwrap();
        fs::write(src.join("y").join("f").join("c.txt"), "y").unwrap();
        let mut three = vec![src.join("b.txt")];
        three.extend(both("f"));
        fs::write(src.join("b.txt"), "new").unwrap();
        fs::write(dst.join("b.txt"), "old").unwrap();
        let job = start(OpKind::Copy, three, Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, true);
        let c = answer(&job, Choice::Overwrite, false);
        assert!(c.chosen.is_some() && c.src_dir && c.target_dir);
        let c = answer(&job, Choice::Skip, false);
        assert_eq!(c.target, dst.join("f").join("c.txt"));
        assert!(c.more && c.chosen.is_none());
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("f").join("c.txt")).unwrap(), "x");
        assert!(dst.join("f").join("y.txt").exists());
        fs::remove_dir_all(dst.join("f")).unwrap();
        fs::remove_file(dst.join("b.txt")).unwrap();
        fs::remove_file(src.join("x").join("f").join("c.txt")).unwrap();
        fs::remove_file(src.join("y").join("f").join("c.txt")).unwrap();

        // Answered for all inside such a merge, it is so only there.
        for (d, text) in [("x", "x"), ("y", "y")] {
            fs::create_dir_all(src.join(d).join("g")).unwrap();
            for n in ["c.txt", "d.txt"] {
                fs::write(src.join(d).join("f").join(n), text).unwrap();
                fs::write(src.join(d).join("g").join(n), text).unwrap();
            }
        }
        let mut four = both("f");
        four.extend(both("g"));
        let job = start(OpKind::Copy, four, Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        answer(&job, Choice::Overwrite, false);
        let c = answer(&job, Choice::Overwrite, true);
        assert!(c.target.starts_with(dst.join("f")));
        let c = answer(&job, Choice::Skip, false);
        assert!(c.target.starts_with(dst.join("g")), "{:?}", c.target);
        let c = answer(&job, Choice::Skip, false);
        assert!(c.target.starts_with(dst.join("g")), "{:?}", c.target);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        for n in ["c.txt", "d.txt"] {
            assert_eq!(fs::read_to_string(dst.join("f").join(n)).unwrap(), "y");
            assert_eq!(fs::read_to_string(dst.join("g").join(n)).unwrap(), "x");
        }
        fs::remove_dir_all(dst.join("f")).unwrap();
        fs::remove_dir_all(dst.join("g")).unwrap();
        for d in ["x", "y"] {
            fs::remove_dir_all(src.join(d).join("g")).unwrap();
            fs::remove_file(src.join(d).join("f").join("c.txt")).unwrap();
            fs::remove_file(src.join(d).join("f").join("d.txt")).unwrap();
        }

        // Folders: merged into the first.
        let job = start(OpKind::Copy, both("f"), Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::Overwrite, false);
        assert!(c.src_dir && c.target_dir);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert!(dst.join("f").join("x.txt").exists() && dst.join("f").join("y.txt").exists());
        fs::remove_dir_all(dst.join("f")).unwrap();

        // Moved to another drive: copied, so the same as a copy.
        // Not the folder other tests use: they run at the same time.
        if let Some(other) = other_drive().map(|o| o.with_file_name(format!("filer_ops_drive_same_name_{}", std::process::id()))) {
            let _ = fs::remove_dir_all(&other);
            fs::create_dir_all(&other).unwrap();
            let job = start(OpKind::Move, both("a.txt"), Some(other.clone()), ctx.clone());
            answer(&job, Choice::KeepBoth, false);
            wait(&job);
            assert!(errors(&job).is_empty(), "{:?}", errors(&job));
            assert_eq!(fs::read_to_string(other.join("a.txt")).unwrap(), "x");
            assert_eq!(fs::read_to_string(other.join("a (2).txt")).unwrap(), "y");
            assert!(!src.join("x").join("a.txt").exists() && !src.join("y").join("a.txt").exists());

            // From two drives, the later on the target's: overwriting the
            // earlier, it is moved after it is copied.
            fs::write(other.join("a.txt"), "o").unwrap();
            fs::write(src.join("y").join("a.txt"), "y").unwrap();
            fs::remove_file(other.join("a (2).txt")).unwrap();
            let sources = vec![other.join("a.txt"), src.join("y").join("a.txt")];
            let job = start(OpKind::Move, sources, Some(dst.clone()), ctx.clone());
            let c = answer(&job, Choice::Overwrite, false);
            assert_eq!(c.chosen, Some(other.join("a.txt")));
            wait(&job);
            assert!(errors(&job).is_empty(), "{:?}", errors(&job));
            assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "y");
            assert!(!other.join("a.txt").exists() && !src.join("y").join("a.txt").exists());
            assert_eq!(fs::read_dir(&dst).unwrap().count(), 1, "nothing is left aside");
            fs::remove_file(dst.join("a.txt")).unwrap();

            // Moving two folders of the same name from another drive: what
            // is skipped inside the merge stays.
            for (d, text) in [("x", "x"), ("y", "y")] {
                fs::create_dir_all(other.join(d).join("f")).unwrap();
                fs::write(other.join(d).join("f").join("c.txt"), text).unwrap();
                fs::write(other.join(d).join("f").join(format!("{d}.txt")), text).unwrap();
            }
            let sources = vec![other.join("x").join("f"), other.join("y").join("f")];
            let job = start(OpKind::Move, sources, Some(dst.clone()), ctx.clone());
            answer(&job, Choice::Overwrite, false);
            let c = answer(&job, Choice::Skip, false);
            assert_eq!(c.target, dst.join("f").join("c.txt"));
            wait(&job);
            assert!(errors(&job).is_empty(), "{:?}", errors(&job));
            assert_eq!(fs::read_to_string(dst.join("f").join("c.txt")).unwrap(), "x");
            assert!(dst.join("f").join("x.txt").exists() && dst.join("f").join("y.txt").exists());
            assert!(!other.join("x").join("f").exists());
            assert_eq!(fs::read_to_string(other.join("y").join("f").join("c.txt")).unwrap(), "y");
            assert!(!other.join("y").join("f").join("y.txt").exists());
            fs::remove_dir_all(&other).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn cancelling_the_job_takes_away_what_was_copied() {
        let base = base("cancel_job");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(src.join("big.bin"), vec![1u8; 128 << 20]).unwrap();
        // Called off once the big file is under way.
        TEST_CANCEL_IN.lock().unwrap().push(src.join("big.bin"));
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), egui::Context::default());
        wait(&job);
        TEST_CANCEL_IN.lock().unwrap().retain(|p| p != &src.join("big.bin"));
        let done = job.progress.lock().unwrap().done_bytes;
        assert!(done > 1 && done < 1 + (128 << 20), "called off within the copy: {done}");
        assert!(!dst.join("f").exists(), "nothing copied is left");
        assert_eq!(fs::read_to_string(src.join("a.txt")).unwrap(), "a", "the source stays");

        // What came into the copy meanwhile is not the job's: it stays.
        hold(&src.join("big.bin"), true);
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), egui::Context::default());
        reach(&job, "big.bin");
        fs::write(dst.join("f").join("other.txt"), "o").unwrap();
        job.cancel.store(true, Ordering::Relaxed);
        wait(&job);
        hold(&src.join("big.bin"), false);
        assert_eq!(fs::read_to_string(dst.join("f").join("other.txt")).unwrap(), "o");
        assert_eq!(fs::read_dir(dst.join("f")).unwrap().count(), 1, "the rest copied is not left");
        fs::remove_dir_all(&base).unwrap();
    }

    /// A job whose thread panics (a bug) is done all the same, with an
    /// error, whether it held its progress then (poisoned) or not: FileR
    /// waits for no job that never ends (closing once they are done, an
    /// update's restart, Windows kept from shutting down). What the UI asks
    /// of the job still answers; the name it took for a file written aside
    /// is let go, and another copy takes it (#560).
    #[test]
    fn a_job_whose_thread_panics_is_done_with_an_error() {
        let base = base("panic");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        for held in [false, true] {
            panic_in(&big, Some(held));
            let job = start(OpKind::Copy, vec![src.join("a.txt"), big.clone()], Some(dst.clone()), ctx.clone());
            let done = (0..500).any(|_| {
                std::thread::sleep(std::time::Duration::from_millis(10));
                job.lock().finished
            });
            panic_in(&big, None);
            assert!(done, "held {held}: the job is done");
            assert!(!job.progress.is_poisoned(), "held {held}: its progress is not left poisoned");
            let errors = job.progress.lock().unwrap().errors.clone();
            assert_eq!(errors, [format!("big.bin: {}", tr("job.panicked"))], "held {held}");
            assert!(writing(&dst.join("big.bin")).is_none(), "held {held}: the name taken is let go");
            assert!(job.busy().is_empty(), "held {held}: no item is left busy");
            let states: Vec<ItemState> = job.items().iter().map(|i| i.state).collect();
            assert_eq!(states, [ItemState::Done, ItemState::Failed], "held {held}");
            assert!(job.clash().is_none() && job.fraction() < 1.0, "held {held}");
            assert_eq!(names_in(&dst), ["a.txt"], "held {held}");
            // Another copy goes on as ever, to the name let go.
            let again = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
            wait(&again);
            assert!(again.progress.lock().unwrap().errors.is_empty(), "held {held}");
            assert_eq!(names_in(&dst), ["a.txt", "big.bin"], "held {held}");
            fs::remove_file(dst.join("a.txt")).unwrap();
            fs::remove_file(dst.join("big.bin")).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_file_being_copied_is_under_its_name_only_once_whole() {
        let base = base("aside");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        let big = src.join("big.bin");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();
        let busy = |job: &Job, path: &Path| find_busy(&job.busy(), path).is_some();
        // A process ended while the copy waits under way leaves what is
        // there then: never a part of the file under its own name.

        // To a new name.
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        assert_eq!(names_in(&dst), ["big.bin.filer-tmp"]);
        assert!(busy(&job, &dst.join("big.bin.filer-tmp")), "what is written aside takes no operation meanwhile");
        pause(&big, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst), ["big.bin"]);
        assert_eq!(fs::metadata(dst.join("big.bin")).unwrap().len(), ASIDE_FROM);
        assert!(job.busy().is_empty());
        let targets: Vec<PathBuf> = job.progress.lock().unwrap().busy.iter().filter(|b| b.role == Role::Target).map(|b| b.path.clone()).collect();
        assert_eq!(targets, [dst.join("big.bin")], "the target is under its name again");

        // Over a file there: it stays as it was meanwhile.
        fs::write(dst.join("big.bin"), "old").unwrap();
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        under_way(&big);
        assert_eq!(names_in(&dst), ["big.bin", "big.bin.filer-tmp"]);
        assert_eq!(fs::read_to_string(dst.join("big.bin")).unwrap(), "old");
        assert!(busy(&job, &dst.join("big.bin")), "the file there takes no operation meanwhile");
        pause(&big, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst), ["big.bin"]);
        assert_eq!(fs::metadata(dst.join("big.bin")).unwrap().len(), ASIDE_FROM);
        fs::remove_file(dst.join("big.bin")).unwrap();

        // In a folder copied.
        pause(&big, true);
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        assert_eq!(names_in(&dst.join("f")), ["a.txt", "big.bin.filer-tmp"]);
        assert!(busy(&job, &dst.join("f").join("big.bin.filer-tmp")));
        pause(&big, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst.join("f")), ["a.txt", "big.bin"]);
        fs::remove_dir_all(dst.join("f")).unwrap();

        // What another copy left aside stays as it was: written beside it.
        fs::write(dst.join("big.bin.filer-tmp"), "left").unwrap();
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        assert_eq!(names_in(&dst), ["big.bin (2).filer-tmp", "big.bin.filer-tmp"]);
        assert!(busy(&job, &dst.join("big.bin (2).filer-tmp")));
        pause(&big, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst), ["big.bin", "big.bin.filer-tmp"]);
        assert_eq!(fs::read_to_string(dst.join("big.bin.filer-tmp")).unwrap(), "left");
        fs::remove_file(dst.join("big.bin")).unwrap();
        fs::remove_file(dst.join("big.bin.filer-tmp")).unwrap();

        // Its name taken meanwhile (by another program): not replaced, as
        // the copy made under it would not be (`COPY_FILE_FAIL_IF_EXISTS`).
        // A read-only source makes what is written aside read-only.
        for read_only in [false, true] {
            set_attributes(&big, if read_only { 0x1 } else { 0x80 });
            pause(&big, true);
            let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
            under_way(&big);
            fs::write(dst.join("big.bin"), "made meanwhile").unwrap();
            pause(&big, false);
            wait(&job);
            let exists = std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32);
            assert_eq!(errors(&job), [format!("{}: {exists}", big.display())]);
            assert!(job.items().iter().all(|i| i.state == ItemState::Failed));
            assert_eq!(fs::read_to_string(dst.join("big.bin")).unwrap(), "made meanwhile");
            assert_eq!(names_in(&dst), ["big.bin"], "nothing is left aside");
            fs::remove_file(dst.join("big.bin")).unwrap();
        }
        set_attributes(&big, 0x80);

        // A file smaller than `ASIDE_FROM` is written under its name (a
        // name changed after would slow a copy of many down); one of that
        // size, aside.
        let sized = |len: u64| {
            let file = base.join("src").join(format!("s{len}.bin"));
            fs::write(&file, vec![2u8; len as usize]).unwrap();
            file
        };
        for (file, written_as) in [(sized(ASIDE_FROM - 1), format!("s{}.bin", ASIDE_FROM - 1)), (sized(ASIDE_FROM), format!("s{ASIDE_FROM}.bin.filer-tmp"))] {
            pause(&file, true);
            let job = start(OpKind::Copy, vec![file.clone()], Some(dst.clone()), ctx.clone());
            under_way(&file);
            assert_eq!(names_in(&dst), [written_as]);
            pause(&file, false);
            wait(&job);
            assert!(errors(&job).is_empty(), "{:?}", errors(&job));
            assert_eq!(names_in(&dst), [file.file_name().unwrap().to_string_lossy()]);
            fs::remove_file(dst.join(file.file_name().unwrap())).unwrap();
        }

        // Moved to another drive: the source stays until the copy is whole.
        if let Some(other) = other_drive().map(|o| o.with_file_name(format!("filer_ops_drive_aside_{}", std::process::id()))) {
            let _ = fs::remove_dir_all(&other);
            fs::create_dir_all(&other).unwrap();
            pause(&big, true);
            let job = start(OpKind::Move, vec![big.clone()], Some(other.clone()), ctx.clone());
            under_way(&big);
            assert_eq!(names_in(&other), ["big.bin.filer-tmp"]);
            assert!(big.exists());
            pause(&big, false);
            wait(&job);
            assert!(errors(&job).is_empty(), "{:?}", errors(&job));
            assert_eq!(names_in(&other), ["big.bin"]);
            assert!(!big.exists());
            fs::remove_dir_all(&other).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_copy_cut_short_leaves_nothing_aside() {
        let base = base("cut_short");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();

        // Called off.
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        job.cancel.store(true, Ordering::Relaxed);
        wait(&job);
        pause(&big, false);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(names_in(&dst), Vec::<String>::new());

        // Failing: the source can be read no further (locked).
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        let held = OpenOptions::new().read(true).open(&big).unwrap();
        held.lock().unwrap();
        pause(&big, false);
        wait(&job);
        drop(held);
        let errors = job.progress.lock().unwrap().errors.clone();
        let locked = std::io::Error::from_raw_os_error(33);
        assert_eq!(errors, [format!("{}: {locked}", big.display())]);
        assert_eq!(names_in(&dst), Vec::<String>::new());
        fs::remove_dir_all(&base).unwrap();
    }

    /// Where the jobs this test starts record what they write into (see
    /// `unfinished::record_here`): a folder of its own, gone with it.
    struct Records(Arc<unfinished::Store>, PathBuf);

    impl Records {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("filer_job_records_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            let store = Arc::new(unfinished::Store::new(dir.clone()).unwrap());
            unfinished::record_here(Some(store.clone()));
            Self(store, dir)
        }

        /// The folders the jobs under way write into, as on disk.
        fn dests(&self) -> Vec<PathBuf> {
            self.0.on_disk().unwrap_or_default().into_iter().map(|r| r.dest).collect()
        }
    }

    impl Drop for Records {
        fn drop(&mut self) {
            unfinished::record_here(None);
            self.0.end();
            let _ = fs::remove_dir_all(&self.1);
        }
    }

    /// A copy under way has the folder it writes into on disk (what its
    /// process ended then leaves: the next FileR finds it), recorded once
    /// for the job, not for each file. The record goes as the job ends,
    /// done, called off, failing or panicking, before it is seen done:
    /// FileR, closing once its jobs are done, ends then. Two jobs at once
    /// have a record each (#561).
    #[test]
    fn a_job_writing_is_recorded_until_it_ends_however_it_ends() {
        let base = base("records");
        let (src, dst, other) = (base.join("src"), base.join("dst"), base.join("other"));
        let (small, big) = (src.join("a.txt"), src.join("big.bin"));
        fs::create_dir_all(&other).unwrap();
        fs::write(&small, "a").unwrap();
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let records = Records::new("ends");
        let ctx = egui::Context::default();
        let ended = |job: &Job, how: &str| {
            wait(job);
            assert_eq!(records.0.on_disk(), Some(Vec::new()), "{how}: the record goes before the job is seen done");
        };
        let empty = || {
            fs::remove_dir_all(&dst).unwrap();
            fs::create_dir(&dst).unwrap();
        };

        // Done.
        pause(&big, true);
        let job = start(OpKind::Copy, vec![small.clone(), big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        let names = vec!["a.txt".to_string(), "big.bin".to_string()];
        assert_eq!(records.0.on_disk(), Some(vec![unfinished::Record { dest: dst.clone(), moving: false, names, count: 2, from: Vec::new() }]));
        let found = unfinished::find_in(&records.1, |_, _| false);
        assert_eq!(found.places.iter().map(|p| p.dest.clone()).collect::<Vec<_>>(), [dst.clone()], "ended now, it is found cut short");
        assert!(unfinished::find_in(&records.1, unfinished::running).places.is_empty(), "this process runs: its job is not cut short");
        pause(&big, false);
        ended(&job, "done");
        assert_eq!(names_in(&dst), ["a.txt", "big.bin"]);
        assert_eq!(records.0.writes(), 2, "written as it started writing and as it ended, not for each file");
        empty();

        // Called off.
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        assert_eq!(records.dests(), [dst.clone()]);
        job.cancel.store(true, Ordering::Relaxed);
        ended(&job, "called off");
        pause(&big, false);

        // Failing: the source can be read no further (locked).
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        let held = OpenOptions::new().read(true).open(&big).unwrap();
        held.lock().unwrap();
        pause(&big, false);
        ended(&job, "failing");
        drop(held);
        assert_eq!(job.progress.lock().unwrap().errors.len(), 1);

        // Panicking (a bug).
        panic_in(&big, Some(false));
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        ended(&job, "panicking");
        panic_in(&big, None);
        assert_eq!(names_in(&dst), Vec::<String>::new());

        // Two at once, into two folders: the one left running keeps its own.
        pause(&big, true);
        hold(&small, true);
        let a = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        let b = start(OpKind::Copy, vec![small.clone()], Some(other.clone()), ctx.clone());
        reach(&b, "a.txt");
        assert_eq!(records.dests(), [dst.clone(), other.clone()]);
        hold(&small, false);
        wait(&b);
        assert_eq!(records.dests(), [dst.clone()], "the other's stays while it runs");
        pause(&big, false);
        ended(&a, "both done");
        fs::remove_dir_all(&base).unwrap();
    }

    /// A move that renames alone (on the same drive) leaves nothing half
    /// written: nothing is recorded for it, nor for deleting. One merging a
    /// folder into another there copies what it holds: it is, with the
    /// folder it moves from (part may be left there) (#561).
    #[test]
    fn only_jobs_that_write_are_recorded() {
        let base = base("records_written");
        let (src, dst) = (base.join("src"), base.join("dst"));
        fs::create_dir_all(src.join("f")).unwrap();
        fs::write(src.join("f").join("a.txt"), "a").unwrap();
        fs::write(src.join("b.txt"), "b").unwrap();
        let records = Records::new("written");
        let ctx = egui::Context::default();
        let job = start(OpKind::Move, vec![src.join("f"), src.join("b.txt")], Some(dst.clone()), ctx.clone());
        wait(&job);
        assert_eq!(job.progress.lock().unwrap().errors, Vec::<String>::new());
        assert_eq!(names_in(&dst), ["b.txt", "f"]);
        assert_eq!(records.0.writes(), 0, "moved by renaming: nothing recorded");
        let job = start(OpKind::Delete, vec![dst.join("b.txt")], None, ctx.clone());
        wait(&job);
        assert_eq!(names_in(&dst), ["f"]);
        assert_eq!(records.0.writes(), 0, "deleted: nothing recorded");

        let c = src.join("f").join("c.txt");
        fs::create_dir_all(src.join("f")).unwrap();
        fs::write(&c, "c").unwrap();
        hold(&c, true);
        let job = start(OpKind::Move, vec![src.join("f")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        reach(&job, "c.txt");
        let recorded = records.0.on_disk().unwrap_or_default().into_iter().map(|r| (r.dest, r.moving, r.from)).collect::<Vec<_>>();
        assert_eq!(recorded, [(dst.clone(), true, vec![src.clone()])], "merged into the folder there: recorded, with where it is moved from");
        hold(&c, false);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(names_in(&dst.join("f")), ["a.txt", "c.txt"]);
        assert!(!src.join("f").exists());
        assert_eq!(records.dests(), Vec::<PathBuf>::new());
        assert_eq!(records.0.writes(), 2);
        fs::remove_dir_all(&base).unwrap();
    }

    /// A move of what a drop holds (7-Zip's, see `shell::Held`) is recorded
    /// without the folder holding it as moved from: that folder goes once
    /// the job ends, or as the next FileR starts. Before, the dialog of the
    /// jobs cut short offered to open it, gone by then (#599).
    #[test]
    fn a_folder_held_for_a_drop_is_not_recorded_as_moved_from() {
        use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
        crate::shell::com_init();
        let base = base("records_held");
        let (temp, dst) = (base.join("7zE"), base.join("dst"));
        fs::create_dir_all(temp.join("f")).unwrap();
        fs::write(temp.join("f").join("c.txt"), "c").unwrap();
        fs::create_dir_all(dst.join("f")).unwrap();
        fs::write(dst.join("f").join("a.txt"), "a").unwrap();
        let (data, _) = Data::of(vec![temp.join("f")], Some(SEVEN_ZIP_TEMP));
        let inbox = crate::shell::DropInbox::default();
        crate::shell::test_drop(&crate::shell::test_target(&inbox, &egui::Context::default()), &data, 0, (0, 0), 3);
        let dropped = inbox.take(0).remove(0);
        let folder = dropped.paths[0].parent().unwrap().to_path_buf();
        assert_ne!(folder, temp, "held");
        let c = dropped.paths[0].join("c.txt");
        let records = Records::new("held");
        hold(&c, true);
        let job = start_holding(OpKind::Move, dropped.paths.clone(), Some(dst.clone()), egui::Context::default(), dropped.held);
        answer(&job, Choice::Overwrite, false);
        reach(&job, "c.txt");
        let recorded = records.0.on_disk().unwrap_or_default().into_iter().map(|r| (r.dest, r.moving, r.from)).collect::<Vec<_>>();
        hold(&c, false);
        wait(&job);
        assert_eq!(recorded, [(dst.clone(), true, Vec::new())], "not the folder held ({})", folder.display());
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(names_in(&dst.join("f")), ["a.txt", "c.txt"]);
        assert!(!folder.exists(), "the folder held gone with the job");
        fs::remove_dir_all(&base).unwrap();
    }

    /// What a job asks of its places (its sources, its target) is asked
    /// with the end of the process held off: on Google Drive's drive, a
    /// job's thread ended with its process in the middle of an ask would
    /// leave the process behind for good (#555). Copies, moves, deletions
    /// and the Recycle Bin alike.
    #[test]
    fn a_job_asks_its_places_with_the_end_of_the_process_held_off() {
        let base = base("held_off");
        let (src, dst) = (base.join("src"), base.join("dst"));
        for n in ["a.txt", "b.txt"] {
            fs::write(src.join(n), n).unwrap();
        }
        fs::create_dir(src.join("f")).unwrap();
        fs::write(src.join("f").join("c.txt"), "c").unwrap();
        let run = |kind: OpKind, item: PathBuf, dest: Option<PathBuf>| {
            let i = item.clone();
            crate::platform::held_off(&item, move || {
                let job = start(kind, vec![i], dest, egui::Context::default());
                wait(&job);
                let errors = job.progress.lock().unwrap().errors.clone();
                errors
            })
        };
        assert_eq!(run(OpKind::Copy, src.join("a.txt"), Some(dst.clone())), (true, Vec::new()), "copied");
        assert_eq!(run(OpKind::Move, src.join("b.txt"), Some(dst.clone())), (true, Vec::new()), "moved");
        assert_eq!(names_in(&dst), ["a.txt", "b.txt"]);
        assert_eq!(run(OpKind::Delete, src.join("f"), None), (true, Vec::new()), "deleted");
        assert!(!src.join("f").exists());
        // Not there: the Recycle Bin is asked all the same (and refuses it).
        let (held, errors) = run(OpKind::Trash, src.join("gone.txt"), None);
        assert!(held, "trashed");
        assert_eq!(errors.len(), 1, "{errors:?}");

        // Not only as it begins: the file being copied is asked, and what a
        // deletion lists and removes.
        static ASKED: crate::platform::DriveAsks = crate::platform::DriveAsks::new();
        ask_in(Some(&ASKED));
        let ctx = egui::Context::default();
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; 1 << 20]).unwrap();
        pause(&big, true);
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        assert_eq!(ASKED.asking(), 1, "the file being copied is asked");
        pause(&big, false);
        wait(&job);
        assert_eq!(ASKED.asking(), 0);
        let g = src.join("g");
        fs::create_dir(&g).unwrap();
        for n in ["a.txt", "b.txt"] {
            fs::write(g.join(n), n).unwrap();
        }
        pause(&g.join("a.txt"), true);
        let job = start(OpKind::Delete, vec![g.clone()], None, ctx.clone());
        under_way(&g.join("a.txt"));
        assert_eq!(ASKED.asking(), 1, "the items being removed are asked");
        pause(&g.join("a.txt"), false);
        wait(&job);
        ask_in(None);
        assert_eq!(ASKED.asking(), 0);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert!(!g.exists());
        fs::remove_dir_all(&base).unwrap();
    }

    /// FileR ending, a job begins nothing more (#555): the file it copies
    /// stops at once, waited for as it does (see `platform::DriveAsks`), and
    /// goes; what was to be copied after is not; what it copied stays (not
    /// taken away), its record with it, for the next FileR to tell where it
    /// was writing (#561). A move takes nothing away from where it moves
    /// from; a deletion leaves the rest. None is an error.
    #[test]
    fn a_job_stops_as_filer_ends() {
        use crate::platform::DriveAsks;
        use std::time::Duration;
        let base = base("ending");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let first = src.join("a.bin");
        fs::create_dir(src.join("f")).unwrap();
        fs::write(src.join("f").join("a.txt"), "a").unwrap();
        // Written under its name (see `ASIDE_FROM`).
        fs::write(&first, vec![1u8; ASIDE_FROM as usize - 1]).unwrap();
        fs::write(src.join("b.txt"), "b").unwrap();
        let records = Records::new("ending");
        let ctx = egui::Context::default();

        // Copying: ended as the second item's file is under way.
        static COPYING: DriveAsks = DriveAsks::new();
        ask_in(Some(&COPYING));
        pause(&first, true);
        let job = start(OpKind::Copy, vec![src.join("f"), first.clone(), src.join("b.txt")], Some(dst.clone()), ctx.clone());
        under_way(&first);
        assert_eq!(names_in(&dst), ["a.bin", "f"]);
        let started = Instant::now();
        assert!(COPYING.end(Duration::from_secs(10)), "the job's asks ended");
        assert!(started.elapsed() < Duration::from_secs(3), "took {:?}", started.elapsed());
        assert_eq!(names_in(&dst), ["f"], "the file under way stopped, and went, before FileR ended");
        pause(&first, false);
        wait(&job);
        assert_eq!(names_in(&dst), ["f"], "nothing more copied");
        assert_eq!(names_in(&dst.join("f")), ["a.txt"], "what it copied stays");
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(records.dests(), std::slice::from_ref(&dst), "its record stays");
        KEPT.lock().unwrap().clear();
        assert_eq!(records.dests(), Vec::<PathBuf>::new());

        // Moving, merged into the folder there (copied, then taken away
        // from where it moves from): ended as its second file is under way,
        // nothing is taken away.
        static MOVING: DriveAsks = DriveAsks::new();
        ask_in(Some(&MOVING));
        let m = src.join("m");
        fs::create_dir(&m).unwrap();
        fs::create_dir(dst.join("m")).unwrap();
        fs::write(m.join("a.txt"), "a").unwrap();
        fs::write(m.join("b.bin"), vec![1u8; 1 << 20]).unwrap();
        fs::write(m.join("c.txt"), "c").unwrap();
        pause(&m.join("b.bin"), true);
        let job = start(OpKind::Move, vec![m.clone()], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        under_way(&m.join("b.bin"));
        assert!(MOVING.end(Duration::from_secs(10)), "the job's asks ended");
        pause(&m.join("b.bin"), false);
        wait(&job);
        assert_eq!(names_in(&m), ["a.txt", "b.bin", "c.txt"], "nothing taken away from where it moves from");
        assert_eq!(names_in(&dst.join("m")), ["a.txt"], "what it copied stays, the file under way went");
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(records.dests(), std::slice::from_ref(&dst), "its record stays");
        KEPT.lock().unwrap().clear();

        // Deleting: ended as it asks for the folder.
        static DELETING: DriveAsks = DriveAsks::new();
        ask_in(Some(&DELETING));
        let f = src.join("f");
        crate::platform::hold_asks(&f);
        let job = start(OpKind::Delete, vec![f.clone()], None, ctx.clone());
        let asked = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            crate::platform::asks_held(&f) > 0
        });
        let ending = std::thread::spawn(|| DELETING.end(Duration::from_secs(10)));
        std::thread::sleep(Duration::from_millis(100));
        let waited = !ending.is_finished();
        crate::platform::release_asks(&f);
        assert!(asked, "asked for the folder");
        assert!(waited, "ended with the job's ask under way");
        assert!(ending.join().unwrap(), "the job's asks ended");
        wait(&job);
        assert_eq!(names_in(&f), ["a.txt"], "nothing more removed");
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);

        // Deleting: ended once part of the folder is removed, the rest stays.
        static DELETING_MORE: DriveAsks = DriveAsks::new();
        ask_in(Some(&DELETING_MORE));
        let d = src.join("d");
        fs::create_dir_all(d.join("s")).unwrap();
        for n in ["a.txt", "b.txt", "s/c.txt"] {
            fs::write(d.join(n), n).unwrap();
        }
        pause(&d.join("a.txt"), true);
        let job = start(OpKind::Delete, vec![d.clone()], None, ctx.clone());
        under_way(&d.join("a.txt"));
        assert!(DELETING_MORE.end(Duration::from_secs(10)), "the job's asks ended");
        pause(&d.join("a.txt"), false);
        wait(&job);
        ask_in(None);
        assert_eq!(names_in(&d), ["b.txt", "s"], "removed up to where FileR ended");
        assert_eq!(names_in(&d.join("s")), ["c.txt"]);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        drop(records);
        fs::remove_dir_all(&base).unwrap();
    }

    /// Called off while a folder is deleted (the whole job, or that item),
    /// the deletion stops at once, inside the folder too (in a folder in
    /// it, among them), as Explorer does: what is left of it stays (#581).
    /// The whole job called off, nothing more is deleted; the item alone,
    /// the next one is. Neither is an error, as for a copy called off.
    #[test]
    fn a_deletion_called_off_stops_inside_the_folder() {
        let base = base("delete_called_off");
        let src = base.join("src");
        let d = src.join("d");
        fs::create_dir_all(d.join("s")).unwrap();
        for n in 0..500 {
            fs::write(d.join(format!("f{n:03}.txt")), "f").unwrap();
            fs::write(d.join("s").join(format!("g{n:03}.txt")), "g").unwrap();
        }
        let next = src.join("x.txt");
        fs::write(&next, "x").unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();
        let names = |n: std::ops::Range<usize>, of: &str| n.map(|n| format!("{of}{n:03}.txt")).collect::<Vec<_>>();

        // The whole job, as the folder's 101st file is removed (they go in
        // the order listed).
        let at = d.join("f100.txt");
        pause(&at, true);
        let job = start(OpKind::Delete, vec![d.clone(), next.clone()], None, ctx.clone());
        under_way(&at);
        job.cancel.store(true, Ordering::Relaxed);
        pause(&at, false);
        wait(&job);
        let mut left = names(101..500, "f");
        left.push("s".into());
        assert_eq!(fs::read_dir(&d).map(|_| names_in(&d)).ok(), Some(left), "stopped after the file under way");
        assert_eq!(names_in(&d.join("s")), names(0..500, "g"), "nothing more removed");
        assert!(next.exists(), "nothing more deleted");
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));

        // That item alone, in a folder in it, as its 101st file is removed.
        let at = d.join("s").join("g100.txt");
        pause(&at, true);
        let job = start(OpKind::Delete, vec![d.clone(), next.clone()], None, ctx.clone());
        under_way(&at);
        assert!(job.cancel_item(&d));
        pause(&at, false);
        wait(&job);
        assert_eq!(fs::read_dir(&d).map(|_| names_in(&d)).ok(), Some(vec!["s".to_string()]), "stopped in the folder in it");
        assert_eq!(names_in(&d.join("s")), names(101..500, "g"), "stopped after the file under way");
        assert!(!next.exists(), "the next item deleted");
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(job.items().iter().map(|i| i.state).collect::<Vec<_>>(), [ItemState::Cancelled, ItemState::Done]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_is_under_the_name_to_write_aside_at_is_left_as_it_was() {
        let base = base("aside_there");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let tmp = dst.join("big.bin.filer-tmp");
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        // The source not to be opened (held without sharing): `CopyFileExW`
        // fails before it makes anything. Another copy's aside (read-only
        // here) stays, and nothing else is left.
        fs::write(&tmp, "left").unwrap();
        set_attributes(&tmp, 0x1);
        let held = OpenOptions::new().read(true).share_mode(0).open(&big).unwrap();
        let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        wait(&job);
        drop(held);
        let shared = std::io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32);
        assert_eq!(errors(&job), [format!("{}: {shared}", big.display())]);
        assert_eq!(names_in(&dst), ["big.bin.filer-tmp"]);
        assert_eq!(fs::read_to_string(&tmp).unwrap(), "left");
        assert_eq!(attributes(&tmp), 0x1);
        set_attributes(&tmp, 0x80);
        fs::remove_file(&tmp).unwrap();

        // A folder of that name: written beside it.
        fs::create_dir(&tmp).unwrap();
        for over in [false, true] {
            if over {
                fs::write(dst.join("big.bin"), "old").unwrap();
            }
            let job = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
            if over {
                answer(&job, Choice::Overwrite, false);
            }
            wait(&job);
            assert!(errors(&job).is_empty(), "over: {over}: {:?}", errors(&job));
            assert_eq!(names_in(&dst), ["big.bin", "big.bin.filer-tmp"], "over: {over}");
            assert_eq!(fs::metadata(dst.join("big.bin")).unwrap().len(), ASIDE_FROM);
            assert!(tmp.is_dir());
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_another_job_writes_aside_for_is_taken() {
        let base = base("taken_aside");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();
        // The job has chosen where its items go (and is on its way).
        let placed = |job: &Job| {
            for _ in 0..500 {
                if !job.progress.lock().unwrap().busy.is_empty() {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            panic!("the job did not get under way");
        };

        // Pasted twice in its folder: the second copy takes the next name,
        // as it would with the first one's file under its name.
        pause(&big, true);
        let first = start(OpKind::Copy, vec![big.clone()], Some(src.clone()), ctx.clone());
        under_way(&big);
        let second = start(OpKind::Copy, vec![big.clone()], Some(src.clone()), ctx.clone());
        placed(&second);
        pause(&big, false);
        wait(&first);
        wait(&second);
        assert!(errors(&first).is_empty() && errors(&second).is_empty(), "{:?} {:?}", errors(&first), errors(&second));
        assert_eq!(names_in(&src), ["big (2).bin", "big (3).bin", "big.bin"]);
        fs::remove_file(src.join("big (2).bin")).unwrap();
        fs::remove_file(src.join("big (3).bin")).unwrap();

        // Pasted twice in another folder: the second asks about the name,
        // telling what is written so far.
        pause(&big, true);
        let first = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        let second = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        let c = answer(&second, Choice::KeepBoth, false);
        assert_eq!(c.target, dst.join("big.bin"));
        assert!(c.target_file.is_some() && !c.target_dir);
        placed(&second);
        pause(&big, false);
        wait(&first);
        wait(&second);
        assert!(errors(&first).is_empty() && errors(&second).is_empty(), "{:?} {:?}", errors(&first), errors(&second));
        assert_eq!(names_in(&dst), ["big (2).bin", "big.bin"]);
        fs::remove_file(dst.join("big.bin")).unwrap();
        fs::remove_file(dst.join("big (2).bin")).unwrap();

        // Chosen by both before either wrote: the one later to write fails
        // as it starts (not once all is copied), as it did when the file
        // was written under its name.
        let x = src.join("x.txt");
        fs::write(&x, "x").unwrap();
        hold(&x, true);
        let first = start(OpKind::Copy, vec![x.clone(), big.clone()], Some(dst.clone()), ctx.clone());
        reach(&first, "x.txt");
        pause(&big, true);
        let second = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
        under_way(&big);
        hold(&x, false);
        wait(&first);
        let exists = std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32);
        assert_eq!(errors(&first), [format!("{}: {exists}", big.display())]);
        assert!(!second.progress.lock().unwrap().finished, "the other copy is still on its way");
        pause(&big, false);
        wait(&second);
        assert!(errors(&second).is_empty(), "{:?}", errors(&second));
        assert_eq!(names_in(&dst), ["big.bin", "x.txt"]);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn overwriting_a_name_another_job_writes_aside_for_fails() {
        let base = base("over_aside");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();
        let exists = std::io::Error::from_raw_os_error(ERROR_FILE_EXISTS as i32);

        // A file moved there on the same drive, or a smaller one copied
        // there (written under its name), fails as the copy written aside
        // would (it is not replaced either). Nothing is put under the name
        // meanwhile.
        let other = src.join("o");
        fs::create_dir_all(&other).unwrap();
        let small = other.join("big.bin");
        for kind in [OpKind::Move, OpKind::Copy] {
            fs::write(&small, "small").unwrap();
            pause(&big, true);
            let first = start(OpKind::Copy, vec![big.clone()], Some(dst.clone()), ctx.clone());
            under_way(&big);
            let second = start(kind, vec![small.clone()], Some(dst.clone()), ctx.clone());
            let c = answer(&second, Choice::Overwrite, false);
            assert_eq!(c.target, dst.join("big.bin"), "{kind:?}");
            wait(&second);
            assert_eq!(errors(&second), [format!("{}: {exists}", small.display())], "{kind:?}");
            assert!(small.exists(), "{kind:?}: the source stays");
            assert_eq!(names_in(&dst), ["big.bin.filer-tmp"], "{kind:?}");
            pause(&big, false);
            wait(&first);
            assert!(errors(&first).is_empty(), "{kind:?}: {:?}", errors(&first));
            assert_eq!(names_in(&dst), ["big.bin"], "{kind:?}");
            assert_eq!(fs::metadata(dst.join("big.bin")).unwrap().len(), ASIDE_FROM, "{kind:?}");
            fs::remove_file(dst.join("big.bin")).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_another_job_writes_aside_for_is_taken_in_a_folder_merged_into() {
        let base = base("merge_aside");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let big = src.join("big.bin");
        fs::write(&big, vec![1u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        // Asked about, and kept both, the next name (not the one written
        // aside for).
        let f = src.join("o").join("f");
        fs::create_dir_all(&f).unwrap();
        fs::write(f.join("big.bin"), "small").unwrap();
        fs::create_dir_all(dst.join("f")).unwrap();
        pause(&big, true);
        let first = start(OpKind::Copy, vec![big.clone()], Some(dst.join("f")), ctx.clone());
        under_way(&big);
        let second = start(OpKind::Copy, vec![f.clone()], Some(dst.clone()), ctx.clone());
        let c = answer(&second, Choice::Overwrite, false);
        assert!(c.src_dir && c.target_dir);
        let c = answer(&second, Choice::KeepBoth, false);
        assert_eq!(c.target, dst.join("f").join("big.bin"));
        wait(&second);
        assert!(errors(&second).is_empty(), "{:?}", errors(&second));
        assert_eq!(names_in(&dst.join("f")), ["big (2).bin", "big.bin.filer-tmp"]);
        pause(&big, false);
        wait(&first);
        assert!(errors(&first).is_empty(), "{:?}", errors(&first));
        assert_eq!(names_in(&dst.join("f")), ["big (2).bin", "big.bin"]);
        assert_eq!(fs::read_to_string(dst.join("f").join("big (2).bin")).unwrap(), "small");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_is_written_aside_held_a_moment_is_put_under_its_name() {
        let base = base("held_aside");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let a = src.join("a.txt");
        fs::write(&a, "new").unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();
        let held = |d: Option<std::time::Duration>| {
            let mut h = TEST_HELD_ASIDE.lock().unwrap();
            h.retain(|(p, _)| p != &a);
            if let Some(d) = d {
                h.push((a.clone(), d));
            }
        };
        let overwrite = || {
            fs::write(dst.join("a.txt"), "old").unwrap();
            let job = start(OpKind::Copy, vec![a.clone()], Some(dst.clone()), ctx.clone());
            answer(&job, Choice::Overwrite, false);
            wait(&job);
            job
        };

        // Held open a moment (by a virus scanner, say): tried again.
        held(Some(std::time::Duration::from_millis(300)));
        let job = overwrite();
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "new");
        assert_eq!(names_in(&dst), ["a.txt"]);

        // Held longer: given up after a second, the file there as it was.
        // What is aside is left while held.
        held(Some(std::time::Duration::from_millis(2500)));
        let job = overwrite();
        held(None);
        let shared = std::io::Error::from_raw_os_error(ERROR_SHARING_VIOLATION as i32);
        assert_eq!(errors(&job), [format!("{}: {shared}", dst.join("a.txt").display())]);
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "old");
        assert_eq!(names_in(&dst), ["a.txt", "a.txt.filer-tmp"]);
        // Let go of in a while.
        for _ in 0..100 {
            if fs::remove_dir_all(&base).is_ok() {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        panic!("what is aside was held on");
    }

    #[test]
    fn a_file_of_a_long_name_is_copied() {
        let base = base("long_name");
        let (src, dst) = (base.join("src"), base.join("dst"));
        // As long as a name can be: with `.filer-tmp`, too long. Large
        // enough to be written aside to a new name too.
        let name = format!("{}.txt", "n".repeat(251));
        fs::write(src.join(&name), vec![2u8; ASIDE_FROM as usize]).unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        let job = start(OpKind::Copy, vec![src.join(&name)], Some(dst.clone()), ctx.clone());
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst), [name.as_str()]);

        fs::write(dst.join(&name), "old").unwrap();
        let job = start(OpKind::Copy, vec![src.join(&name)], Some(dst.clone()), ctx);
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(names_in(&dst), [name.as_str()]);
        assert_eq!(fs::metadata(dst.join(&name)).unwrap().len(), ASIDE_FROM);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn the_same_place_spelled_otherwise_is_the_same() {
        let base = base("case");
        let src = base.join("src");
        fs::create_dir_all(src.join("f").join("sub")).unwrap();
        fs::write(src.join("f").join("a.txt"), "a").unwrap();
        let upper = |p: &Path| PathBuf::from(p.to_string_lossy().to_uppercase());
        let ctx = egui::Context::default();

        // Moved into the folder it is in: nothing to do, nothing asked.
        let job = start(OpKind::Move, vec![src.join("f")], Some(upper(&src)), ctx.clone());
        wait(&job);
        assert!(job.clash().is_none());
        assert_eq!(fs::read_to_string(src.join("f").join("a.txt")).unwrap(), "a", "the folder stays");

        // Copied into itself: refused, nothing made.
        let job = start(OpKind::Copy, vec![src.join("f")], Some(upper(&src.join("f").join("sub"))), ctx);
        wait(&job);
        assert_eq!(job.progress.lock().unwrap().errors.len(), 1);
        assert_eq!(fs::read_dir(src.join("f").join("sub")).unwrap().count(), 0);
        fs::remove_dir_all(&base).unwrap();
    }

    /// Run only where a folder can be made to tell case apart.
    #[test]
    fn names_differing_by_case_are_other_places_where_the_folder_tells_them_apart() {
        let base = base("case_sensitive");
        let cs = base.join("cs");
        fs::create_dir(&cs).unwrap();
        if !fsutil::make_case_sensitive(&cs) {
            eprintln!("skipped: a folder cannot be made to tell case apart here");
            fs::remove_dir_all(&base).unwrap();
            return;
        }
        // Folders made in it tell case apart too.
        fs::create_dir_all(cs.join("a").join("f")).unwrap();
        fs::create_dir(cs.join("A")).unwrap();
        fs::write(cs.join("a").join("f").join("x.txt"), "x").unwrap();
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        // Moved from "a" to "A": moved, not taken for where it is.
        let job = start(OpKind::Move, vec![cs.join("a").join("f")], Some(cs.join("A")), ctx.clone());
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(cs.join("A").join("f").join("x.txt")).unwrap(), "x");
        assert!(!cs.join("a").join("f").exists());

        // Copied from "A" into "a": not into itself.
        let job = start(OpKind::Copy, vec![cs.join("A").join("f")], Some(cs.join("a")), ctx.clone());
        wait(&job);
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(cs.join("a").join("f").join("x.txt")).unwrap(), "x");

        // "t.txt" and "T.txt" from two folders: two names there, nothing asked.
        fs::write(cs.join("a").join("t.txt"), "lower").unwrap();
        fs::write(cs.join("A").join("T.txt"), "upper").unwrap();
        let into = cs.join("into");
        fs::create_dir(&into).unwrap();
        let job = start(OpKind::Copy, vec![cs.join("a").join("t.txt"), cs.join("A").join("T.txt")], Some(into.clone()), ctx.clone());
        let asked = answer_each(&job, Choice::Overwrite);
        assert!(asked.is_empty(), "{asked:?}");
        assert!(errors(&job).is_empty(), "{:?}", errors(&job));
        assert_eq!(fs::read_to_string(into.join("t.txt")).unwrap(), "lower");
        assert_eq!(fs::read_to_string(into.join("T.txt")).unwrap(), "upper");

        // Merged into a folder that does not tell them apart: the second
        // is not written over the first (not asked about, not replaced).
        // Moved, nothing of the source goes.
        let m = cs.join("m");
        fs::create_dir(&m).unwrap();
        fs::write(m.join("t.txt"), "lower").unwrap();
        fs::write(m.join("T.txt"), "upper").unwrap();
        let dst = base.join("dst");
        for kind in [OpKind::Copy, OpKind::Move] {
            fs::create_dir_all(dst.join("m")).unwrap();
            fs::write(dst.join("m").join("old.txt"), "old").unwrap();
            let job = start(kind, vec![m.clone()], Some(dst.clone()), ctx.clone());
            let c = answer(&job, Choice::Overwrite, false);
            assert!(c.src_dir && c.target_dir);
            let asked = answer_each(&job, Choice::Overwrite);
            assert!(asked.is_empty(), "{kind:?}: {asked:?}");
            assert_eq!(errors(&job).len(), 1, "{kind:?}: {:?}", errors(&job));
            let mut there: Vec<String> = fs::read_dir(dst.join("m")).unwrap().flatten().map(|e| fs::read_to_string(e.path()).unwrap()).collect();
            there.sort();
            let first = fs::read_dir(&m).unwrap().flatten().next().map(|e| fs::read_to_string(e.path()).unwrap()).unwrap();
            assert_eq!(there, {
                let mut v = vec!["old".to_string(), first];
                v.sort();
                v
            }, "{kind:?}");
            assert_eq!(fs::read_to_string(m.join("t.txt")).unwrap(), "lower", "{kind:?}");
            assert_eq!(fs::read_to_string(m.join("T.txt")).unwrap(), "upper", "{kind:?}");
            fs::remove_dir_all(dst.join("m")).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn overwriting_a_folder_merges_it() {
        let base = base("merge");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(dst.join("f").join("sub")).unwrap();
        fs::write(src.join("same.txt"), "new").unwrap();
        fs::write(src.join("only_new.txt"), "n").unwrap();
        fs::write(src.join("sub").join("skip.txt"), "new").unwrap();
        fs::write(dst.join("f").join("same.txt"), "old").unwrap();
        fs::write(dst.join("f").join("only_old.txt"), "o").unwrap();
        fs::write(dst.join("f").join("sub").join("skip.txt"), "old").unwrap();
        let ctx = egui::Context::default();

        // Moved: the folder, then the clashes inside, one by one.
        let job = start(OpKind::Move, vec![src.clone()], Some(dst.clone()), ctx.clone());
        let first = answer(&job, Choice::Overwrite, false);
        assert!(first.src_dir && first.target_dir && first.more && !first.alone);
        let mut asked = Vec::new();
        let started = Instant::now();
        while job.progress.lock().unwrap().finished == false {
            assert!(started.elapsed() < std::time::Duration::from_secs(10), "job did not finish: asked about {asked:?}");
            if let Some(c) = job.clash() {
                job.answer(if c.target.ends_with("skip.txt") { Choice::Skip } else { Choice::Overwrite }, false);
                asked.push(c.target.file_name().unwrap().to_string_lossy().into_owned());
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        asked.sort();
        assert_eq!(asked, ["same.txt", "skip.txt", "sub"]);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        let f = dst.join("f");
        assert_eq!(fs::read_to_string(f.join("same.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(f.join("only_new.txt")).unwrap(), "n");
        assert_eq!(fs::read_to_string(f.join("only_old.txt")).unwrap(), "o");
        assert_eq!(fs::read_to_string(f.join("sub").join("skip.txt")).unwrap(), "old");
        // The skipped file stays where it was; the rest has moved.
        assert_eq!(fs::read_to_string(src.join("sub").join("skip.txt")).unwrap(), "new");
        assert!(!src.join("same.txt").exists() && !src.join("only_new.txt").exists());

        // Keeping both for all: no more questions.
        fs::write(src.join("only_new.txt"), "n2").unwrap();
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx);
        answer(&job, Choice::Overwrite, false);
        answer(&job, Choice::KeepBoth, true);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(fs::read_to_string(f.join("only_new (2).txt")).unwrap(), "n2");
        assert_eq!(fs::read_to_string(f.join("sub (2)").join("skip.txt")).unwrap(), "new");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_folder_merged_into_one_holding_it_is_not_written_into() {
        // The language held as the message is made and told.
        let _lock = crate::test_lock();
        let base = base("into_holder");
        let x = base.join("src");
        let item = x.join("f").join("f");
        let ctx = egui::Context::default();
        // Moved there spelled otherwise: the same.
        let upper = PathBuf::from(x.to_string_lossy().to_uppercase());
        for (kind, dest) in [(OpKind::Copy, x.clone()), (OpKind::Move, upper)] {
            fs::create_dir_all(item.join("f")).unwrap();
            fs::write(item.join("g.txt"), "outer").unwrap();
            fs::write(item.join("f").join("g.txt"), "inner").unwrap();
            fs::write(item.join("f").join("a.txt"), "a").unwrap();
            // `x\f\f` merged into `x\f`: its `f` would be merged into
            // `x\f\f`, itself. Not asked about.
            let job = start(kind, vec![item.clone()], Some(dest.clone()), ctx.clone());
            let asked = answer_each(&job, Choice::Overwrite);
            assert_eq!(asked, [dest.join("f")], "{kind:?}");
            let e = job.progress.lock().unwrap().errors.clone();
            assert_eq!(e, [format!("{}: {}", item.join("f").display(), tr("error.into_itself"))], "{kind:?}");
            assert!(job.items().iter().all(|i| i.state == ItemState::Failed), "{kind:?}");
            assert_eq!(fs::read_to_string(item.join("g.txt")).unwrap(), "outer", "{kind:?}: the item stays as it was");
            assert_eq!(fs::read_to_string(item.join("f").join("g.txt")).unwrap(), "inner", "{kind:?}");
            assert_eq!(fs::read_to_string(item.join("f").join("a.txt")).unwrap(), "a", "{kind:?}");
            assert!(!item.join("a.txt").exists(), "{kind:?}");
            assert_eq!(fs::read_to_string(x.join("f").join("g.txt")).unwrap(), "outer", "{kind:?}: the rest is copied");
            fs::remove_dir_all(x.join("f")).unwrap();
        }

        // Merged into folders holding it, not into itself: moved.
        let item = x.join("f").join("f").join("f");
        fs::create_dir_all(item.join("f")).unwrap();
        fs::write(item.join("f").join("h.txt"), "h").unwrap();
        let job = start(OpKind::Move, vec![item.clone()], Some(x.clone()), ctx.clone());
        assert_eq!(answer_each(&job, Choice::Overwrite), [x.join("f"), x.join("f").join("f")]);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(x.join("f").join("f").join("h.txt")).unwrap(), "h");
        assert!(!item.exists());
        fs::remove_dir_all(x.join("f")).unwrap();

        // Keeping both for all, answered before: kept both, beside the item.
        let item = x.join("f").join("f");
        fs::create_dir_all(item.join("f")).unwrap();
        fs::write(item.join("e.txt"), "e").unwrap();
        fs::write(item.join("f").join("g.txt"), "inner").unwrap();
        fs::write(x.join("f").join("e.txt"), "old").unwrap();
        let job = start(OpKind::Copy, vec![item.clone()], Some(x.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        assert_eq!(answer(&job, Choice::KeepBoth, true).target, x.join("f").join("e.txt"));
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(x.join("f").join("f (2)").join("g.txt")).unwrap(), "inner");
        assert_eq!(fs::read_dir(&item).unwrap().count(), 2, "the item stays as it was");
        fs::remove_dir_all(x.join("f")).unwrap();

        // A link there to a file in the item: the link is overwritten.
        fs::create_dir_all(&item).unwrap();
        fs::write(item.join("g.txt"), "outer").unwrap();
        fs::write(item.join("l.txt"), "new").unwrap();
        if std::os::windows::fs::symlink_file(item.join("g.txt"), x.join("f").join("l.txt")).is_ok() {
            let job = start(OpKind::Copy, vec![item.clone()], Some(x.clone()), ctx);
            assert_eq!(answer_each(&job, Choice::Overwrite), [x.join("f"), x.join("f").join("l.txt")]);
            assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
            assert!(!fs::symlink_metadata(x.join("f").join("l.txt")).unwrap().file_type().is_symlink());
            assert_eq!(fs::read_to_string(x.join("f").join("l.txt")).unwrap(), "new");
            assert_eq!(fs::read_to_string(item.join("g.txt")).unwrap(), "outer");
        }
        fs::remove_dir_all(&base).unwrap();
    }

    /// `path` by its short (8.3) name, if it has one.
    fn short_name(path: &Path) -> Option<PathBuf> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Storage::FileSystem::GetShortPathNameW;
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
        let mut buf = vec![0u16; 1024];
        let n = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let short = PathBuf::from(String::from_utf16_lossy(&buf[..n]));
        (n > 0 && n < buf.len() && short.file_name() != path.file_name()).then_some(short)
    }

    #[test]
    fn a_folder_given_by_its_short_name_is_not_copied_into_itself() {
        // The language held as the message is made and told.
        let _lock = crate::test_lock();
        let base = base("short");
        let x = base.join("src");
        let long = "Long folder name";
        let item = x.join(long).join(long);
        fs::create_dir_all(item.join(long)).unwrap();
        fs::write(item.join("g.txt"), "outer").unwrap();
        fs::write(item.join(long).join("g.txt"), "inner").unwrap();
        // Short names may be off on the drive.
        let Some(short) = short_name(&item) else {
            fs::remove_dir_all(&base).unwrap();
            return;
        };
        let ctx = egui::Context::default();

        // Into a folder in it.
        let job = start(OpKind::Copy, vec![short.clone()], Some(item.join(long)), ctx.clone());
        wait(&job);
        let e = job.progress.lock().unwrap().errors.clone();
        assert_eq!(e, [format!("{}: {}", short.display(), tr("error.into_itself"))]);
        assert_eq!(fs::read_dir(item.join(long)).unwrap().count(), 1);

        // Merged into the folder holding it: not into itself.
        let job = start(OpKind::Copy, vec![short.clone()], Some(x.clone()), ctx);
        assert_eq!(answer_each(&job, Choice::Overwrite).len(), 1);
        let e = job.progress.lock().unwrap().errors.clone();
        assert_eq!(e, [format!("{}: {}", short.join(long).display(), tr("error.into_itself"))]);
        assert_eq!(fs::read_to_string(item.join("g.txt")).unwrap(), "outer", "the item stays as it was");
        assert_eq!(fs::read_to_string(x.join(long).join("g.txt")).unwrap(), "outer");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_comes_into_a_moved_folder_while_it_is_copied_stays() {
        let base = base("grown");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        let ctx = egui::Context::default();
        let errors = |job: &Job| job.progress.lock().unwrap().errors.clone();

        // Merged into a folder there: copied item by item. A file comes into
        // a folder already copied while the job asks about the next one.
        fs::create_dir_all(src.join("a")).unwrap();
        fs::create_dir_all(src.join("b")).unwrap();
        fs::create_dir_all(dst.join("f").join("b")).unwrap();
        fs::write(src.join("a").join("old.txt"), "a").unwrap();
        fs::write(src.join("b").join("c.txt"), "new").unwrap();
        fs::write(dst.join("f").join("b").join("c.txt"), "old").unwrap();
        let job = start(OpKind::Move, vec![src.clone()], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        let c = next_clash(&job);
        assert_eq!(c.target, dst.join("f").join("b"));
        fs::write(src.join("a").join("new.txt"), "n").unwrap();
        job.answer(Choice::Overwrite, false);
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert_eq!(fs::read_to_string(src.join("a").join("new.txt")).unwrap(), "n", "what came in stays");
        assert!(!dst.join("f").join("a").join("new.txt").exists());
        assert!(!src.join("a").join("old.txt").exists() && !src.join("b").exists(), "what was copied goes");
        assert_eq!(fs::read_to_string(dst.join("f").join("a").join("old.txt")).unwrap(), "a");
        assert_eq!(fs::read_to_string(dst.join("f").join("b").join("c.txt")).unwrap(), "new");
        let e = errors(&job);
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].starts_with(&src.join("a").display().to_string()), "{e:?}");
        assert!(job.items().iter().all(|i| i.state == ItemState::Failed));
        fs::remove_dir_all(&src).unwrap();

        // Moved to another drive: the same, while a big file is copied.
        if let Some(other) = other_drive().map(|o| o.with_file_name(format!("filer_ops_drive_grown_{}", std::process::id()))) {
            let _ = fs::remove_dir_all(&other);
            fs::create_dir_all(&other).unwrap();
            fs::create_dir_all(src.join("a")).unwrap();
            fs::write(src.join("a").join("old.txt"), "a").unwrap();
            fs::write(src.join("big.bin"), vec![1u8; 1 << 20]).unwrap();
            hold(&src.join("big.bin"), true);
            let job = start(OpKind::Move, vec![src.clone()], Some(other.clone()), ctx);
            reach(&job, "big.bin");
            fs::write(src.join("a").join("new.txt"), "n").unwrap();
            hold(&src.join("big.bin"), false);
            wait(&job);
            assert_eq!(fs::read_to_string(src.join("a").join("new.txt")).unwrap(), "n", "what came in stays");
            assert!(!src.join("a").join("old.txt").exists() && !src.join("big.bin").exists(), "what was copied goes");
            assert_eq!(fs::metadata(other.join("f").join("big.bin")).unwrap().len(), 1 << 20);
            let e = errors(&job);
            assert_eq!(e.len(), 1, "{e:?}");
            assert!(e[0].starts_with(&src.join("a").display().to_string()), "{e:?}");
            fs::remove_dir_all(&other).unwrap();
        }
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_empty_folder_of_a_moved_one_that_cannot_go_is_an_error() {
        let base = base("held_empty");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        fs::create_dir_all(src.join("e")).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::create_dir(dst.join("f")).unwrap();
        // Held open, not to be deleted (as a folder some program is in).
        let held = OpenOptions::new().read(true).share_mode(0x1 | 0x2).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(src.join("e")).unwrap();

        let job = start(OpKind::Move, vec![src.clone()], Some(dst.clone()), egui::Context::default());
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        let e = job.progress.lock().unwrap().errors.clone();
        assert_eq!(e.len(), 1, "{e:?}");
        assert!(e[0].starts_with(&src.join("e").display().to_string()), "{e:?}");
        assert!(src.join("e").exists() && !src.join("a.txt").exists());
        assert!(dst.join("f").join("e").exists() && dst.join("f").join("a.txt").exists());
        drop(held);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn copy_and_move_tree() {
        let base = std::env::temp_dir().join(format!("filer_ops_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("src");
        let dst = base.join("dst");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::create_dir_all(&dst).unwrap();
        fs::write(src.join("sub").join("日本語.txt"), "こんにちは").unwrap();
        fs::write(src.join("a.bin"), vec![7u8; 3 * 1024 * 1024]).unwrap();

        let ctx = egui::Context::default();
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx.clone());
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(
            fs::read_to_string(dst.join("src").join("sub").join("日本語.txt")).unwrap(),
            "こんにちは"
        );
        assert_eq!(fs::metadata(dst.join("src").join("a.bin")).unwrap().len(), 3 * 1024 * 1024);

        // Copying again asks; keeping both creates "src (2)".
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::KeepBoth, false);
        wait(&job);
        assert!(dst.join("src (2)").join("a.bin").exists());

        // Copying a folder into itself is refused.
        let job = start(OpKind::Copy, vec![src.clone()], Some(src.join("sub")), ctx.clone());
        wait(&job);
        assert_eq!(job.progress.lock().unwrap().errors.len(), 1);

        let job = start(OpKind::Move, vec![src.join("a.bin")], Some(dst.clone()), ctx);
        wait(&job);
        assert!(!src.join("a.bin").exists());
        assert!(dst.join("a.bin").exists());

        fs::remove_dir_all(&base).unwrap();
    }

    fn set_attributes(path: &Path, attributes: u32) {
        assert_ne!(unsafe { SetFileAttributesW(fsutil::verbatim_wide(path).as_ptr(), attributes) }, 0);
    }

    fn attributes(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().file_attributes() & 0x7
    }

    /// A folder with its own icon (read-only, `desktop.ini` hidden and
    /// system) holding a downloaded file (`Zone.Identifier`), all made long
    /// ago.
    fn make_marked(f: &Path) -> std::time::SystemTime {
        fs::create_dir_all(f).unwrap();
        fs::write(f.join("desktop.ini"), "[.ShellClassInfo]").unwrap();
        fs::write(f.join("a.txt"), "a").unwrap();
        fs::write(f.join("a.txt:Zone.Identifier"), "[ZoneTransfer]\r\nZoneId=3").unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        for p in [f.join("a.txt"), f.join("desktop.ini"), f.to_path_buf()] {
            let h = OpenOptions::new().access_mode(FILE_WRITE_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&p).unwrap();
            h.set_times(fs::FileTimes::new().set_created(old).set_modified(old)).unwrap();
        }
        set_attributes(&f.join("desktop.ini"), 0x2 | 0x4);
        set_attributes(f, 0x1);
        old
    }

    fn assert_marked(f: &Path, old: std::time::SystemTime) {
        assert_eq!(attributes(f), 0x1, "the folder stays read-only");
        assert_eq!(attributes(&f.join("desktop.ini")), 0x2 | 0x4, "desktop.ini stays hidden and system");
        assert_eq!(fs::read_to_string(f.join("a.txt:Zone.Identifier")).unwrap(), "[ZoneTransfer]\r\nZoneId=3");
        for p in [f.join("a.txt"), f.join("desktop.ini"), f.to_path_buf()] {
            let md = fs::metadata(&p).unwrap();
            assert_eq!(md.created().unwrap(), old, "{}", p.display());
            assert_eq!(md.modified().unwrap(), old, "{}", p.display());
        }
    }

    fn unmark(f: &Path) {
        if f.exists() {
            set_attributes(f, 0x80);
            set_attributes(&f.join("desktop.ini"), 0x80);
        }
    }

    /// A folder on another drive than the temporary folder, if there is one
    /// (the build's).
    fn other_drive() -> Option<PathBuf> {
        let exe = std::env::current_exe().ok()?;
        let drive = |p: &Path| p.components().next().map(|c| c.as_os_str().to_ascii_uppercase());
        (drive(&exe) != drive(&std::env::temp_dir())).then(|| exe.parent().unwrap().join(format!("filer_ops_drive_{}", std::process::id())))
    }

    #[test]
    fn copies_keep_attributes_times_and_streams() {
        let base = base("marked");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        let old = make_marked(&src);
        let ctx = egui::Context::default();

        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx.clone());
        wait(&job);
        {
            let p = job.progress.lock().unwrap();
            assert!(p.errors.is_empty(), "{:?}", p.errors);
            assert_eq!(p.done_bytes, p.total_bytes);
        }
        assert_marked(&dst.join("f"), old);
        assert_marked(&src, old);

        // A file of the name deleted just before: Windows gives what is
        // made or renamed under it that file's creation time (file name
        // tunneling). Over a file there, the same.
        let a = dst.join("a.txt");
        for over in [false, true] {
            fs::write(&a, "there before").unwrap();
            if !over {
                fs::remove_file(&a).unwrap();
            }
            let job = start(OpKind::Copy, vec![src.join("a.txt")], Some(dst.clone()), ctx.clone());
            if over {
                answer(&job, Choice::Overwrite, false);
            }
            wait(&job);
            let errors = job.progress.lock().unwrap().errors.clone();
            assert!(errors.is_empty(), "{errors:?}");
            let md = fs::metadata(&a).unwrap();
            assert_eq!(md.created().unwrap(), old, "over: {over}");
            assert_eq!(md.modified().unwrap(), old, "over: {over}");
            assert_eq!(fs::read_to_string(dst.join("a.txt:Zone.Identifier")).unwrap(), "[ZoneTransfer]\r\nZoneId=3", "over: {over}");
            assert_eq!(names_in(&dst), ["a.txt", "f"], "over: {over}");
        }

        // Moved to another drive: copied, then the source removed.
        if let Some(other) = other_drive() {
            let _ = fs::remove_dir_all(&other);
            fs::create_dir_all(&other).unwrap();
            let job = start(OpKind::Move, vec![src.clone()], Some(other.clone()), ctx);
            wait(&job);
            let errors = job.progress.lock().unwrap().errors.clone();
            assert!(errors.is_empty(), "{errors:?}");
            assert!(!src.exists());
            assert_marked(&other.join("f"), old);
            unmark(&other.join("f"));
            fs::remove_dir_all(&other).unwrap();
        }
        unmark(&src);
        unmark(&dst.join("f"));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_move_that_cannot_rename_leaves_the_source_whole() {
        let base = base("locked");
        let (src, dst) = (base.join("src").join("f"), base.join("dst"));
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), "a").unwrap();
        fs::write(src.join("locked.txt"), "l").unwrap();
        let locked = OpenOptions::new().read(true).share_mode(0).open(src.join("locked.txt")).unwrap();

        let job = start(OpKind::Move, vec![src.clone()], Some(dst.clone()), egui::Context::default());
        wait(&job);
        assert_eq!(job.progress.lock().unwrap().errors.len(), 1);
        assert_eq!(fs::read_to_string(src.join("a.txt")).unwrap(), "a", "nothing of the source goes");
        assert!(!dst.join("f").exists(), "nothing is copied");
        drop(locked);
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_taken_while_moving_is_not_replaced() {
        let base = base("taken");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let ctx = egui::Context::default();
        let appear = |s: &Path, at: &Path| TEST_APPEAR.lock().unwrap().push((s.to_path_buf(), at.to_path_buf(), false));
        let made = |p: &Path| fs::read_to_string(p).unwrap() == "made meanwhile";

        // Free when looked at, taken before it is moved: asked about.
        fs::write(src.join("a.txt"), "a").unwrap();
        appear(&src.join("a.txt"), &dst.join("a.txt"));
        let job = start(OpKind::Move, vec![src.join("a.txt")], Some(dst.clone()), ctx.clone());
        assert_eq!(answer(&job, Choice::KeepBoth, false).target, dst.join("a.txt"));
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert!(made(&dst.join("a.txt")));
        assert_eq!(fs::read_to_string(dst.join("a (2).txt")).unwrap(), "a");
        assert!(!src.join("a.txt").exists());

        // Skipped then: the source stays.
        fs::write(src.join("c.txt"), "c").unwrap();
        appear(&src.join("c.txt"), &dst.join("c.txt"));
        let job = start(OpKind::Move, vec![src.join("c.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Skip, false);
        wait(&job);
        assert!(made(&dst.join("c.txt")));
        assert_eq!(fs::read_to_string(src.join("c.txt")).unwrap(), "c");
        assert_eq!(job.progress.lock().unwrap().skipped, 1);

        // Kept both, the other name taken meanwhile: another, not asked.
        fs::write(src.join("b.txt"), "b").unwrap();
        fs::write(dst.join("b.txt"), "old").unwrap();
        appear(&src.join("b.txt"), &dst.join("b (2).txt"));
        let job = start(OpKind::Move, vec![src.join("b.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::KeepBoth, false);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(dst.join("b.txt")).unwrap(), "old");
        assert!(made(&dst.join("b (2).txt")));
        assert_eq!(fs::read_to_string(dst.join("b (3).txt")).unwrap(), "b");

        // A folder, a file of its name made meanwhile.
        fs::create_dir(src.join("d")).unwrap();
        fs::write(src.join("d").join("x.txt"), "x").unwrap();
        appear(&src.join("d"), &dst.join("d"));
        let job = start(OpKind::Move, vec![src.join("d")], Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::KeepBoth, false);
        assert!(c.src_dir && !c.target_dir);
        wait(&job);
        assert!(made(&dst.join("d")));
        assert_eq!(fs::read_to_string(dst.join("d (2)").join("x.txt")).unwrap(), "x");
        assert!(!src.join("d").exists());

        // Answered for all before: the same answer, not asked again.
        fs::write(src.join("e.txt"), "e").unwrap();
        fs::write(src.join("f.txt"), "f").unwrap();
        fs::write(dst.join("e.txt"), "old").unwrap();
        appear(&src.join("f.txt"), &dst.join("f.txt"));
        let job = start(OpKind::Move, vec![src.join("e.txt"), src.join("f.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::KeepBoth, true);
        wait(&job);
        assert!(job.clash().is_none());
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(dst.join("e (2).txt")).unwrap(), "e");
        assert!(made(&dst.join("f.txt")));
        assert_eq!(fs::read_to_string(dst.join("f (2).txt")).unwrap(), "f");

        // Overwritten when asked again: a file replaced, a folder merged.
        fs::write(src.join("g.txt"), "g").unwrap();
        appear(&src.join("g.txt"), &dst.join("g.txt"));
        let job = start(OpKind::Move, vec![src.join("g.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::Overwrite, false);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(dst.join("g.txt")).unwrap(), "g");
        assert!(!src.join("g.txt").exists());
        fs::create_dir(src.join("h")).unwrap();
        fs::write(src.join("h").join("x.txt"), "x").unwrap();
        TEST_APPEAR.lock().unwrap().push((src.join("h"), dst.join("h"), true));
        let job = start(OpKind::Move, vec![src.join("h")], Some(dst.clone()), ctx.clone());
        let c = answer(&job, Choice::Overwrite, false);
        assert!(c.src_dir && c.target_dir);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(fs::read_to_string(dst.join("h").join("x.txt")).unwrap(), "x");
        assert!(made(&dst.join("h").join("y.txt")));
        assert!(!src.join("h").exists());

        // Taken three times in a row: an error, the source stays.
        fs::write(src.join("k.txt"), "k").unwrap();
        fs::write(dst.join("k.txt"), "old").unwrap();
        for n in 2..=4 {
            appear(&src.join("k.txt"), &dst.join(format!("k ({n}).txt")));
        }
        let job = start(OpKind::Move, vec![src.join("k.txt")], Some(dst.clone()), ctx.clone());
        answer(&job, Choice::KeepBoth, false);
        wait(&job);
        assert_eq!(job.progress.lock().unwrap().errors.len(), 1);
        assert_eq!(fs::read_to_string(src.join("k.txt")).unwrap(), "k");
        assert_eq!(fs::read_to_string(dst.join("k.txt")).unwrap(), "old");
        assert!((2..=4).all(|n| made(&dst.join(format!("k ({n}).txt")))));
        assert!(!dst.join("k (5).txt").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn long_paths_are_copied() {
        let base = base("long");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let mut deep = src.join("f");
        for c in ["a", "b", "c"] {
            deep = deep.join(c.repeat(100));
        }
        fs::create_dir_all(&deep).unwrap();
        fs::write(deep.join("x.txt"), "x").unwrap();
        assert!(deep.join("x.txt").as_os_str().len() > 300);

        let job = start(OpKind::Copy, vec![src.join("f")], Some(dst.clone()), egui::Context::default());
        wait(&job);
        let errors = job.progress.lock().unwrap().errors.clone();
        assert!(errors.is_empty(), "{errors:?}");
        let copied = dst.join(deep.strip_prefix(&src).unwrap()).join("x.txt");
        assert_eq!(fs::read_to_string(copied).unwrap(), "x");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn deleting_a_junction_removes_only_the_link() {
        let base = base("junction");
        let (src, dst) = (base.join("src"), base.join("dst"));
        fs::write(dst.join("kept.txt"), "k").unwrap();
        crate::fsutil::make_junction(&src.join("j"), &dst);
        assert_eq!(entry_of(&fs::symlink_metadata(src.join("j")).unwrap()), Entry::FolderLink);
        // In a folder deleted too, the junction goes but not what it leads to.
        fs::create_dir(src.join("f")).unwrap();
        crate::fsutil::make_junction(&src.join("f").join("j"), &dst);

        let job = start(OpKind::Delete, vec![src.join("j"), src.join("f")], None, egui::Context::default());
        wait(&job);
        let errors = job.progress.lock().unwrap().errors.clone();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(fs::symlink_metadata(src.join("j")).is_err());
        assert!(fs::symlink_metadata(src.join("f")).is_err());
        assert_eq!(fs::read_to_string(dst.join("kept.txt")).unwrap(), "k", "what the junction leads to stays");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn read_only_folders_and_files_are_deleted() {
        let base = base("readonly");
        let f = base.join("src").join("f");
        make_marked(&f);
        fs::write(f.join("r.txt"), "r").unwrap();
        set_attributes(&f.join("r.txt"), 0x1);
        fs::write(base.join("src").join("r.txt"), "r").unwrap();
        set_attributes(&base.join("src").join("r.txt"), 0x1);

        let job = start(OpKind::Delete, vec![f.clone(), base.join("src").join("r.txt")], None, egui::Context::default());
        wait(&job);
        let errors = job.progress.lock().unwrap().errors.clone();
        assert!(errors.is_empty(), "{errors:?}");
        assert!(!f.exists() && !base.join("src").join("r.txt").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_ending_in_a_dot_or_a_space_is_that_item() {
        // `x.` beside `x` (as WSL, or a zip from elsewhere, makes them; made
        // and read here whole): copied, moved and deleted as itself, never
        // as `x`, which Win32 would take it for (#583).
        let base = base("dot_names");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let at = |p: &Path| fsutil::verbatim(p).into_owned();
        let make = |p: &Path, folder: bool, text: &str| {
            if folder {
                fs::create_dir(at(p)).unwrap();
                fs::write(at(&p.join("in.txt")), text).unwrap();
            } else {
                fs::write(at(p), text).unwrap();
            }
        };
        let read = |p: &Path| fs::read_to_string(at(p)).ok();
        for (name, folder) in [("x", true), ("x.", true), ("f.txt", false), ("f.txt.", false), ("s", false), ("s ", false), ("d", true), ("d.", true)] {
            make(&src.join(name), folder, name);
        }
        make(&dst.join("x"), true, "old x");
        make(&dst.join("f.txt"), false, "old f.txt");
        let ctx = egui::Context::default();

        // Copied: not asked about `x` and `f.txt` there, which stay.
        let chosen = vec![src.join("x."), src.join("f.txt."), src.join("s "), src.join("d.").join("in.txt")];
        let job = start(OpKind::Copy, chosen, Some(dst.clone()), ctx.clone());
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(names_in(&dst), ["f.txt", "f.txt.", "in.txt", "s ", "x", "x."]);
        assert_eq!(read(&dst.join("x.").join("in.txt")).as_deref(), Some("x."));
        assert_eq!(read(&dst.join("x").join("in.txt")).as_deref(), Some("old x"));
        assert_eq!(read(&dst.join("f.txt.")).as_deref(), Some("f.txt."));
        assert_eq!(read(&dst.join("f.txt")).as_deref(), Some("old f.txt"));
        assert_eq!(read(&dst.join("s ")).as_deref(), Some("s "));
        assert_eq!(read(&dst.join("in.txt")).as_deref(), Some("d."));

        // Copied over: the file written aside and put under its name, the
        // folder merged into, `x` and `f.txt` left as they were.
        fs::write(at(&src.join("f.txt.")), "new f.txt.").unwrap();
        fs::write(at(&src.join("x.").join("in.txt")), "new x.").unwrap();
        let job = start(OpKind::Copy, vec![src.join("x."), src.join("f.txt.")], Some(dst.clone()), ctx.clone());
        assert_eq!(answer(&job, Choice::Overwrite, true).target, dst.join("x."));
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(read(&dst.join("x.").join("in.txt")).as_deref(), Some("new x."));
        assert_eq!(read(&dst.join("f.txt.")).as_deref(), Some("new f.txt."));
        assert_eq!(read(&dst.join("x").join("in.txt")).as_deref(), Some("old x"));
        assert_eq!(read(&dst.join("f.txt")).as_deref(), Some("old f.txt"));

        // Moved (renamed, on the same drive): `x` and `f.txt` stay.
        fs::create_dir(dst.join("m")).unwrap();
        let job = start(OpKind::Move, vec![src.join("x."), src.join("f.txt.")], Some(dst.join("m")), ctx.clone());
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(names_in(&dst.join("m")), ["f.txt.", "x."]);
        assert_eq!(names_in(&src), ["d", "d.", "f.txt", "s", "s ", "x"]);
        assert_eq!(read(&src.join("x").join("in.txt")).as_deref(), Some("x"));

        // Deleted: `x`, `f.txt`, `s` and `d\in.txt` stay.
        let job = start(OpKind::Delete, vec![dst.join("x."), dst.join("f.txt."), src.join("s "), src.join("d.").join("in.txt")], None, ctx);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty(), "{:?}", job.progress.lock().unwrap().errors);
        assert_eq!(names_in(&dst), ["f.txt", "in.txt", "m", "s ", "x"]);
        assert_eq!(names_in(&src), ["d", "d.", "f.txt", "s", "x"]);
        assert_eq!(read(&src.join("d").join("in.txt")).as_deref(), Some("d"));
        assert_eq!(names_in(&at(&src.join("d."))), Vec::<String>::new());
        assert_eq!(read(&src.join("s")).as_deref(), Some("s"));
        fs::remove_dir_all(at(&base)).unwrap();
    }

    /// The item numbers of a job's busy entries, in order.
    fn item_numbers(job: &Job) -> Vec<usize> {
        job.progress.lock().unwrap().busy.iter().map(|b| b.item).collect()
    }

    #[test]
    fn each_item_of_a_job_has_its_own_number() {
        let base = base("item_numbers");
        let (src, dst) = (base.join("src"), base.join("dst"));
        for n in ["a.txt", "b.txt", "c.txt"] {
            fs::write(src.join(n), n).unwrap();
        }
        fs::create_dir(src.join("d")).unwrap();
        fs::write(src.join("d").join("e.txt"), "e").unwrap();
        let sources: Vec<PathBuf> = ["a.txt", "b.txt", "d"].iter().map(|n| src.join(n)).collect();

        // A source and its target share one.
        let job = start(OpKind::Copy, sources.clone(), Some(dst.clone()), egui::Context::default());
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(item_numbers(&job), vec![0, 0, 1, 1, 2, 2]);
        let items = job.items();
        assert_eq!(items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), sources);
        assert!(items.iter().all(|i| i.state == ItemState::Done && i.fraction == 1.0));

        // Deleted, one each; a source not there is an error, the rest go.
        let gone = src.join("gone.txt");
        let job = start(OpKind::Delete, vec![src.join("c.txt"), gone.clone(), dst.join("d")], None, egui::Context::default());
        wait(&job);
        assert_eq!(item_numbers(&job), vec![0, 1, 2]);
        let p = job.progress.lock().unwrap();
        assert_eq!((p.total_items, p.done_items), (3, 3));
        assert_eq!(p.errors.len(), 1);
        assert!(p.errors[0].starts_with(&gone.display().to_string()), "{:?}", p.errors);
        drop(p);
        assert!(job.items().iter().all(|i| i.state == ItemState::Done));
        assert!(!src.join("c.txt").exists() && !dst.join("d").exists());
        assert!(dst.join("a.txt").exists() && dst.join("b.txt").exists());
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn what_is_not_there_is_not_trashed() {
        let base = base("trash_gone");
        let gone = base.join("src").join("gone.txt");
        let job = start(OpKind::Trash, vec![gone.clone()], None, egui::Context::default());
        wait(&job);
        assert_eq!(item_numbers(&job), vec![0]);
        let p = job.progress.lock().unwrap();
        assert_eq!((p.total_items, p.done_items), (1, 1));
        assert!(p.not_trashed.is_empty(), "not there: not offered to delete for good");
        assert_eq!(p.errors.len(), 1);
        assert!(p.errors[0].starts_with(&gone.display().to_string()), "{:?}", p.errors);
        drop(p);
        assert!(job.items().iter().all(|i| i.state == ItemState::Done));
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn a_name_the_shell_takes_for_another_is_not_trashed() {
        // Given `x.`, the shell puts `x` in the Recycle Bin (#583): not given
        // it, it is offered to be deleted for good instead, `x` left.
        let base = base("trash_dot");
        let src = base.join("src");
        for name in ["x", "x."] {
            fs::create_dir(fsutil::verbatim(&src.join(name))).unwrap();
        }
        let ctx = egui::Context::default();
        let gone = src.join("gone.");
        let job = start(OpKind::Trash, vec![src.join("x."), gone.clone()], None, ctx.clone());
        wait(&job);
        let p = job.progress.lock().unwrap();
        assert_eq!(p.not_trashed, [(src.join("x."), "0x8007007B".to_string())]);
        assert_eq!(p.errors.len(), 1, "not there: not offered to delete for good");
        assert!(p.errors[0].starts_with(&gone.display().to_string()), "{:?}", p.errors);
        drop(p);
        assert_eq!(names_in(&src), ["x", "x."]);
        // Deleted for good, as then asked: itself.
        let job = start(OpKind::Delete, vec![src.join("x.")], None, ctx);
        wait(&job);
        assert!(job.progress.lock().unwrap().errors.is_empty());
        assert_eq!(names_in(&src), ["x"]);
        fs::remove_dir_all(fsutil::verbatim(&base)).unwrap();
    }

    #[test]
    fn items_named_as_devices_are_copied_moved_and_deleted_themselves() {
        // Win32 takes the last `nul` of a path for the device NUL (Windows
        // 11; older Windows `CON` and `CON.txt` too, #608). A job hands each
        // path whole (#583): each item is itself.
        let base = base("device_names");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let at = |p: PathBuf| fsutil::verbatim(&p).into_owned();
        for d in ["CON", r"d\nul"] {
            fs::create_dir_all(at(src.join(d))).unwrap();
        }
        for (f, text) in [("nul", "nul file"), ("CON.txt", "CON.txt"), ("nul.tar.gz", "gz"), (r"CON\in.txt", "in CON"), (r"d\nul\in.txt", "in nul")] {
            fs::write(at(src.join(f)), text).unwrap();
        }
        let read = |p: PathBuf| fs::read_to_string(at(p)).ok();
        let ctx = egui::Context::default();
        let done = |job: &Job| {
            wait(job);
            let errors = job.progress.lock().unwrap().errors.clone();
            assert!(errors.is_empty(), "{errors:?}");
        };
        done(&start(OpKind::Copy, vec![src.join("CON"), src.join("nul"), src.join("CON.txt"), src.join("d")], Some(dst.clone()), ctx.clone()));
        assert_eq!(names_in(&dst), ["CON", "CON.txt", "d", "nul"]);
        assert_eq!(
            [read(dst.join("nul")), read(dst.join(r"CON\in.txt")), read(dst.join("CON.txt")), read(dst.join(r"d\nul\in.txt"))],
            [Some("nul file".into()), Some("in CON".into()), Some("CON.txt".into()), Some("in nul".into())]
        );
        // Moved, within the volume (renamed).
        for m in ["m1", "m2"] {
            fs::create_dir(dst.join(m)).unwrap();
        }
        done(&start(OpKind::Move, vec![src.join("nul"), src.join("nul.tar.gz")], Some(dst.join("m1")), ctx.clone()));
        done(&start(OpKind::Move, vec![src.join("d").join("nul")], Some(dst.join("m2")), ctx.clone()));
        assert_eq!(names_in(&src), ["CON", "CON.txt", "d"]);
        assert_eq!(names_in(&src.join("d")), Vec::<String>::new());
        assert_eq!([read(dst.join(r"m1\nul")), read(dst.join(r"m1\nul.tar.gz")), read(dst.join(r"m2\nul\in.txt"))], [Some("nul file".into()), Some("gz".into()), Some("in nul".into())]);
        // Deleted for good.
        done(&start(OpKind::Delete, vec![dst.join("nul"), dst.join("CON"), dst.join(r"d\nul")], None, ctx.clone()));
        assert_eq!(names_in(&dst), ["CON.txt", "d", "m1", "m2"]);
        assert_eq!(names_in(&dst.join("d")), Vec::<String>::new());
        // Not put in the Recycle Bin, which takes no item by a device's name
        // alone (the shell fails with ERROR_BAD_DEVICE): offered to be
        // deleted for good instead, as one ending in a dot is.
        let job = start(OpKind::Trash, vec![src.join("CON"), dst.join(r"m1\nul"), dst.join(r"m2\nul\in.txt")], None, ctx);
        wait(&job);
        let p = job.progress.lock().unwrap();
        let refused = |p: PathBuf| (p, "0x8007007B".to_string());
        assert_eq!(p.not_trashed, [refused(src.join("CON")), refused(dst.join(r"m1\nul")), refused(dst.join(r"m2\nul\in.txt"))]);
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        drop(p);
        assert_eq!([read(src.join(r"CON\in.txt")), read(dst.join(r"m1\nul")), read(dst.join(r"m2\nul\in.txt"))], [Some("in CON".into()), Some("nul file".into()), Some("in nul".into())]);
        fs::remove_dir_all(fsutil::verbatim(&base)).unwrap();
    }

    #[test]
    fn cancelling_while_asked_changes_nothing() {
        let base = base("cancel_asked");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let ctx = egui::Context::default();

        // Asked about an item chosen: nothing is copied, nothing listed.
        fs::write(src.join("a.txt"), "new").unwrap();
        fs::write(src.join("b.txt"), "b").unwrap();
        fs::write(dst.join("a.txt"), "old").unwrap();
        let job = start(OpKind::Copy, vec![src.join("a.txt"), src.join("b.txt")], Some(dst.clone()), ctx.clone());
        next_clash(&job);
        job.cancel.store(true, Ordering::Relaxed);
        wait(&job);
        assert!(job.clash().is_none());
        assert!(job.items().is_empty());
        let p = job.progress.lock().unwrap();
        assert_eq!((p.done_items, p.skipped), (0, 0));
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        drop(p);
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "old");
        assert!(!dst.join("b.txt").exists());

        // Asked inside a folder merged into: what is there stays, the
        // source too.
        let (f, g) = (src.join("f"), dst.join("f"));
        fs::create_dir(&f).unwrap();
        fs::create_dir(&g).unwrap();
        fs::write(f.join("a.txt"), "new").unwrap();
        fs::write(f.join("b.txt"), "b").unwrap();
        fs::write(g.join("a.txt"), "old").unwrap();
        let job = start(OpKind::Move, vec![f.clone()], Some(dst.clone()), ctx);
        answer(&job, Choice::Overwrite, false);
        let c = next_clash(&job);
        assert_eq!(c.target, g.join("a.txt"));
        job.cancel.store(true, Ordering::Relaxed);
        wait(&job);
        assert!(job.clash().is_none());
        let items = job.items();
        assert_eq!(items.iter().map(|i| i.path.clone()).collect::<Vec<_>>(), vec![f.clone()]);
        assert!(items.iter().all(|i| i.state == ItemState::Done));
        let p = job.progress.lock().unwrap();
        assert_eq!((p.done_items, p.skipped), (1, 0), "only the folder merged into");
        assert!(p.errors.is_empty(), "{:?}", p.errors);
        drop(p);
        assert_eq!(fs::read_to_string(g.join("a.txt")).unwrap(), "old");
        assert!(!g.join("b.txt").exists());
        assert_eq!(fs::read_to_string(f.join("a.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(f.join("b.txt")).unwrap(), "b");
        fs::remove_dir_all(&base).unwrap();
    }

    #[test]
    fn an_item_called_off_while_waiting_is_not_removed() {
        let progress = Arc::new(Mutex::new(Progress::default()));
        let cancel = Arc::new(AtomicBool::new(false));
        let mut worker = Worker {
            progress: progress.clone(),
            cancel: cancel.clone(),
            ctx: egui::Context::default(),
            last_repaint: Instant::now(),
            current: Vec::new(),
            policy: None,
            merge_policy: None,
            kept: Vec::new(),
            copied_from: None,
            copied_to: None,
            items: 0,
            called_off_seen: 0,
            records: None,
            asks: PathAsks::of_any(std::iter::empty()),
            held: Vec::new(),
        };
        let job = Job { id: 0, kind: OpKind::Delete, count: 3, progress, cancel };
        let sources: Vec<PathBuf> = ["a", "b", "c"].iter().map(PathBuf::from).collect();
        // The second is called off while the first is being removed.
        let mut removed = Vec::new();
        worker.remove_each(&sources, |_, s| {
            if removed.is_empty() {
                assert!(job.cancel_item(&sources[1]));
            }
            removed.push(s.to_path_buf());
        });
        assert_eq!(removed, [sources[0].clone(), sources[2].clone()]);
        let states: Vec<ItemState> = job.items().iter().map(|i| i.state).collect();
        assert_eq!(states, [ItemState::Done, ItemState::Cancelled, ItemState::Done]);
        let p = job.progress.lock().unwrap();
        assert_eq!((p.total_items, p.done_items), (3, 3));
        assert!(p.busy.iter().all(|b| !b.active));
    }

    #[test]
    fn read_only_files_are_overwritten() {
        let base = base("overwrite_readonly");
        let (src, dst) = (base.join("src"), base.join("dst"));
        let (a, b) = (src.join("a.txt"), dst.join("a.txt"));
        let ctx = egui::Context::default();
        let overwrite = |kind: OpKind| {
            let job = start(kind, vec![a.clone()], Some(dst.clone()), ctx.clone());
            answer(&job, Choice::Overwrite, false);
            wait(&job);
            let errors = job.progress.lock().unwrap().errors.clone();
            errors
        };

        // Copied over a read-only file: it takes the source's attributes.
        fs::write(&a, "new").unwrap();
        fs::write(&b, "old").unwrap();
        set_attributes(&b, 0x1);
        assert!(overwrite(OpKind::Copy).is_empty());
        assert_eq!(fs::read_to_string(&b).unwrap(), "new");
        assert_eq!(attributes(&b), 0x0);
        fs::write(&a, "read-only").unwrap();
        set_attributes(&a, 0x1);
        set_attributes(&b, 0x1);
        assert!(overwrite(OpKind::Copy).is_empty());
        assert_eq!(fs::read_to_string(&b).unwrap(), "read-only");
        assert_eq!(attributes(&b), 0x1, "a read-only source makes a read-only copy");
        assert_eq!(fs::read_dir(&dst).unwrap().count(), 1, "nothing is left aside");

        // Moved over a read-only file on the same drive.
        set_attributes(&a, 0x80);
        fs::write(&a, "moved").unwrap();
        assert!(overwrite(OpKind::Move).is_empty());
        assert!(!a.exists());
        assert_eq!(fs::read_to_string(&b).unwrap(), "moved");
        assert_eq!(attributes(&b), 0x0);

        // Failing (the file in use), the read-only file stays as it was.
        fs::write(&a, "new").unwrap();
        set_attributes(&b, 0x1);
        let open = OpenOptions::new().read(true).share_mode(0x1).open(&b).unwrap();
        for kind in [OpKind::Copy, OpKind::Move] {
            assert_eq!(overwrite(kind).len(), 1);
            assert_eq!(fs::read_to_string(&b).unwrap(), "moved");
            assert_eq!(attributes(&b), 0x1, "{kind:?}");
            assert_eq!(fs::read_to_string(&a).unwrap(), "new", "{kind:?}");
            assert_eq!(fs::read_dir(&dst).unwrap().count(), 1, "nothing is left aside");
        }
        // A read-only source: what was written aside (read-only too) goes.
        set_attributes(&a, 0x1);
        assert_eq!(overwrite(OpKind::Copy).len(), 1);
        assert_eq!(fs::read_to_string(&b).unwrap(), "moved");
        assert_eq!(names_in(&dst), ["a.txt"], "nothing is left aside");
        set_attributes(&a, 0x80);
        drop(open);

        // Copied to a new name: read-only there too, its times kept (the
        // time it was made too, not only the one `CopyFileExW` copies).
        set_attributes(&b, 0x80);
        fs::remove_file(&b).unwrap();
        let old = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_500_000_000);
        fs::File::options().write(true).open(&a).unwrap().set_times(fs::FileTimes::new().set_created(old).set_modified(old)).unwrap();
        set_attributes(&a, 0x1);
        let job = start(OpKind::Copy, vec![a.clone()], Some(dst.clone()), ctx.clone());
        wait(&job);
        let errors = job.progress.lock().unwrap().errors.clone();
        assert!(errors.is_empty(), "{errors:?}");
        assert_eq!(fs::read_to_string(&b).unwrap(), "new");
        assert_eq!(attributes(&b), 0x1);
        assert_eq!(fs::metadata(&b).unwrap().modified().unwrap(), old);
        assert_eq!(fs::metadata(&b).unwrap().created().unwrap(), old);
        assert_eq!(names_in(&dst), ["a.txt"]);
        set_attributes(&a, 0x80);
        set_attributes(&b, 0x80);
        fs::remove_dir_all(&base).unwrap();
    }
}
