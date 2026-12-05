//! Background calculation of the Folders / Files / Size columns for folders.

use crate::fsutil;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver};
use std::sync::{Arc, Condvar, Mutex};

#[derive(Clone, Copy, Debug, Default)]
pub struct Stat {
    pub dirs: usize,
    pub files: usize,
    /// Total size of everything below the folder (None while unknown / disabled).
    pub size: Option<u64>,
}

#[derive(Default)]
struct Queue {
    items: Mutex<Vec<(PathBuf, bool)>>,
    cv: Condvar,
}

pub struct FolderStats {
    map: HashMap<PathBuf, Option<Stat>>,
    queue: Arc<Queue>,
    rx: Receiver<(PathBuf, Stat)>,
}

impl FolderStats {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with_workers(ctx, 2)
    }

    fn with_workers(ctx: &egui::Context, workers: usize) -> Self {
        let (tx, rx) = channel();
        let queue = Arc::new(Queue::default());
        for _ in 0..workers {
            let q = queue.clone();
            let tx = tx.clone();
            let ctx = ctx.clone();
            std::thread::spawn(move || loop {
                let (path, sizes) = {
                    let mut items = q.items.lock().unwrap();
                    loop {
                        if let Some(it) = items.pop() {
                            break it;
                        }
                        items = q.cv.wait(items).unwrap();
                    }
                };
                let stat = compute(&path, sizes);
                if tx.send((path, stat)).is_err() {
                    return;
                }
                ctx.request_repaint();
            });
        }
        Self {
            map: HashMap::new(),
            queue,
            rx,
        }
    }

    pub fn poll(&mut self) {
        while let Ok((p, s)) = self.rx.try_recv() {
            self.map.insert(p, Some(s));
        }
    }

    /// Stat of a folder; schedules calculation the first time it is asked for.
    pub fn get(&mut self, path: &Path, sizes: bool) -> Option<Stat> {
        if let Some(s) = self.map.get(path) {
            return *s;
        }
        self.map.insert(path.to_path_buf(), None);
        let mut q = self.queue.items.lock().unwrap();
        q.push((path.to_path_buf(), sizes));
        // The oldest let go of: no longer taken for asked, so that they are
        // asked for again when shown (they would stay blank otherwise).
        if q.len() > 3000 {
            for (p, _) in q.drain(..1500) {
                self.map.remove(&p);
            }
        }
        self.queue.cv.notify_one();
        None
    }

    pub fn clear(&mut self) {
        self.map.clear();
    }
}

fn compute(path: &Path, sizes: bool) -> Stat {
    let mut stat = Stat::default();
    if let Ok(rd) = std::fs::read_dir(path) {
        for e in rd.flatten() {
            match e.metadata() {
                Ok(m) if fsutil::is_dir_md(&m) => stat.dirs += 1,
                Ok(_) => stat.files += 1,
                Err(_) => {}
            }
        }
    }
    if sizes && local_fixed(path) {
        let mut total = 0u64;
        for e in walkdir::WalkDir::new(path).follow_links(false).into_iter().flatten() {
            if e.file_type().is_file() {
                total += e.metadata().map(|m| m.len()).unwrap_or(0);
            }
        }
        stat.size = Some(total);
    }
    stat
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

    #[test]
    fn folders_let_go_of_from_a_long_queue_are_asked_for_again() {
        // No workers: the queue only grows.
        let mut stats = FolderStats::with_workers(&egui::Context::default(), 0);
        let path = |i: usize| PathBuf::from(format!("C:/nowhere/{i}"));
        for i in 0..3001 {
            assert!(stats.get(&path(i), false).is_none());
        }
        assert_eq!(stats.queue.items.lock().unwrap().len(), 1501);
        assert!(!stats.map.contains_key(&path(0)), "the oldest are let go of");
        assert!(stats.map.contains_key(&path(3000)));
        stats.get(&path(0), false);
        let queued = stats.queue.items.lock().unwrap().iter().any(|(p, _)| *p == path(0));
        assert!(queued, "asked for again");
    }
}
