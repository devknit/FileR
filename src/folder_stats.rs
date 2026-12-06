//! Background calculation of the Folders / Files / Size columns for folders.
//!
//! The counts (one listing) and the sizes (a walk of everything below) are
//! worked out by separate threads, so that a large folder being sized does
//! not hold up the counts of the others. Each request carries the generation
//! it was made in: `clear` starts a new one, and work of an older generation
//! is dropped (a walk under way stops).
//!
//! A walk is also dropped once the folder it sizes is below none of the
//! folders the tabs show (`keep_below`), after a short while: going back at
//! once does not start it over. What a tab shows is asked for again while
//! it is drawn, so scrolling never drops a walk.
//!
//! A file operation done forgets only what it changed (`forget_changed`).

use crate::background::Generation;
use crate::fsutil;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// How long a walk goes on once no tab shows its folder.
const LET_GO_AFTER: Duration = Duration::from_secs(1);

/// The counts kept for `counted_since` (the oldest half is let go of).
const LOG_KEEP: usize = 1 << 16;

#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    pub dirs: usize,
    pub files: usize,
    /// Total size of everything below the folder (None while unknown / disabled).
    pub size: Option<u64>,
    /// The size is still being worked out.
    pub sizing: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
enum Work<T> {
    #[default]
    NotAsked,
    Pending,
    Done(T),
}

#[derive(Default)]
struct Known {
    counts: Work<(usize, usize)>,
    size: Work<Option<u64>>,
    /// Set to drop the counting asked for (see `forget_changed`).
    counting: Option<Arc<AtomicBool>>,
}

struct Job {
    path: PathBuf,
    generation: u64,
    /// Set when it is no longer wanted (no tab shows the folder).
    dropped: Arc<AtomicBool>,
}

/// A size asked for and not yet known.
struct Sizing {
    dropped: Arc<AtomicBool>,
    /// Since when no tab shows the folder.
    unwanted_since: Option<Instant>,
}

#[derive(Debug)]
enum Found {
    Counts(usize, usize),
    Size(Option<u64>),
}

struct Done {
    path: PathBuf,
    generation: u64,
    dropped: Arc<AtomicBool>,
    found: Found,
}

#[derive(Default)]
struct Queue {
    items: Mutex<Vec<Job>>,
    cv: Condvar,
}

/// What a worker does with a folder (None: given up, the generation passed).
type Task = fn(&Path, &dyn Fn() -> bool) -> Option<Found>;

pub struct FolderStats {
    map: HashMap<PathBuf, Known>,
    /// The sizes queued or being worked out.
    sizing: HashMap<PathBuf, Sizing>,
    counts: Arc<Queue>,
    sizes: Arc<Queue>,
    generation: Generation,
    /// The folders counted, in the order the counts came (see
    /// `counted_since`): `log[0]` is the `log_start`th; `epoch` changes
    /// when the counts are forgotten.
    log: Vec<(PathBuf, (usize, usize))>,
    log_start: usize,
    epoch: u64,
    tx: Sender<Done>,
    rx: Receiver<Done>,
    ctx: egui::Context,
}

impl FolderStats {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with_workers(ctx, 2, 2)
    }

    fn with_workers(ctx: &egui::Context, counters: usize, sizers: usize) -> Self {
        let (tx, rx) = channel();
        let stats = Self {
            map: HashMap::new(),
            sizing: HashMap::new(),
            counts: Arc::new(Queue::default()),
            sizes: Arc::new(Queue::default()),
            generation: Generation::default(),
            log: Vec::new(),
            log_start: 0,
            epoch: 0,
            tx,
            rx,
            ctx: ctx.clone(),
        };
        for _ in 0..counters {
            stats.spawn(&stats.counts, ctx, count);
        }
        for _ in 0..sizers {
            stats.spawn(&stats.sizes, ctx, size);
        }
        stats
    }

    fn spawn(&self, queue: &Arc<Queue>, ctx: &egui::Context, task: Task) {
        let q = queue.clone();
        let generation = self.generation.clone();
        let tx = self.tx.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || loop {
            let job = {
                let mut items = q.items.lock().unwrap();
                loop {
                    if let Some(it) = items.pop() {
                        break it;
                    }
                    items = q.cv.wait(items).unwrap();
                }
            };
            match serve(job, &generation, &tx, task) {
                Ok(true) => ctx.request_repaint(),
                Ok(false) => {}
                Err(()) => return,
            }
        });
    }

    pub fn poll(&mut self) {
        let now = self.generation.now();
        while let Ok(d) = self.rx.try_recv() {
            // Dropped once it was on its way: what it found may be from
            // before a change (see `forget_changed`).
            if d.generation != now || d.dropped.load(Ordering::Relaxed) {
                continue;
            }
            if matches!(d.found, Found::Size(_)) && self.sizing.get(&d.path).is_some_and(|s| Arc::ptr_eq(&s.dropped, &d.dropped)) {
                self.sizing.remove(&d.path);
            }
            if let Found::Counts(dirs, files) = d.found {
                self.log.push((d.path.clone(), (dirs, files)));
                if self.log.len() > LOG_KEEP {
                    self.log.drain(..LOG_KEEP / 2);
                    self.log_start += LOG_KEEP / 2;
                }
            }
            let known = self.map.entry(d.path).or_default();
            match d.found {
                Found::Counts(dirs, files) => known.counts = Work::Done((dirs, files)),
                Found::Size(s) => known.size = Work::Done(s),
            }
        }
    }

    /// Where the folders counted so far end (to ask `counted_since` later).
    pub fn counted(&self) -> (u64, usize) {
        (self.epoch, self.log_start + self.log.len())
    }

    /// The folders counted since `counted` gave `from`; `None` when the
    /// counts were forgotten since, or so many came that the first are no
    /// longer kept (each folder must then be asked for again).
    pub fn counted_since(&self, from: (u64, usize)) -> Option<&[(PathBuf, (usize, usize))]> {
        if from.0 != self.epoch || from.1 < self.log_start {
            return None;
        }
        self.log.get(from.1 - self.log_start..)
    }

    /// The counts of a folder when known (it is not asked for).
    pub fn known(&self, path: &Path) -> Option<(usize, usize)> {
        match self.map.get(path)?.counts {
            Work::Done(c) => Some(c),
            _ => None,
        }
    }

    /// Asks for the counts of a folder (not its size); true when it was
    /// not asked for yet (it now waits to be counted).
    pub fn ask_counts(&mut self, path: &Path) -> bool {
        let asked = self.map.get(path).is_some_and(|k| k.counts != Work::NotAsked);
        if !asked {
            self.get(path, false);
        }
        !asked
    }

    /// The folders waiting to be counted.
    pub fn waiting(&self) -> usize {
        self.counts.items.lock().unwrap().len()
    }

    /// The folders asked for (counted or not).
    #[cfg(test)]
    pub fn asked(&self) -> usize {
        self.map.len()
    }

    /// One that counts only when told (`count_waiting`), and sizes nothing.
    #[cfg(test)]
    pub fn idle(ctx: &egui::Context) -> Self {
        Self::with_workers(ctx, 0, 0)
    }

    /// Counts the folders waiting (as the workers would), and takes the
    /// counts in.
    #[cfg(test)]
    pub fn count_waiting(&mut self) {
        loop {
            let Some(job) = self.counts.items.lock().unwrap().pop() else { break };
            serve(job, &self.generation, &self.tx, count).unwrap();
        }
        self.poll();
    }

    /// Stat of a folder; schedules calculation the first time it is asked for.
    /// (Known once counted; the size may come later, see `Stat::sizing`.)
    pub fn get(&mut self, path: &Path, sizes: bool) -> Option<Stat> {
        if !self.map.contains_key(path) {
            self.map.insert(path.to_path_buf(), Known::default());
        }
        let known = self.map.get_mut(path).unwrap();
        let ask_counts = known.counts == Work::NotAsked;
        if ask_counts {
            known.counts = Work::Pending;
        }
        let ask_size = sizes && known.size == Work::NotAsked;
        if ask_size {
            known.size = Work::Pending;
        }
        let stat = match known.counts {
            Work::Done((dirs, files)) => Some(Stat {
                dirs,
                files,
                size: match known.size {
                    Work::Done(s) => s,
                    _ => None,
                },
                sizing: known.size == Work::Pending,
            }),
            _ => None,
        };
        if ask_counts {
            self.push(path, true);
        }
        if ask_size {
            self.push(path, false);
        }
        stat
    }

    fn push(&mut self, path: &Path, counts: bool) {
        let dropped = Arc::new(AtomicBool::new(false));
        if !counts {
            self.sizing.insert(path.to_path_buf(), Sizing { dropped: dropped.clone(), unwanted_since: None });
        } else if let Some(known) = self.map.get_mut(path) {
            known.counting = Some(dropped.clone());
        }
        let queue = if counts { &self.counts } else { &self.sizes };
        let mut q = queue.items.lock().unwrap();
        q.push(Job {
            path: path.to_path_buf(),
            generation: self.generation.now(),
            dropped,
        });
        // The oldest let go of: no longer taken for asked, so that they are
        // asked for again when shown (they would stay blank otherwise).
        if q.len() > 3000 {
            for job in q.drain(..1500) {
                if let Some(known) = self.map.get_mut(&job.path) {
                    if counts {
                        known.counts = Work::NotAsked;
                    } else {
                        known.size = Work::NotAsked;
                    }
                }
                if !counts {
                    self.sizing.remove(&job.path);
                }
            }
        }
        queue.cv.notify_one();
    }

    /// Drops the sizes of the folders below none of `shown` (the folders
    /// the tabs show) for a while: a walk under way stops, and the folder is
    /// asked for again if it is shown again. This PC (an empty path, which
    /// every path starts with) holds none of them.
    pub fn keep_below(&mut self, shown: &[&Path], now: Instant) {
        if self.sizing.is_empty() {
            return;
        }
        let mut let_go = Vec::new();
        let mut wait = None::<Duration>;
        for (path, s) in self.sizing.iter_mut() {
            if shown.iter().any(|f| !fsutil::is_this_pc(f) && path.starts_with(f)) {
                s.unwanted_since = None;
                continue;
            }
            let since = *s.unwanted_since.get_or_insert(now);
            let gone = now.saturating_duration_since(since);
            if gone >= LET_GO_AFTER {
                let_go.push(path.clone());
            } else {
                let left = LET_GO_AFTER - gone;
                wait = Some(wait.map_or(left, |w| w.min(left)));
            }
        }
        if let Some(w) = wait {
            self.ctx.request_repaint_after(w);
        }
        if let_go.is_empty() {
            return;
        }
        for path in &let_go {
            if let Some(s) = self.sizing.remove(path) {
                s.dropped.store(true, Ordering::Relaxed);
            }
            if let Some(known) = self.map.get_mut(path) {
                known.size = Work::NotAsked;
            }
        }
        self.sizes.items.lock().unwrap().retain(|j| !j.dropped.load(Ordering::Relaxed));
    }

    /// Forgets what a file operation changed, `paths` being the items it
    /// moved or removed and where they and those copied went (not the
    /// sources copied, which stay as they were): all that is known of
    /// the folders at or below them and of those holding them, and the
    /// sizes of those further up (spelled in any case). Work on them under
    /// way or queued is dropped; the rest goes on. They are asked for again
    /// when shown; the counts of the others stay (`counted_since` goes on).
    pub fn forget_changed(&mut self, paths: &[PathBuf]) {
        let fold = |p: &Path| PathBuf::from(p.as_os_str().to_string_lossy().to_lowercase());
        let changed: HashSet<PathBuf> = paths.iter().map(|p| fold(p)).collect();
        if changed.is_empty() {
            return;
        }
        let holders: HashSet<&Path> = changed.iter().filter_map(|p| p.parent()).collect();
        let above: HashSet<&Path> = changed.iter().flat_map(|p| p.ancestors().skip(2)).collect();
        let (mut gone, mut resize) = (Vec::new(), Vec::new());
        for path in self.map.keys() {
            let f = fold(path);
            if holders.contains(f.as_path()) || f.ancestors().any(|a| changed.contains(a)) {
                gone.push(path.clone());
            } else if above.contains(f.as_path()) {
                resize.push(path.clone());
            }
        }
        for path in &gone {
            if let Some(c) = self.map.remove(path).and_then(|k| k.counting) {
                c.store(true, Ordering::Relaxed);
            }
        }
        for path in &resize {
            if let Some(known) = self.map.get_mut(path) {
                known.size = Work::NotAsked;
            }
        }
        for path in gone.iter().chain(&resize) {
            if let Some(s) = self.sizing.remove(path) {
                s.dropped.store(true, Ordering::Relaxed);
            }
        }
        self.counts.items.lock().unwrap().retain(|j| !j.dropped.load(Ordering::Relaxed));
        self.sizes.items.lock().unwrap().retain(|j| !j.dropped.load(Ordering::Relaxed));
    }

    /// Forgets everything, including what is queued or being worked out.
    pub fn clear(&mut self) {
        self.generation.advance();
        self.counts.items.lock().unwrap().clear();
        self.sizes.items.lock().unwrap().clear();
        self.map.clear();
        self.sizing.clear();
        self.log.clear();
        self.log_start = 0;
        self.epoch += 1;
    }
}

/// Does one job; Ok(false) when it was dropped, Err when nobody listens.
fn serve(job: Job, generation: &Generation, tx: &Sender<Done>, task: Task) -> Result<bool, ()> {
    let stale = || generation.passed(job.generation) || job.dropped.load(Ordering::Relaxed);
    if stale() {
        return Ok(false);
    }
    let Some(found) = task(&job.path, &stale) else {
        return Ok(false);
    };
    tx.send(Done {
        path: job.path,
        generation: job.generation,
        dropped: job.dropped,
        found,
    })
    .map(|_| true)
    .map_err(|_| ())
}

fn count(path: &Path, _stale: &dyn Fn() -> bool) -> Option<Found> {
    let (mut dirs, mut files) = (0, 0);
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if fsutil::is_dir_md(&m) => dirs += 1,
                Ok(_) => files += 1,
                Err(_) => {}
            }
        }
    }
    Some(Found::Counts(dirs, files))
}

fn size(path: &Path, stale: &dyn Fn() -> bool) -> Option<Found> {
    if !local_fixed(path) {
        return Some(Found::Size(None));
    }
    let mut total = 0u64;
    for e in walkdir::WalkDir::new(path).follow_links(false).into_iter().flatten() {
        if stale() {
            return None;
        }
        if e.file_type().is_file() {
            total += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    Some(Found::Size(Some(total)))
}

fn local_fixed(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.starts_with("\\\\") {
        return false;
    }
    let root: String = s.chars().take(3).collect();
    crate::platform::drive_kind(&root) == crate::platform::DriveKind::Fixed
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Takes the next job of a queue (as a worker would).
    fn take(queue: &Queue) -> Job {
        queue.items.lock().unwrap().pop().expect("a job queued")
    }

    fn run(stats: &FolderStats, job: Job, task: Task) {
        serve(job, &stats.generation, &stats.tx, task).unwrap();
    }

    #[test]
    fn folders_let_go_of_from_a_long_queue_are_asked_for_again() {
        // No workers: the queue only grows.
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let path = |i: usize| PathBuf::from(format!("C:/nowhere/{i}"));
        for i in 0..3001 {
            assert!(stats.get(&path(i), false).is_none());
        }
        assert_eq!(stats.counts.items.lock().unwrap().len(), 1501);
        assert_eq!(stats.map[&path(0)].counts, Work::NotAsked, "the oldest are let go of");
        assert_eq!(stats.map[&path(3000)].counts, Work::Pending);
        stats.get(&path(0), false);
        let queued = stats.counts.items.lock().unwrap().iter().any(|j| j.path == path(0));
        assert!(queued, "asked for again");
    }

    #[test]
    fn counts_do_not_wait_for_the_size() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let dir = std::env::temp_dir();
        assert!(stats.get(&dir, true).is_none());
        assert_eq!(stats.counts.items.lock().unwrap().len(), 1);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "the size is a job of its own");
        // Only the count is done (the size workers are all busy).
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let st = stats.get(&dir, true).expect("counted");
        assert!(st.sizing);
        assert_eq!(st.size, None);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "not asked for twice");
    }

    #[test]
    fn the_folders_counted_since_are_told_until_forgotten() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let dir = std::env::temp_dir();
        let from = stats.counted();
        assert_eq!(stats.counted_since(from).map(|n| n.len()), Some(0));
        stats.get(&dir, false);
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let new = stats.counted_since(from).expect("still kept");
        assert_eq!((new.len(), new[0].0 == dir), (1, true));
        assert_eq!(stats.counted_since(stats.counted()).map(|n| n.len()), Some(0));
        // Many more: the first are let go of, and those behind are told so.
        for i in 0..LOG_KEEP {
            stats.tx.send(Done { path: PathBuf::from(format!("C:/n/{i}")), generation: stats.generation.now(), dropped: Arc::default(), found: Found::Counts(0, 0) }).unwrap();
        }
        stats.poll();
        assert!(stats.counted_since(from).is_none());
        let late = stats.counted();
        stats.clear();
        assert!(stats.counted_since(late).is_none(), "forgotten");
    }

    #[test]
    fn work_from_before_clear_is_dropped() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let dir = std::env::temp_dir();
        stats.get(&dir, true);
        // A worker has taken the jobs when the folder sizes are switched.
        let counting = take(&stats.counts);
        let sizing = take(&stats.sizes);
        stats.get(&std::env::temp_dir().join("filer_stats_queued"), true);
        // One result is already on its way, the other comes after.
        run(&stats, counting, count);
        stats.clear();
        assert!(stats.counts.items.lock().unwrap().is_empty(), "queued requests dropped");
        assert!(stats.sizes.items.lock().unwrap().is_empty());
        run(&stats, sizing, size);
        stats.poll();
        assert!(stats.map.is_empty(), "results from before are not taken");
        // Asked for anew (sizes off now): counted afresh, no size.
        assert!(stats.get(&dir, false).is_none());
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let st = stats.get(&dir, false).expect("counted");
        assert!(!st.sizing);
        assert!(stats.sizes.items.lock().unwrap().is_empty());
    }

    /// A walk that does not end until it is no longer wanted ("big"), or
    /// one that ends at once.
    fn endless_if_big(path: &Path, stale: &dyn Fn() -> bool) -> Option<Found> {
        if path.ends_with("big") {
            BIG_WALKING.store(true, Ordering::SeqCst);
            while !stale() {
                std::thread::sleep(Duration::from_millis(1));
            }
            BIG_WALKING.store(false, Ordering::SeqCst);
            return None;
        }
        Some(Found::Size(Some(7)))
    }

    static BIG_WALKING: AtomicBool = AtomicBool::new(false);

    fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
        for _ in 0..1000 {
            if done() {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("{what}");
    }

    #[test]
    fn going_to_another_folder_stops_the_walk_of_the_old_one() {
        let ctx = egui::Context::default();
        let mut stats = FolderStats::with_workers(&ctx, 0, 0);
        // One thread for the sizes: a big folder holds it.
        stats.spawn(&stats.sizes, &ctx, endless_if_big);
        let (old, new) = (Path::new(r"C:\old"), Path::new(r"C:\new"));
        let (big, small) = (old.join("big"), new.join("small"));
        let t0 = Instant::now();
        stats.get(&big, true);
        stats.keep_below(&[old], t0);
        wait_for("the big folder is being walked", || BIG_WALKING.load(Ordering::SeqCst));
        // The tab goes on to another folder.
        stats.get(&small, true);
        stats.keep_below(&[new], t0);
        stats.keep_below(&[new], t0 + LET_GO_AFTER / 2);
        assert!(BIG_WALKING.load(Ordering::SeqCst), "not dropped at once");
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "the new folder waits");
        stats.keep_below(&[new], t0 + LET_GO_AFTER);
        wait_for("the new folder is sized", || {
            stats.poll();
            stats.map[&small].size == Work::Done(Some(7))
        });
        assert!(!BIG_WALKING.load(Ordering::SeqCst), "the walk of the old one stopped");
        assert_eq!(stats.map[&big].size, Work::NotAsked);
        assert!(stats.sizing.is_empty());
        // Shown again, the big folder is asked for again.
        stats.get(&big, true);
        assert_eq!(stats.map[&big].size, Work::Pending);
        wait_for("walked again", || BIG_WALKING.load(Ordering::SeqCst));
        stats.clear();
        wait_for("stopped by clear", || !BIG_WALKING.load(Ordering::SeqCst));
    }

    #[test]
    fn a_walk_is_kept_while_a_tab_shows_its_folder_or_comes_back_soon() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let (old, new) = (Path::new(r"C:\old"), Path::new(r"C:\new"));
        let (big, deep) = (old.join("big"), old.join("sub").join("deep"));
        let t0 = Instant::now();
        stats.get(&big, true);
        stats.get(&deep, true);
        // Not drawn (scrolled away), still in the tab: kept however long.
        stats.keep_below(&[old], t0);
        stats.keep_below(&[new, old], t0 + LET_GO_AFTER * 10);
        // Away for a moment and back: the time away starts over.
        stats.keep_below(&[new], t0 + LET_GO_AFTER * 11);
        stats.keep_below(&[old], t0 + LET_GO_AFTER * 11 + LET_GO_AFTER / 2);
        stats.keep_below(&[new], t0 + LET_GO_AFTER * 12);
        stats.keep_below(&[new], t0 + LET_GO_AFTER * 12 + LET_GO_AFTER / 2);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 2, "both still wanted");
        assert_eq!(stats.map[&big].size, Work::Pending);
        assert_eq!(stats.map[&deep].size, Work::Pending);
        // Gone long enough: both dropped from the queue.
        stats.keep_below(&[new], t0 + LET_GO_AFTER * 13);
        assert!(stats.sizes.items.lock().unwrap().is_empty());
        assert_eq!(stats.map[&deep].size, Work::NotAsked);
    }

    #[test]
    fn a_tab_showing_this_pc_keeps_no_walk() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let (old, new) = (Path::new(r"C:\old"), Path::new(r"C:\new"));
        let big = old.join("big");
        let t0 = Instant::now();
        stats.get(&big, true);
        stats.keep_below(&[old], t0);
        // Another tab shows This PC (an empty path, which all start with).
        stats.keep_below(&[new, Path::new("")], t0 + LET_GO_AFTER);
        stats.keep_below(&[new, Path::new("")], t0 + LET_GO_AFTER * 2);
        assert!(stats.sizes.items.lock().unwrap().is_empty(), "dropped");
        assert_eq!(stats.map[&big].size, Work::NotAsked);
        assert!(stats.sizing.is_empty());
    }

    fn size_of_seven(_: &Path, _: &dyn Fn() -> bool) -> Option<Found> {
        Some(Found::Size(Some(7)))
    }

    /// Asks for `path` and takes in what the workers find (a size of 7).
    fn found(stats: &mut FolderStats, path: &Path) {
        stats.get(path, true);
        for (queue, task) in [(&stats.counts, count as Task), (&stats.sizes, size_of_seven as Task)] {
            let job = {
                let mut q = queue.items.lock().unwrap();
                let i = q.iter().position(|j| j.path == path).expect("asked");
                q.remove(i)
            };
            serve(job, &stats.generation, &stats.tx, task).unwrap();
        }
        stats.poll();
        assert_eq!(stats.map[path].size, Work::Done(Some(7)));
    }

    #[test]
    fn an_operation_forgets_only_what_it_changed() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let all = [r"C:\", r"C:\a", r"C:\a\src", r"C:\a\src\deep", r"C:\b", r"C:\b\dst", r"C:\b\dst\src", r"C:\b\near", r"C:\other", r"D:\x"];
        for p in all {
            found(&mut stats, Path::new(p));
        }
        let from = stats.counted();
        // C:\a\src moved into C:\b\dst (spelled in another case).
        stats.forget_changed(&[PathBuf::from(r"C:\a\src"), PathBuf::from(r"c:\B\DST\src")]);
        let size = |stats: &FolderStats, p: &str| stats.map.get(Path::new(p)).map(|k| (matches!(k.counts, Work::Done(_)), k.size));
        for p in [r"C:\a", r"C:\a\src", r"C:\a\src\deep", r"C:\b\dst", r"C:\b\dst\src"] {
            assert_eq!(size(&stats, p), None, "{p}: held them, or at or below");
        }
        assert_eq!(size(&stats, r"C:\b"), Some((true, Work::NotAsked)), "above: its size only");
        assert_eq!(size(&stats, r"C:\"), Some((true, Work::NotAsked)));
        for p in [r"C:\b\near", r"C:\other", r"D:\x"] {
            assert_eq!(size(&stats, p), Some((true, Work::Done(Some(7)))), "{p}: kept");
        }
        assert_eq!(stats.counted_since(from).map(|n| n.len()), Some(0), "the counts of the others stay");
        // Asked for again when shown.
        stats.get(Path::new(r"C:\a"), true);
        stats.get(Path::new(r"C:\b"), true);
        assert_eq!(stats.counts.items.lock().unwrap().len(), 1);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 2);
        stats.forget_changed(&[]);
        assert_eq!(stats.map.len(), all.len() - 5 + 1);
    }

    #[test]
    fn what_was_found_before_a_change_is_not_taken_after_it() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let dir = std::env::temp_dir();
        stats.get(&dir, true);
        // The workers have taken the jobs; the operation ends meanwhile.
        let counting = take(&stats.counts);
        let sizing = take(&stats.sizes);
        run(&stats, sizing, size_of_seven);
        stats.forget_changed(&[dir.join("filer_copied.txt")]);
        run(&stats, counting, count);
        stats.poll();
        assert!(stats.map.is_empty(), "neither taken");
        assert!(stats.sizing.is_empty());
        assert!(stats.get(&dir, true).is_none());
        assert_eq!((stats.counts.items.lock().unwrap().len(), stats.sizes.items.lock().unwrap().len()), (1, 1), "asked for again");
    }

    /// A walk that does not end until it is no longer wanted ("held"), or
    /// one that ends at once.
    fn endless_if_held(path: &Path, stale: &dyn Fn() -> bool) -> Option<Found> {
        if path.ends_with("held") {
            HELD_WALKING.store(true, Ordering::SeqCst);
            while !stale() {
                std::thread::sleep(Duration::from_millis(1));
            }
            HELD_WALKING.store(false, Ordering::SeqCst);
            return None;
        }
        Some(Found::Size(Some(7)))
    }

    static HELD_WALKING: AtomicBool = AtomicBool::new(false);

    #[test]
    fn an_operation_elsewhere_lets_a_walk_go_on() {
        let ctx = egui::Context::default();
        let mut stats = FolderStats::with_workers(&ctx, 0, 0);
        // One thread for the sizes: the folder walked holds it.
        stats.spawn(&stats.sizes, &ctx, endless_if_held);
        let held = PathBuf::from(r"C:\keep\held");
        let waiting = PathBuf::from(r"D:\copied\to");
        stats.get(&held, true);
        wait_for("the folder is being walked", || HELD_WALKING.load(Ordering::SeqCst));
        stats.get(&waiting, true);
        // Done on another drive: what waits there is dropped, the walk goes on.
        stats.forget_changed(&[waiting.join("a.txt")]);
        assert!(stats.sizes.items.lock().unwrap().is_empty());
        assert!(!stats.map.contains_key(&waiting));
        std::thread::sleep(Duration::from_millis(50));
        stats.poll();
        assert!(HELD_WALKING.load(Ordering::SeqCst), "not started over");
        assert_eq!(stats.map[&held].size, Work::Pending);
        // Done below it: the walk stops, and is asked for again when shown.
        stats.forget_changed(&[held.join("sub").join("b.txt")]);
        wait_for("the walk stopped", || !HELD_WALKING.load(Ordering::SeqCst));
        assert_eq!(stats.map[&held].size, Work::NotAsked);
        stats.get(&held, true);
        wait_for("walked again", || HELD_WALKING.load(Ordering::SeqCst));
        stats.clear();
        wait_for("stopped by clear", || !HELD_WALKING.load(Ordering::SeqCst));
    }

    #[test]
    fn a_walk_stops_once_its_generation_has_passed() {
        let dir = std::env::temp_dir().join(format!("filer_stats_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.bin"), [0u8; 10]).unwrap();
        std::fs::write(dir.join("sub").join("b.bin"), [0u8; 5]).unwrap();
        let whole = size(&dir, &|| false);
        let stopped = size(&dir, &|| true);
        let counts = count(&dir, &|| false);
        std::fs::remove_dir_all(&dir).unwrap();
        if local_fixed(&dir) {
            assert!(matches!(whole, Some(Found::Size(Some(15)))), "{whole:?}");
            assert!(stopped.is_none());
        }
        assert!(matches!(counts, Some(Found::Counts(1, 1))), "{counts:?}");
    }
}
