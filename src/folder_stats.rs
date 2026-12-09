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

/// The counts and sizes kept for `found_since` (the oldest half is let go
/// of).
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

/// What is worked out for a folder: its counts (folders, files), or its
/// size (None: not sized, as off a local fixed drive).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Found {
    Counts(usize, usize),
    Size(Option<u64>),
}

/// Which of `Found` (to sort a listing by).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Measure {
    Counts,
    Size,
}

impl Found {
    pub fn measure(&self) -> Measure {
        match self {
            Found::Counts(..) => Measure::Counts,
            Found::Size(_) => Measure::Size,
        }
    }
}

struct Done {
    path: PathBuf,
    generation: u64,
    dropped: Arc<AtomicBool>,
    found: Found,
}

#[derive(Default)]
struct Queue {
    /// Used on once a panic poisoned the lock: the jobs are whole (#570).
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
    /// The folders counted or sized, in the order the results came (see
    /// `found_since`): `log[0]` is the `log_start`th; `epoch` changes when
    /// everything is forgotten.
    log: Vec<(PathBuf, Found)>,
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
                let mut items = q.items.lock().unwrap_or_else(|e| e.into_inner());
                loop {
                    if let Some(it) = items.pop() {
                        break it;
                    }
                    items = q.cv.wait(items).unwrap_or_else(|e| e.into_inner());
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
            self.log.push((d.path.clone(), d.found));
            if self.log.len() > LOG_KEEP {
                self.log.drain(..LOG_KEEP / 2);
                self.log_start += LOG_KEEP / 2;
            }
            let known = self.map.entry(d.path).or_default();
            match d.found {
                Found::Counts(dirs, files) => known.counts = Work::Done((dirs, files)),
                Found::Size(s) => known.size = Work::Done(s),
            }
        }
    }

    /// Where the folders counted or sized so far end (to ask `found_since`
    /// later).
    pub fn found(&self) -> (u64, usize) {
        (self.epoch, self.log_start + self.log.len())
    }

    /// The folders counted or sized since `found` gave `from`; `None` when
    /// everything was forgotten since, or so many came that the first are
    /// no longer kept (each folder must then be asked for again).
    pub fn found_since(&self, from: (u64, usize)) -> Option<&[(PathBuf, Found)]> {
        if from.0 != self.epoch || from.1 < self.log_start {
            return None;
        }
        self.log.get(from.1 - self.log_start..)
    }

    /// The counts of a folder when known (it is not asked for).
    #[cfg(test)]
    pub fn known(&self, path: &Path) -> Option<(usize, usize)> {
        match self.known_as(path, Measure::Counts)? {
            Found::Counts(dirs, files) => Some((dirs, files)),
            Found::Size(_) => None,
        }
    }

    /// The counts or the size (`m`) of a folder when known (it is not
    /// asked for).
    pub fn known_as(&self, path: &Path, m: Measure) -> Option<Found> {
        let known = self.map.get(path)?;
        match m {
            Measure::Counts => match known.counts {
                Work::Done((dirs, files)) => Some(Found::Counts(dirs, files)),
                _ => None,
            },
            Measure::Size => match known.size {
                Work::Done(s) => Some(Found::Size(s)),
                _ => None,
            },
        }
    }

    /// Asks for the counts or the size (`m`, not the counts with it) of a
    /// folder; true when it was not asked for yet (it now waits).
    pub fn ask(&mut self, path: &Path, m: Measure) -> bool {
        let known = self.map.entry(path.to_path_buf()).or_default();
        let asked = match m {
            Measure::Counts => known.counts != Work::NotAsked,
            Measure::Size => known.size != Work::NotAsked,
        };
        if asked {
            return false;
        }
        match m {
            Measure::Counts => known.counts = Work::Pending,
            Measure::Size => known.size = Work::Pending,
        }
        self.push(path, m == Measure::Counts);
        true
    }

    /// The folders waiting to be counted or sized (`m`).
    pub fn waiting(&self, m: Measure) -> usize {
        match m {
            Measure::Counts => self.counts.items.lock().unwrap_or_else(|e| e.into_inner()).len(),
            Measure::Size => self.sizes.items.lock().unwrap_or_else(|e| e.into_inner()).len(),
        }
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

    /// Sizes the folders waiting (as the workers would), and takes the
    /// sizes in.
    #[cfg(test)]
    pub fn size_waiting(&mut self) {
        loop {
            let Some(job) = self.sizes.items.lock().unwrap().pop() else { break };
            serve(job, &self.generation, &self.tx, size).unwrap();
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
        let mut q = queue.items.lock().unwrap_or_else(|e| e.into_inner());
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
            self.ctx.request_repaint_after(crate::repaint::once_due(w));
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
        self.sizes.items.lock().unwrap_or_else(|e| e.into_inner()).retain(|j| !j.dropped.load(Ordering::Relaxed));
    }

    /// Forgets what a file operation changed, `paths` being the items it
    /// moved or removed and where they and those copied went (not the
    /// sources copied, which stay as they were): all that is known of
    /// the folders at or below them and of those holding them, and the
    /// sizes of those further up (spelled in any case). Work on them under
    /// way or queued is dropped; the rest goes on. They are asked for again
    /// when shown; the counts of the others stay (`found_since` goes on).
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
        self.counts.items.lock().unwrap_or_else(|e| e.into_inner()).retain(|j| !j.dropped.load(Ordering::Relaxed));
        self.sizes.items.lock().unwrap_or_else(|e| e.into_inner()).retain(|j| !j.dropped.load(Ordering::Relaxed));
    }

    /// Forgets everything, including what is queued or being worked out.
    pub fn clear(&mut self) {
        self.generation.advance();
        self.counts.items.lock().unwrap_or_else(|e| e.into_inner()).clear();
        self.sizes.items.lock().unwrap_or_else(|e| e.into_inner()).clear();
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
    if let Ok(rd) = fsutil::items(path) {
        for e in rd {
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
    // From `\\?\`: Win32 takes no folder below for another (`x` for `x.`,
    // #592). Only the sizes are taken, not the paths.
    for e in fsutil::walked(path, walkdir::WalkDir::new(fsutil::verbatim(path)).follow_links(false).into_iter()) {
        if stale() {
            return None;
        }
        if e.file_type().is_file() {
            total += e.metadata().map(|m| m.len()).unwrap_or(0);
        }
    }
    Some(Found::Size(Some(total)))
}

/// A folder that is sized (on a local fixed drive; see `size`).
pub fn local_fixed(path: &Path) -> bool {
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

    /// A folder of a test, removed when dropped: what is counted or sized
    /// is known, not the user's temp folder (whose contents and size vary).
    struct TestDir(PathBuf);

    impl TestDir {
        /// A new empty folder.
        fn new(name: &str) -> Self {
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("filer_stats_{name}_{}_{n}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        /// A new folder holding a folder and a file, of 8 bytes in all
        /// (`a.txt` of 5, `sub\b.txt` of 3).
        fn filled(name: &str) -> Self {
            let dir = Self::new(name);
            std::fs::create_dir_all(dir.0.join("sub")).unwrap();
            std::fs::write(dir.0.join("a.txt"), "12345").unwrap();
            std::fs::write(dir.0.join("sub").join("b.txt"), "123").unwrap();
            dir
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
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

    /// A thread that panics holding a queue leaves it poisoned: folders are
    /// still asked for and counted, let go of and forgotten (#570).
    #[test]
    fn folders_are_still_counted_once_a_panic_poisoned_the_queues() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 1, 0);
        crate::background::poison(&stats.counts.items);
        crate::background::poison(&stats.sizes.items);
        let folder = TestDir::filled("poisoned");
        let dir = &folder.0;
        let t0 = Instant::now();
        let st = loop {
            stats.poll();
            if let Some(st) = stats.get(dir, true) {
                break st;
            }
            assert!(t0.elapsed() < Duration::from_secs(10), "never counted");
            std::thread::sleep(Duration::from_millis(10));
        };
        assert_eq!((st.dirs, st.files), (1, 1));
        assert_eq!(stats.waiting(Measure::Size), 1, "the size waits (no one sizes)");
        stats.keep_below(&[], t0);
        stats.keep_below(&[], t0 + LET_GO_AFTER);
        assert_eq!(stats.waiting(Measure::Size), 0, "let go of");
        stats.get(dir, true);
        stats.forget_changed(std::slice::from_ref(dir));
        assert_eq!(stats.waiting(Measure::Size), 0, "forgotten");
        stats.get(dir, true);
        stats.clear();
        assert_eq!((stats.waiting(Measure::Counts), stats.waiting(Measure::Size)), (0, 0), "cleared");
    }

    #[test]
    fn counts_do_not_wait_for_the_size() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let folder = TestDir::filled("counts_first");
        let dir = &folder.0;
        assert!(stats.get(dir, true).is_none());
        assert_eq!(stats.counts.items.lock().unwrap().len(), 1);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "the size is a job of its own");
        // Only the count is done (the size workers are all busy).
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let st = stats.get(dir, true).expect("counted");
        assert_eq!((st.dirs, st.files), (1, 1));
        assert!(st.sizing);
        assert_eq!(st.size, None);
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "not asked for twice");
    }

    /// A folder is counted and sized with the end of the process held off:
    /// one on Google Drive's drive asked as the process ends would leave it
    /// behind for good (#548).
    #[test]
    fn folders_are_counted_and_sized_with_the_end_of_the_process_held_off() {
        let folder = TestDir::filled("held_off");
        let dir = folder.0.clone();
        assert_eq!(crate::platform::held_off(&folder.0, move || count(&dir, &|| false)), (true, Some(Found::Counts(1, 1))), "counted");
        let dir = folder.0.clone();
        assert_eq!(crate::platform::held_off(&folder.0, move || size(&dir, &|| false)), (true, Some(Found::Size(Some(8)))), "sized");
    }

    /// A folder whose name (or one's in it) ends in a dot or a space is
    /// counted and sized itself: Win32 would read `x` for `x.` (#592).
    #[test]
    fn a_folder_named_with_a_dot_at_its_end_is_counted_and_sized_itself() {
        let folder = TestDir::new("dot_names");
        let at = |rel: &str| crate::fsutil::verbatim(&folder.0.join(rel)).into_owned();
        for d in [r"x\a", r"x.\b.", r"x.\c"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        for (f, bytes) in [(r"x\in.txt", 1), (r"x.\in.txt", 20), (r"x.\b.\in.txt", 300), (r"x.\b\in.txt", 4000)] {
            if let Some(d) = Path::new(f).parent() {
                std::fs::create_dir_all(at(&d.to_string_lossy())).unwrap();
            }
            std::fs::write(at(f), vec![b'.'; bytes]).unwrap();
        }
        let x_dot = folder.0.join("x.");
        assert_eq!(count(&x_dot, &|| false), Some(Found::Counts(3, 1)), "x.'s: b., b, c and in.txt");
        assert_eq!(size(&x_dot, &|| false), Some(Found::Size(Some(4320))), "x.'s, b.'s and b's files");
        assert_eq!(size(&folder.0.join("x"), &|| false), Some(Found::Size(Some(1))));
        assert_eq!(size(&folder.0, &|| false), Some(Found::Size(Some(4321))), "x. read itself from above too");
    }

    /// A folder named as a device (`nul`, `CON`) is counted and sized
    /// itself: Win32 takes the last `nul` of a path for the device (#608).
    #[test]
    fn a_folder_named_as_a_device_is_counted_and_sized_itself() {
        let folder = TestDir::new("device_names");
        let at = |rel: &str| crate::fsutil::verbatim(&folder.0.join(rel)).into_owned();
        for d in [r"nul\a", r"CON\nul"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        for (f, bytes) in [(r"nul\in.txt", 20), (r"nul\a\nul", 300), (r"CON\nul\CON.txt", 4000)] {
            std::fs::write(at(f), vec![b'.'; bytes]).unwrap();
        }
        assert_eq!(count(&folder.0.join("nul"), &|| false), Some(Found::Counts(1, 1)), "nul's: a and in.txt");
        assert_eq!(size(&folder.0.join("nul"), &|| false), Some(Found::Size(Some(320))));
        assert_eq!(count(&folder.0.join("CON").join("nul"), &|| false), Some(Found::Counts(0, 1)), "CON.txt in CON\\nul");
        assert_eq!(size(&folder.0, &|| false), Some(Found::Size(Some(4320))), "read itself from above too");
    }

    #[test]
    fn the_folders_counted_or_sized_since_are_told_until_forgotten() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let folder = TestDir::filled("found_since");
        let dir = folder.0.clone();
        let from = stats.found();
        assert_eq!(stats.found_since(from).map(|n| n.len()), Some(0));
        // The size asked for alone: not counted with it.
        let other = TestDir::filled("found_since_other");
        assert!(stats.ask(&other.0, Measure::Size));
        assert_eq!((stats.waiting(Measure::Counts), stats.waiting(Measure::Size)), (0, 1), "the size only");
        take(&stats.sizes);
        assert!(stats.ask(&dir, Measure::Counts));
        assert!(!stats.ask(&dir, Measure::Counts), "asked for once");
        assert_eq!((stats.waiting(Measure::Counts), stats.waiting(Measure::Size)), (1, 0), "the counts only");
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let new = stats.found_since(from).expect("still kept");
        assert_eq!(new, [(dir.clone(), Found::Counts(1, 1))]);
        assert_eq!(stats.known_as(&dir, Measure::Size), None);
        // The size too (counted already), told as it comes.
        let at = stats.found();
        assert!(stats.ask(&dir, Measure::Size));
        assert!(!stats.ask(&dir, Measure::Size), "asked for once");
        assert_eq!((stats.waiting(Measure::Counts), stats.waiting(Measure::Size)), (0, 1));
        stats.size_waiting();
        assert_eq!(stats.found_since(at).expect("kept"), [(dir.clone(), Found::Size(Some(8)))]);
        assert_eq!(stats.known_as(&dir, Measure::Size), Some(Found::Size(Some(8))));
        assert_eq!(stats.known(&dir), Some((1, 1)));
        assert_eq!(stats.found_since(stats.found()).map(|n| n.len()), Some(0));
        drop(folder);
        // Many more: the first are let go of, and those behind are told so.
        for i in 0..LOG_KEEP {
            stats.tx.send(Done { path: PathBuf::from(format!("C:/n/{i}")), generation: stats.generation.now(), dropped: Arc::default(), found: Found::Counts(0, 0) }).unwrap();
        }
        stats.poll();
        assert!(stats.found_since(from).is_none());
        let late = stats.found();
        stats.clear();
        assert!(stats.found_since(late).is_none(), "forgotten");
    }

    #[test]
    fn work_from_before_clear_is_dropped() {
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0, 0);
        let folder = TestDir::filled("before_clear");
        let dir = &folder.0;
        stats.get(dir, true);
        // A worker has taken the jobs when the folder sizes are switched.
        let counting = take(&stats.counts);
        let sizing = take(&stats.sizes);
        stats.get(&dir.join("sub"), true);
        // One result is already on its way, the other comes after.
        run(&stats, counting, count);
        stats.clear();
        assert!(stats.counts.items.lock().unwrap().is_empty(), "queued requests dropped");
        assert!(stats.sizes.items.lock().unwrap().is_empty());
        run(&stats, sizing, size);
        stats.poll();
        assert!(stats.map.is_empty(), "results from before are not taken");
        // Asked for anew (sizes off now): counted afresh, no size.
        assert!(stats.get(dir, false).is_none());
        let job = take(&stats.counts);
        run(&stats, job, count);
        stats.poll();
        let st = stats.get(dir, false).expect("counted");
        assert_eq!((st.dirs, st.files), (1, 1));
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

    /// The frame asked for to let a walk go comes once it is time, not a
    /// frame's time before (egui takes `predicted_dt` off the delay asked
    /// for): drawn before, it asked for the next at once (#547).
    #[test]
    fn the_frame_asked_for_to_let_a_walk_go_comes_once_it_is_time() {
        let ctx = egui::Context::default();
        let mut stats = FolderStats::with_workers(&ctx, 0, 0);
        let (old, new) = (Path::new(r"C:\old"), Path::new(r"C:\new"));
        let t0 = Instant::now();
        stats.get(&old.join("big"), true);
        stats.keep_below(&[old], t0);
        // The frames egui asks for at once as it starts drawn first.
        for _ in 0..5 {
            let _ = ctx.run(egui::RawInput::default(), |_| {});
        }
        // Away from it: a frame asked for as it is to be let go.
        for gone in [Duration::ZERO, LET_GO_AFTER / 2, LET_GO_AFTER * 9 / 10, LET_GO_AFTER * 99 / 100] {
            let out = ctx.run(egui::RawInput::default(), |_| stats.keep_below(&[new], t0 + gone));
            let delay = out.viewport_output[&egui::ViewportId::ROOT].repaint_delay;
            let left = LET_GO_AFTER - gone;
            assert!(delay >= left && delay <= left + crate::repaint::FRAME_LATE, "away for {gone:?}: the next frame is asked for in {delay:?}");
        }
        assert_eq!(stats.sizes.items.lock().unwrap().len(), 1, "still wanted");
        stats.keep_below(&[new], t0 + LET_GO_AFTER);
        assert!(stats.sizes.items.lock().unwrap().is_empty(), "let go once it is time");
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
        let from = stats.found();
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
        assert_eq!(stats.found_since(from).map(|n| n.len()), Some(0), "the counts of the others stay");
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
        let folder = TestDir::filled("before_change");
        let dir = &folder.0;
        stats.get(dir, true);
        // The workers have taken the jobs; the operation ends meanwhile.
        let counting = take(&stats.counts);
        let sizing = take(&stats.sizes);
        run(&stats, sizing, size_of_seven);
        stats.forget_changed(&[dir.join("filer_copied.txt")]);
        run(&stats, counting, count);
        stats.poll();
        assert!(stats.map.is_empty(), "neither taken");
        assert!(stats.sizing.is_empty());
        assert!(stats.get(dir, true).is_none());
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
        let folder = TestDir::filled("generation");
        let dir = &folder.0;
        let whole = size(dir, &|| false);
        let stopped = size(dir, &|| true);
        let counts = count(dir, &|| false);
        if local_fixed(dir) {
            assert!(matches!(whole, Some(Found::Size(Some(8)))), "{whole:?}");
            assert!(stopped.is_none());
        }
        assert!(matches!(counts, Some(Found::Counts(1, 1))), "{counts:?}");
    }
}
