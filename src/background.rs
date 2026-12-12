//! The ways work is done off the UI thread, shared by those who do it.
//!
//! `OneAtATime` works on one thread, keeping only the last item each asker
//! asks for; `Lanes` gives each drive (or server) one of those, so that a
//! drive that does not answer holds up only its own items and asking again
//! and again does not start a thread each time. `Generation` tells work
//! under way that what it was asked for is no longer wanted.
//!
//! The locks the UI shares with the threads are used on once a panic
//! poisoned them: what they hold is whole (each change under them is one
//! step), and the UI would fall over with them otherwise (#570).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// Work done on one thread, an item at a time. Asked for while it works, an
/// item replaces the one waiting from the same asker: only the last one each
/// asks for is wanted. Those of other askers wait their turn (were they
/// replaced, an inspector would wait for an image never decoded).
pub struct OneAtATime<J: Send + 'static> {
    next: Arc<(Mutex<(VecDeque<(u64, J)>, bool)>, Condvar)>,
}

impl<J: Send + 'static> OneAtATime<J> {
    pub fn new(work: impl Fn(J) + Send + 'static) -> Self {
        Self::start(work, None)
    }

    /// One that calls `idle` on its thread once it has had nothing to do
    /// for `after` since its last item (to let go of what it keeps for the
    /// next ones).
    pub fn with_idle(after: Duration, idle: impl Fn() + Send + 'static, work: impl Fn(J) + Send + 'static) -> Self {
        Self::start(work, Some((after, Box::new(idle))))
    }

    #[allow(clippy::type_complexity)]
    fn start(work: impl Fn(J) + Send + 'static, idle: Option<(Duration, Box<dyn Fn() + Send>)>) -> Self {
        let next = Arc::new((Mutex::new((VecDeque::<(u64, J)>::new(), false)), Condvar::new()));
        let shared = next.clone();
        std::thread::spawn(move || {
            // An item was worked on since `idle` was last called.
            let mut worked = false;
            loop {
                let job = {
                    let (lock, wake) = &*shared;
                    let mut slot = lock.lock().unwrap_or_else(|e| e.into_inner());
                    loop {
                        if slot.1 {
                            return;
                        }
                        if let Some((_, job)) = slot.0.pop_front() {
                            break Some(job);
                        }
                        match &idle {
                            Some((after, _)) if worked => {
                                let (s, waited) = wake.wait_timeout(slot, *after).unwrap_or_else(|e| e.into_inner());
                                slot = s;
                                if waited.timed_out() && slot.0.is_empty() && !slot.1 {
                                    break None;
                                }
                            }
                            _ => slot = wake.wait(slot).unwrap_or_else(|e| e.into_inner()),
                        }
                    }
                };
                match job {
                    // An item that panics (a decoder falling over a broken
                    // image) is dropped, its asker told by its channel
                    // closing: the thread goes on with the others.
                    Some(job) => {
                        worked = true;
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(job)));
                    }
                    None => {
                        worked = false;
                        if let Some((_, idle)) = &idle {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(idle));
                        }
                    }
                }
            }
        });
        Self { next }
    }

    pub fn ask(&self, from: u64, job: J) {
        {
            let mut slot = self.next.0.lock().unwrap_or_else(|e| e.into_inner());
            match slot.0.iter_mut().find(|(f, _)| *f == from) {
                Some(waiting) => waiting.1 = job,
                None => slot.0.push_back((from, job)),
            }
        }
        self.next.1.notify_one();
    }

    /// Drops the item waiting from `from`, if any.
    pub fn forget(&self, from: u64) {
        self.next.0.lock().unwrap_or_else(|e| e.into_inner()).0.retain(|(f, _)| *f != from);
    }
}

impl<J: Send + 'static> Drop for OneAtATime<J> {
    fn drop(&mut self) {
        self.next.0.lock().unwrap_or_else(|e| e.into_inner()).1 = true;
        self.next.1.notify_one();
    }
}

/// A `OneAtATime` for each drive (or server), made the first time it is
/// asked for. An asker's last item is the only one wanted, whichever drive
/// it is on: asking drops what it still waits for on the others. Each item
/// is worked on with the end of the process held off (see
/// `platform::path_ask`, #548); none is once it is ending.
pub struct Lanes<J: Send + 'static> {
    lanes: Mutex<HashMap<String, OneAtATime<(PathBuf, J)>>>,
    work: Arc<dyn Fn(J) + Send + Sync>,
}

impl<J: Send + 'static> Lanes<J> {
    pub fn new(work: impl Fn(J) + Send + Sync + 'static) -> Self {
        Self { lanes: Mutex::default(), work: Arc::new(work) }
    }

    /// Asks for `job`, about `path`, on the thread of its drive.
    pub fn ask(&self, path: &Path, from: u64, job: J) {
        let root = root_of(path);
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        for (r, lane) in lanes.iter() {
            if *r != root {
                lane.forget(from);
            }
        }
        let work = self.work.clone();
        let lane = || {
            OneAtATime::new(move |(path, j): (PathBuf, J)| {
                if let Some(_ask) = crate::platform::path_ask(&path) {
                    work(j);
                }
            })
        };
        lanes.entry(root).or_insert_with(lane).ask(from, (path.to_path_buf(), job));
    }

    /// Drops the item waiting from `from`, on whichever drive.
    pub fn forget(&self, from: u64) {
        for lane in self.lanes.lock().unwrap_or_else(|e| e.into_inner()).values() {
            lane.forget(from);
        }
    }
}

/// Leaves `m` poisoned, as a thread that panics holding it does.
#[cfg(test)]
pub(crate) fn poison<T>(m: &Mutex<T>) {
    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let _held = m.lock();
        panic!("a thread panics holding the lock");
    }));
    assert!(m.is_poisoned());
}

/// The drive ("C:") or server ("\\nas") a path is on, lower case.
pub fn root_of(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\").to_lowercase();
    if let Some(rest) = s.strip_prefix("\\\\") {
        let server = rest.split('\\').next().unwrap_or("");
        return format!("\\\\{server}");
    }
    s.chars().take(2).collect()
}

/// The number of the latest request: work asked for under an older one is
/// no longer wanted (and stops, if it looks).
#[derive(Clone, Default)]
pub struct Generation(Arc<AtomicU64>);

impl Generation {
    pub fn now(&self) -> u64 {
        self.0.load(Ordering::Relaxed)
    }

    /// Makes `gen` the latest.
    pub fn set(&self, gen: u64) {
        self.0.store(gen, Ordering::Relaxed);
    }

    /// Starts a new one: all the work asked for until now is no longer wanted.
    pub fn advance(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }

    /// `gen` is no longer the latest.
    pub fn passed(&self, gen: u64) -> bool {
        self.now() != gen
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_one_image_is_decoded_at_a_time_and_only_the_last_asked_for() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(Mutex::new(Vec::new()));
        let (r, m, d) = (running.clone(), most.clone(), done.clone());
        let work = OneAtATime::new(move |n: u32| {
            let now = r.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(200));
            d.lock().unwrap().push(n);
            r.fetch_sub(1, Ordering::SeqCst);
        });
        work.ask(0, 1);
        // The others are asked for once 1 is being decoded (a loaded
        // machine may take a while to start it).
        for _ in 0..250 {
            if running.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(running.load(Ordering::SeqCst), 1, "1 is being decoded");
        for n in 2..=5 {
            work.ask(0, n);
        }
        for _ in 0..100 {
            if done.lock().unwrap().len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(*done.lock().unwrap(), [1, 5], "the ones asked for while 1 was decoded give way to the last");
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_images_of_two_inspectors_are_both_decoded() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (started_tx, started_rx) = channel();
        let (go_tx, go_rx) = channel::<()>();
        let (done_tx, done_rx) = channel();
        let work = OneAtATime::new(move |(from, n): (u64, u32)| {
            if n == 0 {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            }
            done_tx.send((from, n)).unwrap();
        });
        work.ask(1, (1, 0));
        started_rx.recv_timeout(Duration::from_secs(10)).expect("the first image is being decoded");
        // While it is, the two inspectors ask for theirs, and the second
        // asks again.
        work.ask(2, (2, 1));
        work.ask(3, (3, 2));
        work.ask(3, (3, 3));
        go_tx.send(()).unwrap();
        let done: Vec<(u64, u32)> = (0..3).map(|_| done_rx.recv_timeout(Duration::from_secs(10)).expect("decoded")).collect();
        assert_eq!(done, [(1, 0), (2, 1), (3, 3)], "neither takes the place of the other; each one's last is decoded");
    }

    /// `idle` is called once a while has passed with nothing to do after an
    /// item: not before the first, and once for each time it is idle.
    #[test]
    fn idle_is_called_once_nothing_was_asked_for_a_while_after_an_item() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::mpsc::channel;
        use std::time::{Duration, Instant};
        let idled = Arc::new(AtomicUsize::new(0));
        let (tx, rx) = channel();
        let counted = idled.clone();
        let work = OneAtATime::with_idle(Duration::from_millis(100), move || {
            counted.fetch_add(1, Ordering::SeqCst);
        }, move |n: u32| tx.send(n).unwrap());
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(idled.load(Ordering::SeqCst), 0, "idle before any item");
        let wait_for = |n: usize| {
            let start = Instant::now();
            while idled.load(Ordering::SeqCst) < n && start.elapsed() < Duration::from_secs(10) {
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        for (k, n) in [1u32, 2].into_iter().enumerate() {
            let asked = Instant::now();
            work.ask(0, n);
            assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(n));
            wait_for(k + 1);
            assert_eq!(idled.load(Ordering::SeqCst), k + 1, "not idle after item {n}");
            assert!(asked.elapsed() >= Duration::from_millis(100), "idle at once");
        }
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(idled.load(Ordering::SeqCst), 2, "idle again with no item between");
    }

    #[test]
    fn the_images_after_one_that_panics_are_still_decoded() {
        use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
        use std::time::Duration;
        let work = OneAtATime::new(|(n, tx): (u32, Sender<u32>)| {
            if n == 0 {
                panic!("a decoder falling over a broken image");
            }
            tx.send(n).unwrap();
        });
        let (tx, rx) = channel();
        work.ask(1, (0, tx));
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Err(RecvTimeoutError::Disconnected), "its asker is told it is not decoded");
        for n in 1..=2 {
            let (tx, rx) = channel();
            work.ask(n as u64, (n, tx));
            assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(n), "the next ones are decoded");
        }
    }

    /// A thread that panics holding the drives' threads or the items one
    /// waits with leaves the lock poisoned: asking, forgetting and letting
    /// go go on, and the items are still worked on (#570).
    #[test]
    fn items_are_still_worked_on_once_a_panic_poisoned_their_locks() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (done_tx, done_rx) = channel();
        let done_tx = Mutex::new(done_tx);
        let lanes = Lanes::new(move |n: u32| done_tx.lock().unwrap().send(n).unwrap());
        lanes.ask(Path::new(r"C:\Work\a.txt"), 1, 1);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(1));
        poison(&lanes.lanes);
        poison(&lanes.lanes.lock().unwrap_or_else(|e| e.into_inner())["c:"].next.0);
        lanes.ask(Path::new(r"C:\Work\b.txt"), 1, 2);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(2), "worked on");
        lanes.ask(Path::new(r"D:\Work\c.txt"), 2, 3);
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(3), "on another drive too");
        lanes.forget(1);
        drop(lanes);
    }

    #[test]
    fn an_image_no_longer_waited_for_is_not_decoded() {
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (started_tx, started_rx) = channel();
        let (go_tx, go_rx) = channel::<()>();
        let (done_tx, done_rx) = channel();
        let work = OneAtATime::new(move |(from, n): (u64, u32)| {
            if n == 0 {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            }
            done_tx.send((from, n)).unwrap();
        });
        work.ask(1, (1, 0));
        started_rx.recv_timeout(Duration::from_secs(10)).expect("the first image is being decoded");
        work.ask(2, (2, 1));
        work.ask(3, (3, 2));
        work.ask(4, (4, 3));
        // The second inspector goes on to a text file, or is closed.
        work.forget(2);
        go_tx.send(()).unwrap();
        let done: Vec<(u64, u32)> = (0..3).map(|_| done_rx.recv_timeout(Duration::from_secs(10)).expect("decoded")).collect();
        assert_eq!(done, [(1, 0), (3, 2), (4, 3)], "the second one's is not decoded; the others' are, in turn");
    }

    /// What waits to be done on the thread of `root`.
    fn waiting<J: Send + Clone + 'static>(lanes: &Lanes<J>, root: &str) -> Vec<(u64, J)> {
        lanes.lanes.lock().unwrap()[root].next.0.lock().unwrap().0.iter().map(|(from, (_, j))| (*from, j.clone())).collect()
    }

    /// Each item is worked on with the end of the process held off: one on
    /// Google Drive's drive asked as the process ends would leave it behind
    /// for good (#548).
    #[test]
    fn items_are_worked_on_with_the_end_of_the_process_held_off() {
        use std::path::PathBuf;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let file = std::env::temp_dir().join(format!("filer_lane_held_off_{}.txt", std::process::id()));
        let (done_tx, done_rx) = channel::<PathBuf>();
        let done_tx = Mutex::new(done_tx);
        let lanes = Lanes::new(move |p: PathBuf| done_tx.lock().unwrap().send(p).unwrap());
        let f = file.clone();
        let (held, worked) = crate::platform::held_off(&file, move || {
            lanes.ask(&f, 1, f.clone());
            done_rx.recv_timeout(Duration::from_secs(10))
        });
        assert!(held, "not held off");
        assert_eq!(worked, Ok(file));
    }

    #[test]
    fn reading_again_and_again_on_a_drive_that_does_not_answer_starts_no_more_threads() {
        use std::path::PathBuf;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (release, held) = channel::<()>();
        let held = Mutex::new(held);
        let (started_tx, started_rx) = channel::<PathBuf>();
        let started_tx = Mutex::new(started_tx);
        let (done_tx, done_rx) = channel::<PathBuf>();
        let done_tx = Mutex::new(done_tx);
        let lanes = Lanes::new(move |p: PathBuf| {
            if root_of(&p) == r"\\nas" {
                started_tx.lock().unwrap().send(p.clone()).unwrap();
                let _ = held.lock().unwrap().recv();
            }
            done_tx.lock().unwrap().send(p).unwrap();
        });
        let nas = |n: u32| PathBuf::from(format!(r"\\NAS\share\{n}.txt"));
        // Key repeat on a server that does not answer: the first one is
        // being read, the others give way to the last.
        lanes.ask(&nas(0), 1, nas(0));
        assert_eq!(started_rx.recv_timeout(Duration::from_secs(10)), Ok(nas(0)), "the first one is being read");
        for n in 1..50 {
            lanes.ask(&nas(n), 1, nas(n));
        }
        assert_eq!(waiting(&lanes, r"\\nas"), [(1, nas(49))], "only the last one waits");
        // Another inspector, on a local drive, does not wait for it.
        lanes.ask(Path::new(r"C:\Work\a.txt"), 2, PathBuf::from(r"C:\Work\a.txt"));
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(PathBuf::from(r"C:\Work\a.txt")));
        assert_eq!(lanes.lanes.lock().unwrap().len(), 2, "a thread for each drive");
        release.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(nas(0)));
        assert_eq!(started_rx.recv_timeout(Duration::from_secs(10)), Ok(nas(49)), "one reading at a time on the server");
        release.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok(nas(49)));
    }

    #[test]
    fn asking_on_another_drive_drops_what_was_waited_for_on_the_first() {
        use std::path::PathBuf;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (started_tx, started_rx) = channel::<()>();
        let (go_tx, go_rx) = channel::<()>();
        let (started_tx, go_rx) = (Mutex::new(started_tx), Mutex::new(go_rx));
        let (done_tx, done_rx) = channel::<(u64, PathBuf)>();
        let done_tx = Mutex::new(done_tx);
        let lanes = Lanes::new(move |(from, p): (u64, PathBuf)| {
            if p.ends_with("first") {
                started_tx.lock().unwrap().send(()).unwrap();
                go_rx.lock().unwrap().recv().unwrap();
            }
            done_tx.lock().unwrap().send((from, p)).unwrap();
        });
        let ask = |from: u64, p: &str| lanes.ask(Path::new(p), from, (from, PathBuf::from(p)));
        ask(1, r"D:\first");
        started_rx.recv_timeout(Duration::from_secs(10)).expect("the first one is being read");
        ask(2, r"D:\b");
        assert_eq!(waiting(&lanes, "d:"), [(2, (2, PathBuf::from(r"D:\b")))]);
        ask(2, r"E:\c");
        // D: is still on the first one: nothing is left there to read.
        assert_eq!(waiting(&lanes, "d:"), [], "D:\\b is not read");
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok((2, PathBuf::from(r"E:\c"))));
        go_tx.send(()).unwrap();
        assert_eq!(done_rx.recv_timeout(Duration::from_secs(10)), Ok((1, PathBuf::from(r"D:\first"))));
    }

    #[test]
    fn work_of_a_generation_passed_is_no_longer_wanted() {
        let gen = Generation::default();
        let asked = gen.now();
        assert!(!gen.passed(asked));
        gen.advance();
        assert!(gen.passed(asked));
        gen.set(7);
        assert!(gen.clone().passed(asked) && !gen.passed(7), "shared by its clones");
    }
}
