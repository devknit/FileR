//! Background file operations (copy / move / recycle / delete) with progress
//! reporting and cancellation. Name conflicts never overwrite: the target is
//! renamed to `name (2)`, `name (3)`, ...

use crate::fsutil;
use crate::i18n::tr;
use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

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
    let b = BUSY.lock().ok()?;
    if b.is_empty() {
        return None;
    }
    b.iter().find(|(p, ..)| p == path).or_else(|| b.iter().find(|(p, ..)| path.starts_with(p))).map(|(_, f, r)| (*f, *r))
}

pub struct Job {
    pub id: u64,
    pub kind: OpKind,
    pub count: usize,
    pub progress: Arc<Mutex<Progress>>,
    pub cancel: Arc<AtomicBool>,
}

impl Job {
    /// The items this job works on, with how far along each is.
    pub fn busy(&self) -> Vec<(PathBuf, f32, Role)> {
        let p = self.progress.lock().unwrap();
        p.busy.iter().filter(|b| b.active && !b.cancel).map(|b| (b.path.clone(), b.fraction(), b.role)).collect()
    }


    /// Every item of the job (by its source), in order, finished ones too
    /// (the list keeps its rows where they are).
    pub fn items(&self) -> Vec<JobItem> {
        let p = self.progress.lock().unwrap();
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
        let mut p = self.progress.lock().unwrap();
        let items: Vec<usize> = p.busy.iter().filter(|b| b.active && (b.path == path || path.starts_with(&b.path))).map(|b| b.item).collect();
        for b in p.busy.iter_mut() {
            if items.contains(&b.item) {
                b.cancel = true;
            }
        }
        !items.is_empty()
    }

    pub fn fraction(&self) -> f32 {
        let p = self.progress.lock().unwrap();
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
    let progress = Arc::new(Mutex::new(Progress::default()));
    let cancel = Arc::new(AtomicBool::new(false));
    let count = sources.len();
    let mut worker = Worker {
        progress: progress.clone(),
        cancel: cancel.clone(),
        ctx,
        last_repaint: Instant::now(),
        current: Vec::new(),
    };
    std::thread::spawn(move || {
        match kind {
            OpKind::Copy | OpKind::Move => {
                if let Some(dest) = dest {
                    worker.transfer(&sources, &dest, kind == OpKind::Move);
                }
            }
            OpKind::Trash => worker.trash(&sources),
            OpKind::Delete => worker.delete(&sources),
        }
        worker.progress.lock().unwrap().finished = true;
        worker.ctx.request_repaint();
    });
    Job {
        id: NEXT_JOB.fetch_add(1, Ordering::Relaxed),
        kind,
        count,
        progress,
        cancel,
    }
}

struct Worker {
    progress: Arc<Mutex<Progress>>,
    cancel: Arc<AtomicBool>,
    ctx: egui::Context,
    last_repaint: Instant,
    /// Indices in `Progress::busy` of the item being worked on.
    current: Vec<usize>,
}

impl Worker {
    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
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
    fn mark_busy(&self, paths: &[(&Path, Role)], total: u64) -> Vec<usize> {
        let mut p = self.progress.lock().unwrap();
        let item = p.busy.iter().map(|b| b.item + 1).max().unwrap_or(0);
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

    /// Counts what is to be copied; returns the bytes of each source.
    fn scan(&mut self, sources: &[PathBuf]) -> Vec<u64> {
        let (mut items, mut bytes) = (0u64, 0u64);
        let mut each = Vec::with_capacity(sources.len());
        for s in sources {
            let mut b = 0u64;
            for e in walkdir::WalkDir::new(s).follow_links(false).into_iter().flatten() {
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
        let mut pending: Vec<(PathBuf, PathBuf)> = Vec::new();
        for src in sources {
            if self.cancelled() {
                return;
            }
            let Some(name) = src.file_name() else { continue };
            if mv && src.parent() == Some(dest) {
                continue;
            }
            if dest.starts_with(src) {
                self.error(src, tr("error.into_itself"));
                continue;
            }
            let is_dir = fs::symlink_metadata(src)
                .map(|m| fsutil::is_dir_md(&m))
                .unwrap_or(false);
            let target = fsutil::unique_target(dest, &name.to_string_lossy(), is_dir);
            if mv && fs::rename(src, &target).is_ok() {
                self.add_item();
                continue;
            }
            pending.push((src.clone(), target));
        }

        let srcs: Vec<PathBuf> = pending.iter().map(|(s, _)| s.clone()).collect();
        let sizes = self.scan(&srcs);
        // Every item waits with an empty bar until its turn.
        let from = if mv { Role::MoveFrom } else { Role::CopyFrom };
        let ids: Vec<Vec<usize>> = pending
            .iter()
            .zip(sizes.iter().chain(std::iter::repeat(&0)))
            .map(|((s, t), &n)| self.mark_busy(&[(s, from), (t, Role::Target)], n))
            .collect();

        for ((src, target), ids) in pending.into_iter().zip(ids) {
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
            let ok = self.copy_tree(&src, &target);
            // Called off while copying: what was copied goes; the source
            // stays.
            if self.item_cancelled(None) {
                let _ = match fs::symlink_metadata(&target) {
                    Ok(m) if m.is_dir() => fs::remove_dir_all(&target),
                    Ok(_) => fs::remove_file(&target),
                    Err(e) => Err(e),
                };
                self.drop_rest(&ids);
                self.finish_busy(&ids);
                continue;
            }
            if !ok {
                self.fail_busy(&ids);
            }
            // A move is done once the source is gone.
            if mv && ok && !self.cancelled() {
                let r = match fs::symlink_metadata(&src) {
                    Ok(m) if m.is_dir() => fs::remove_dir_all(&src),
                    _ => fs::remove_file(&src),
                };
                if let Err(e) = r {
                    self.error(&src, e);
                    self.fail_busy(&ids);
                }
            }
            self.finish_busy(&ids);
        }
    }

    fn copy_tree(&mut self, src: &Path, dst: &Path) -> bool {
        if self.cancelled() || self.item_cancelled(None) {
            return false;
        }
        let md = match fs::symlink_metadata(src) {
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
        if md.is_dir() {
            if let Err(e) = fs::create_dir(dst) {
                self.error(dst, e);
                return false;
            }
            self.add_item();
            let rd = match fs::read_dir(src) {
                Ok(rd) => rd,
                Err(e) => {
                    self.error(src, e);
                    return false;
                }
            };
            let mut ok = true;
            for e in rd.flatten() {
                if !self.copy_tree(&e.path(), &dst.join(e.file_name())) {
                    ok = false;
                }
            }
            ok
        } else {
            self.copy_file(src, dst, &md)
        }
    }

    fn copy_file(&mut self, src: &Path, dst: &Path, md: &fs::Metadata) -> bool {
        let mut reader = match File::open(src) {
            Ok(f) => f,
            Err(e) => {
                self.error(src, e);
                return false;
            }
        };
        let mut writer = match OpenOptions::new().write(true).create_new(true).open(dst) {
            Ok(f) => f,
            Err(e) => {
                self.error(dst, e);
                return false;
            }
        };
        let mut buf = vec![0u8; 1 << 20];
        loop {
            if self.cancelled() || self.item_cancelled(None) {
                drop(writer);
                let _ = fs::remove_file(dst);
                return false;
            }
            let n = match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) => {
                    self.error(src, e);
                    drop(writer);
                    let _ = fs::remove_file(dst);
                    return false;
                }
            };
            if let Err(e) = writer.write_all(&buf[..n]) {
                self.error(dst, e);
                drop(writer);
                let _ = fs::remove_file(dst);
                return false;
            }
            self.add_bytes(n as u64);
        }
        if let Ok(m) = md.modified() {
            let _ = writer.set_modified(m);
        }
        drop(writer);
        let _ = fs::set_permissions(dst, md.permissions());
        self.add_item();
        true
    }

    fn trash(&mut self, sources: &[PathBuf]) {
        self.progress.lock().unwrap().total_items = sources.len() as u64;
        let ids: Vec<Vec<usize>> = sources.iter().map(|s| self.mark_busy(&[(s, Role::Remove)], 0)).collect();
        for (s, ids) in sources.iter().zip(ids) {
            if self.cancelled() {
                return;
            }
            if self.item_cancelled(Some(&ids)) {
                self.finish_busy(&ids);
                self.add_item();
                continue;
            }
            self.set_current(s);
            if let Err(e) = trash::delete(s) {
                let (code, text) = match &e {
                    trash::Error::Os { code, description } => (Some(*code as u32), description.clone()),
                    other => (None, other.to_string()),
                };
                let reason = code.map_or(text, |c| format!("0x{c:08X}"));
                // In use or not allowed: deleting it for good would fail too.
                const IN_USE: [u32; 5] = [0x8027_0027, 0x8027_0028, 0x8007_0020, 0x8007_0021, 0x8007_0005];
                if fs::symlink_metadata(s).is_err() || code.is_some_and(|c| IN_USE.contains(&c)) {
                    self.error(s, crate::i18n::trf("job.not_trashed", &[("code", &reason)]));
                } else {
                    // Still there: the Recycle Bin refused it (a path too
                    // long for the shell, a drive without a Recycle Bin...).
                    self.progress.lock().unwrap().not_trashed.push((s.clone(), reason));
                }
            }
            self.finish_busy(&ids);
            self.add_item();
        }
    }

    fn delete(&mut self, sources: &[PathBuf]) {
        self.progress.lock().unwrap().total_items = sources.len() as u64;
        let ids: Vec<Vec<usize>> = sources.iter().map(|s| self.mark_busy(&[(s, Role::Remove)], 0)).collect();
        for (s, ids) in sources.iter().zip(ids) {
            if self.cancelled() {
                return;
            }
            if self.item_cancelled(Some(&ids)) {
                self.finish_busy(&ids);
                self.add_item();
                continue;
            }
            self.set_current(s);
            let r = match fs::symlink_metadata(s) {
                Ok(m) if m.is_dir() => fs::remove_dir_all(s),
                Ok(m) => {
                    if m.permissions().readonly() {
                        let mut p = m.permissions();
                        #[allow(clippy::permissions_set_readonly_false)]
                        p.set_readonly(false);
                        let _ = fs::set_permissions(s, p);
                    }
                    fs::remove_file(s)
                }
                Err(e) => Err(e),
            };
            if let Err(e) = r {
                self.error(s, e);
            }
            self.finish_busy(&ids);
            self.add_item();
        }
    }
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

        // Copying again must not overwrite: it creates "src (2)".
        let job = start(OpKind::Copy, vec![src.clone()], Some(dst.clone()), ctx.clone());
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
}
