//! Background calculation of the Folders / Files / Size columns for folders.
//!
//! The counts (one listing) and the sizes (a walk of everything below) are
//! worked out by separate threads, so that a large folder being sized does
//! not hold up the counts of the others. Each request carries the generation
//! it was made in: `clear` starts a new one, and work of an older generation
//! is dropped (a walk under way stops).

use crate::fsutil;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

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
}

struct Job {
    path: PathBuf,
    generation: u64,
}

#[derive(Debug)]
enum Found {
    Counts(usize, usize),
    Size(Option<u64>),
}

struct Done {
    path: PathBuf,
    generation: u64,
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
    counts: Arc<Queue>,
    sizes: Arc<Queue>,
    generation: Arc<AtomicU64>,
    tx: Sender<Done>,
    rx: Receiver<Done>,
}

impl FolderStats {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with_workers(ctx, 2, 2)
    }

    fn with_workers(ctx: &egui::Context, counters: usize, sizers: usize) -> Self {
        let (tx, rx) = channel();
        let stats = Self {
            map: HashMap::new(),
            counts: Arc::new(Queue::default()),
            sizes: Arc::new(Queue::default()),
            generation: Arc::new(AtomicU64::new(0)),
            tx,
            rx,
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
        let now = self.generation.load(Ordering::Relaxed);
        while let Ok(d) = self.rx.try_recv() {
            if d.generation != now {
                continue;
            }
            let known = self.map.entry(d.path).or_default();
            match d.found {
                Found::Counts(dirs, files) => known.counts = Work::Done((dirs, files)),
                Found::Size(s) => known.size = Work::Done(s),
            }
        }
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
        let queue = if counts { &self.counts } else { &self.sizes };
        let mut q = queue.items.lock().unwrap();
        q.push(Job {
            path: path.to_path_buf(),
            generation: self.generation.load(Ordering::Relaxed),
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
            }
        }
        queue.cv.notify_one();
    }

    /// Forgets everything, including what is queued or being worked out.
    pub fn clear(&mut self) {
        self.generation.fetch_add(1, Ordering::Relaxed);
        self.counts.items.lock().unwrap().clear();
        self.sizes.items.lock().unwrap().clear();
        self.map.clear();
    }
}

/// Does one job; Ok(false) when it was dropped, Err when nobody listens.
fn serve(job: Job, generation: &AtomicU64, tx: &Sender<Done>, task: Task) -> Result<bool, ()> {
    let stale = || generation.load(Ordering::Relaxed) != job.generation;
    if stale() {
        return Ok(false);
    }
    let Some(found) = task(&job.path, &stale) else {
        return Ok(false);
    };
    tx.send(Done {
        path: job.path,
        generation: job.generation,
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
