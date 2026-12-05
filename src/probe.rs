//! Whether paths are folders, files or gone, found out off the UI thread.
//! A disconnected network drive or a sleeping disk can take seconds (or
//! longer) to answer; what is drawn every frame (recent places, bookmarks,
//! the standard places) asks here and never waits. Each drive (or server)
//! is asked on a thread of its own, so a drive that does not answer holds
//! up only its own paths.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
    Missing,
}

#[derive(Default)]
struct Known {
    kind: Option<Kind>,
    checked: Option<Instant>,
    asked: bool,
}

type Check = Arc<dyn Fn(&Path) -> Kind + Send + Sync>;

pub struct Probe {
    known: Arc<Mutex<HashMap<PathBuf, Known>>>,
    queues: Mutex<HashMap<String, Sender<PathBuf>>>,
    ctx: egui::Context,
    fresh_for: Duration,
    check: Check,
}

impl Probe {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with(ctx, Duration::from_secs(5), Arc::new(|p: &Path| kind_of(p)))
    }

    fn with(ctx: &egui::Context, fresh_for: Duration, check: Check) -> Self {
        Self { known: Arc::default(), queues: Mutex::default(), ctx: ctx.clone(), fresh_for, check }
    }

    /// What `path` is, as last found out (None until then). It is asked
    /// again in the background once the answer is older than `fresh_for`.
    pub fn kind(&self, path: &Path) -> Option<Kind> {
        let mut known = self.known.lock().unwrap();
        let k = known.entry(path.to_path_buf()).or_default();
        let stale = k.checked.is_none_or(|t| t.elapsed() > self.fresh_for);
        let kind = k.kind;
        if stale && !k.asked {
            k.asked = true;
            drop(known);
            self.ask(path);
        }
        kind
    }

    /// Not known to be anything but a folder (shown until found otherwise).
    pub fn may_be_folder(&self, path: &Path) -> bool {
        matches!(self.kind(path), None | Some(Kind::Folder))
    }

    /// Not known to be gone.
    pub fn may_exist(&self, path: &Path) -> bool {
        self.kind(path) != Some(Kind::Missing)
    }

    fn ask(&self, path: &Path) {
        let root = root_of(path);
        let mut queues = self.queues.lock().unwrap();
        let tx = queues.entry(root).or_insert_with(|| {
            let (tx, rx) = channel::<PathBuf>();
            let (known, ctx, check) = (self.known.clone(), self.ctx.clone(), self.check.clone());
            std::thread::spawn(move || {
                for p in rx {
                    let kind = check(&p);
                    if let Some(k) = known.lock().unwrap().get_mut(&p) {
                        k.kind = Some(kind);
                        k.checked = Some(Instant::now());
                        k.asked = false;
                    }
                    ctx.request_repaint();
                }
            });
            tx
        });
        let _ = tx.send(path.to_path_buf());
    }
}

fn kind_of(path: &Path) -> Kind {
    match std::fs::metadata(path) {
        Ok(m) if m.is_dir() => Kind::Folder,
        Ok(_) => Kind::File,
        Err(_) => Kind::Missing,
    }
}

/// The drive ("C:") or server ("\\nas") a path is on, lower case.
fn root_of(path: &Path) -> String {
    let s = path.to_string_lossy().replace('/', "\\").to_lowercase();
    if let Some(rest) = s.strip_prefix("\\\\") {
        let server = rest.split('\\').next().unwrap_or("");
        return format!("\\\\{server}");
    }
    s.chars().take(2).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wait_for(probe: &Probe, path: &Path) -> Option<Kind> {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(5) {
            if let Some(k) = probe.kind(path) {
                return Some(k);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        None
    }

    #[test]
    fn paths_are_found_out_without_waiting() {
        let dir = std::env::temp_dir().join(format!("filer_probe_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let probe = Probe::new(&egui::Context::default());
        assert_eq!(probe.kind(&dir), None, "not known yet");
        assert!(probe.may_be_folder(&dir) && probe.may_exist(&dir), "shown until found otherwise");
        assert_eq!(wait_for(&probe, &dir), Some(Kind::Folder));
        assert_eq!(wait_for(&probe, &file), Some(Kind::File));
        assert!(!probe.may_be_folder(&file));
        assert_eq!(wait_for(&probe, &dir.join("gone")), Some(Kind::Missing));
        assert!(!probe.may_exist(&dir.join("gone")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_drive_that_does_not_answer_holds_up_only_its_own_paths() {
        let (release, held) = channel::<()>();
        let held = Mutex::new(held);
        let check: Check = Arc::new(move |p: &Path| {
            if root_of(p) == "z:" {
                let _ = held.lock().unwrap().recv();
            }
            Kind::Folder
        });
        let probe = Probe::with(&egui::Context::default(), Duration::from_secs(5), check);
        let start = Instant::now();
        assert_eq!(probe.kind(Path::new(r"Z:\Share")), None);
        assert!(start.elapsed() < Duration::from_millis(100), "the UI does not wait");
        assert_eq!(wait_for(&probe, Path::new(r"C:\Work")), Some(Kind::Folder));
        assert_eq!(wait_for(&probe, Path::new(r"\\nas\share")), Some(Kind::Folder));
        assert_eq!(probe.kind(Path::new(r"Z:\Share")), None, "still being asked");
        release.send(()).unwrap();
        assert_eq!(wait_for(&probe, Path::new(r"Z:\Share")), Some(Kind::Folder));
    }

    #[test]
    fn paths_are_grouped_by_their_drive_or_server() {
        assert_eq!(root_of(Path::new(r"C:\Work\a")), "c:");
        assert_eq!(root_of(Path::new(r"\\NAS\Share\a")), r"\\nas");
        assert_eq!(root_of(Path::new("c:/x")), "c:");
    }
}
