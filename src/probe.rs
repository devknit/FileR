//! Whether paths are folders, files or gone, found out off the UI thread.
//! A disconnected network drive or a sleeping disk can take seconds (or
//! longer) to answer; what is drawn every frame (recent places, bookmarks,
//! the standard places) asks here and never waits. Each drive (or server)
//! is asked on a thread of its own, so a drive that does not answer holds
//! up only its own paths. The paths drawn in the last frame are asked again
//! there as their answers get old, drawn or not, and a frame is asked for
//! only when an answer changed (#533).

use crate::background::root_of;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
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
    /// The frame (of the main window) it was last asked for in: one asked
    /// for in the last frame drawn is on screen until another is drawn.
    drawn: u64,
}

type Check = Arc<dyn Fn(&Path) -> Kind + Send + Sync>;

pub struct Probe {
    /// What is known of each path, shared with the drives' threads (used
    /// on once a panic poisoned the lock, #570).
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
    /// again in the background once the answer is older than `fresh_for`,
    /// and so on while it stays on screen (asked for in the last frame
    /// drawn), drawn or not.
    pub fn kind(&self, path: &Path) -> Option<Kind> {
        let frame = frame_of(&self.ctx);
        let mut known = self.known.lock().unwrap_or_else(|e| e.into_inner());
        let k = known.entry(path.to_path_buf()).or_default();
        k.drawn = frame;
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

    /// Asks `path` on the thread of its drive. The thread also asks again
    /// the paths of its drive on screen as their answers get old (the app
    /// draws nothing while nothing changes), and asks for a frame only for
    /// an answer that changed.
    fn ask(&self, path: &Path) {
        let root = root_of(path);
        let mut queues = self.queues.lock().unwrap();
        let tx = queues.entry(root.clone()).or_insert_with(|| {
            let (tx, rx) = channel::<PathBuf>();
            let (known, ctx, check, fresh_for) = (self.known.clone(), self.ctx.clone(), self.check.clone(), self.fresh_for);
            std::thread::spawn(move || {
                let mut wait = fresh_for;
                loop {
                    let mut paths = match rx.recv_timeout(wait) {
                        Ok(p) => vec![p],
                        Err(RecvTimeoutError::Timeout) => Vec::new(),
                        Err(RecvTimeoutError::Disconnected) => return,
                    };
                    let frame = frame_of(&ctx);
                    paths.extend(take_due(&mut known.lock().unwrap_or_else(|e| e.into_inner()), &root, frame, fresh_for));
                    for p in paths {
                        // Held off the end of the process (#548); not
                        // asked once it is ending.
                        let Some(ask) = crate::platform::path_ask(&p) else { return };
                        let kind = check(&p);
                        drop(ask);
                        let changed = known.lock().unwrap_or_else(|e| e.into_inner()).get_mut(&p).is_some_and(|k| {
                            let changed = k.kind != Some(kind);
                            k.kind = Some(kind);
                            k.checked = Some(Instant::now());
                            k.asked = false;
                            changed
                        });
                        if changed {
                            ctx.request_repaint();
                        }
                    }
                    let frame = frame_of(&ctx);
                    wait = next_due(&known.lock().unwrap_or_else(|e| e.into_inner()), &root, frame, fresh_for);
                }
            });
            tx
        });
        let _ = tx.send(path.to_path_buf());
    }
}

/// The frame the main window draws, or drew last (the other windows are
/// drawn in its frames).
fn frame_of(ctx: &egui::Context) -> u64 {
    ctx.cumulative_pass_nr_for(egui::ViewportId::ROOT)
}

/// Whether `k` is on screen: asked for in the last frame drawn (or in the
/// one being drawn).
fn on_screen(k: &Known, frame: u64) -> bool {
    k.drawn + 1 >= frame
}

/// The paths on `root` on screen whose answers are `fresh_for` old, taken
/// for asked.
fn take_due(known: &mut HashMap<PathBuf, Known>, root: &str, frame: u64, fresh_for: Duration) -> Vec<PathBuf> {
    let now = Instant::now();
    let mut due = Vec::new();
    for (p, k) in known.iter_mut() {
        if !k.asked && on_screen(k, frame) && k.checked.is_some_and(|t| now.saturating_duration_since(t) >= fresh_for) && root_of(p) == root {
            k.asked = true;
            due.push(p.clone());
        }
    }
    due
}

/// How long until a path on `root` on screen is to be asked again; at most
/// `fresh_for` (one drawn again later is then seen).
fn next_due(known: &HashMap<PathBuf, Known>, root: &str, frame: u64, fresh_for: Duration) -> Duration {
    let now = Instant::now();
    known
        .iter()
        .filter(|(p, k)| !k.asked && on_screen(k, frame) && root_of(p) == root)
        .filter_map(|(_, k)| k.checked.map(|t| (t + fresh_for).saturating_duration_since(now)))
        .min()
        .map_or(fresh_for, |d| d.min(fresh_for))
}

fn kind_of(path: &Path) -> Kind {
    match std::fs::metadata(crate::fsutil::exact(path)) {
        Ok(m) if m.is_dir() => Kind::Folder,
        Ok(_) => Kind::File,
        Err(_) => Kind::Missing,
    }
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

    /// A thread that panics holding what is known leaves it poisoned: paths
    /// are still asked, and their answers taken (#570).
    #[test]
    fn paths_are_still_found_out_once_a_panic_poisoned_what_is_known() {
        let probe = Probe::with(&egui::Context::default(), Duration::from_secs(60), Arc::new(|_: &Path| Kind::File));
        crate::background::poison(&probe.known);
        assert_eq!(wait_for(&probe, Path::new(r"C:\Work\a.txt")), Some(Kind::File));
    }

    /// A place is asked with the end of the process held off (a place on
    /// Google Drive's drive asked as the process ends leaves it behind for
    /// good, #548).
    #[test]
    fn a_place_is_asked_with_the_end_of_the_process_held_off() {
        let dir = std::env::temp_dir().join(format!("filer_probe_held_off_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.clone();
        let (held, kind) = crate::platform::held_off(&dir, move || wait_for(&Probe::new(&egui::Context::default()), &d));
        assert!(held, "not held off");
        assert_eq!(kind, Some(Kind::Folder));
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

    /// Draws the frames asked for, as eframe does (an immediate repaint is
    /// two frames).
    fn draw_asked(ctx: &egui::Context) {
        for _ in 0..4 {
            if ctx.has_requested_repaint() {
                let _ = ctx.run(egui::RawInput::default(), |_| {});
            }
        }
    }

    /// Whether a frame is asked for within `within`.
    fn frame_asked_within(ctx: &egui::Context, within: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < within {
            if ctx.has_requested_repaint() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        ctx.has_requested_repaint()
    }

    #[test]
    fn a_place_on_screen_is_asked_again_undrawn_and_a_frame_asked_for_only_as_it_changes() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let ctx = egui::Context::default();
        let answer = Arc::new(Mutex::new(Kind::Folder));
        let asked = Arc::new(AtomicUsize::new(0));
        let check: Check = {
            let (answer, asked) = (answer.clone(), asked.clone());
            Arc::new(move |_: &Path| {
                asked.fetch_add(1, Ordering::SeqCst);
                *answer.lock().unwrap()
            })
        };
        let fresh_for = Duration::from_millis(200);
        let probe = Probe::with(&ctx, fresh_for, check);
        let place = Path::new(r"C:\Users\someone\Music");
        // A frame of the window, drawing the place (as the sidebar does) or
        // not (it is no longer shown).
        let draw = |with: bool| {
            let _ = ctx.run(egui::RawInput::default(), |_| {
                if with {
                    let _ = probe.kind(place);
                }
            });
        };
        // The first frames of the window (a new one asks for two), so that a
        // frame asked for is one asked by the answer.
        draw(false);
        draw_asked(&ctx);
        assert!(!ctx.has_requested_repaint());
        draw(true);
        assert!(frame_asked_within(&ctx, Duration::from_secs(5)), "the first answer asks for no frame");
        draw(true);
        draw_asked(&ctx);
        assert_eq!(probe.kind(place), Some(Kind::Folder));
        // Drawn now and then as the app is used, then left alone: asked
        // again all the while, the answers the same asking for no frame.
        let mut frames = 0;
        for n in 0..10 {
            std::thread::sleep(Duration::from_millis(150));
            if n < 3 {
                draw(true);
            }
            if ctx.has_requested_repaint() {
                frames += 1;
                draw_asked(&ctx);
            }
        }
        let asked_alone = asked.load(Ordering::SeqCst);
        std::thread::sleep(fresh_for * 4);
        let asked_alone = asked.load(Ordering::SeqCst) - asked_alone;
        assert_eq!(frames, 0, "answers the same ask for frames");
        assert!(asked_alone >= 2, "asked {asked_alone} times in {:?} undrawn", fresh_for * 4);
        // Gone: a frame is asked for undrawn, and it shows so.
        *answer.lock().unwrap() = Kind::Missing;
        assert!(frame_asked_within(&ctx, fresh_for * 5), "gone, no frame asked for");
        draw(true);
        draw_asked(&ctx);
        assert_eq!(probe.kind(place), Some(Kind::Missing));
        // No longer drawn (two frames without it): no longer asked.
        draw(false);
        draw(false);
        draw_asked(&ctx);
        std::thread::sleep(fresh_for * 2);
        let before = asked.load(Ordering::SeqCst);
        std::thread::sleep(fresh_for * 4);
        assert_eq!(asked.load(Ordering::SeqCst), before, "asked again though no longer drawn");
    }

    #[test]
    fn paths_are_grouped_by_their_drive_or_server() {
        assert_eq!(root_of(Path::new(r"C:\Work\a")), "c:");
        assert_eq!(root_of(Path::new(r"\\NAS\Share\a")), r"\\nas");
        assert_eq!(root_of(Path::new("c:/x")), "c:");
    }
}
