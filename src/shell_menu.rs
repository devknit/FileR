//! Runs shell context menus and the Properties dialog on their own STA
//! thread. Shell extensions may block for seconds (or forever), so the UI
//! thread only sends requests and polls for results.

use crate::shell::{self, MenuItem, ShellMenu};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::Duration;

#[derive(Clone)]
pub enum Target {
    Items(Vec<PathBuf>),
    Background(PathBuf),
}

enum Job {
    Build { id: u64, hwnd: isize, target: Target },
    Invoke { id: u64, hwnd: isize, cmd: u32 },
    Close { id: u64 },
    Probe { hwnd: isize, target: Target, clsids: Vec<String>, cancel: std::sync::Arc<std::sync::atomic::AtomicBool> },
}

pub enum Reply {
    Ready { token: u64, items: Vec<MenuItem> },
    Failed { token: u64, error: String },
    /// Top-level items one context menu handler adds for the probed target.
    Probed { clsid: String, items: Vec<String> },
    ProbeDone,
}

/// Top-level labels of a menu ("7-Zip ›" for a submenu), for comparing.
fn labels(items: &[MenuItem]) -> Vec<String> {
    items
        .iter()
        .filter(|i| !i.separator)
        .map(|i| if i.submenu.is_empty() { i.text.clone() } else { format!("{} ›", i.text) })
        .collect()
}

/// Items of `with` that `without` lacks, counting duplicates.
fn missing(with: &[String], without: &[String]) -> Vec<String> {
    let mut rest: Vec<&String> = without.iter().collect();
    let mut out = Vec::new();
    for l in with {
        if let Some(i) = rest.iter().position(|r| *r == l) {
            rest.remove(i);
        } else {
            out.push(l.clone());
        }
    }
    out
}

/// Menus are built by one resident STA thread, as Explorer does: the shell
/// extensions stay loaded between menus. Measured: building every menu on a
/// fresh thread unloaded and reloaded all extensions each time, and
/// WorkfoldersShell.dll left one orphaned thread behind per menu.
///
/// A build that does not answer within a second (some extensions block for
/// good -- the PS4 SDK's OrbisNeighborhoodx64.dll does on the build right
/// after a menu is released) is started again on a new resident thread; the
/// blocked one is abandoned. From then on menus are no longer released,
/// which avoids that block (see `ShellMenu::keep_extensions`). Builds never
/// run side by side on purpose: two at the same moment crashed the process
/// in the PS5 SDK's ProsperoTargetManagerx64.dll.
struct Worker {
    tx: Sender<Job>,
}

impl Worker {
    fn spawn(replies: Sender<Reply>, ctx: egui::Context, keep: std::sync::Arc<std::sync::atomic::AtomicBool>) -> Self {
        let (tx, rx) = channel::<Job>();
        let _ = std::thread::Builder::new().name("shell-menu".into()).spawn(move || {
            shell::com_init();
            let mut menus: HashMap<u64, ShellMenu> = HashMap::new();
            // Menus whose command ran: released once the shell had time to
            // finish (dialogs, clipboard), then the clipboard is flushed.
            let mut finishing: Vec<(std::time::Instant, ShellMenu)> = Vec::new();
            let release = |m: ShellMenu| {
                if keep.load(std::sync::atomic::Ordering::SeqCst) {
                    m.keep_extensions();
                } else {
                    drop(m);
                }
            };
            loop {
                match rx.recv_timeout(Duration::from_millis(30)) {
                    Ok(Job::Build { id, hwnd, target }) => {
                        let menu = match &target {
                            Target::Items(paths) => ShellMenu::for_items(hwnd, paths),
                            Target::Background(dir) => ShellMenu::for_background(hwnd, dir),
                        };
                        let reply = match menu {
                            Ok(m) => {
                                let items = m.items.clone();
                                menus.insert(id, m);
                                Reply::Ready { token: id, items }
                            }
                            Err(e) => Reply::Failed { token: id, error: e.message().to_string() },
                        };
                        let _ = replies.send(reply);
                        ctx.request_repaint();
                    }
                    Ok(Job::Invoke { id, hwnd, cmd }) => {
                        if let Some(m) = menus.remove(&id) {
                            if let Err(e) = m.invoke(hwnd, cmd) {
                                let _ = replies.send(Reply::Failed { token: id, error: e.message().to_string() });
                                ctx.request_repaint();
                            }
                            finishing.push((std::time::Instant::now(), m));
                        }
                    }
                    Ok(Job::Close { id }) => {
                        if let Some(m) = menus.remove(&id) {
                            release(m);
                        }
                    }
                    Ok(Job::Probe { hwnd, target, clsids, cancel }) => {
                        // What each handler adds: the menu with it, minus the
                        // menu built while it is refused on this thread. The
                        // shell initializes the handlers itself, and builds
                        // stay one at a time on this thread.
                        let build = |release: &dyn Fn(ShellMenu)| {
                            let m = match &target {
                                Target::Items(paths) => ShellMenu::for_items(hwnd, paths),
                                Target::Background(dir) => ShellMenu::for_background(hwnd, dir),
                            };
                            m.ok().map(|m| {
                                let l = labels(&m.items);
                                release(m);
                                l
                            })
                        };
                        if let Some(full) = build(&release) {
                            for clsid in clsids {
                                // A menu the user asked for goes first.
                                if cancel.load(std::sync::atomic::Ordering::SeqCst) {
                                    break;
                                }
                                let Some(cookie) = crate::shell_block::refuse_on_this_thread(&clsid) else { continue };
                                let without = build(&release);
                                crate::shell_block::revoke(cookie);
                                if let Some(without) = without {
                                    let _ = replies.send(Reply::Probed { clsid, items: missing(&full, &without) });
                                    ctx.request_repaint();
                                }
                                shell::pump_messages();
                            }
                        }
                        let _ = replies.send(Reply::ProbeDone);
                        ctx.request_repaint();
                    }
                    Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {}
                    Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break,
                }
                shell::pump_messages();
                if finishing.iter().any(|(at, _)| at.elapsed() > Duration::from_secs(1)) {
                    // Clipboard data put by a command belongs to this thread.
                    shell::flush_own_clipboard();
                    let (done, rest): (Vec<_>, Vec<_>) = finishing.into_iter().partition(|(at, _)| at.elapsed() > Duration::from_secs(1));
                    finishing = rest;
                    for (_, m) in done {
                        release(m);
                    }
                }
            }
        });
        Self { tx }
    }
}

/// A menu still being built, possibly by several attempts.
struct Pending {
    hwnd: isize,
    target: Target,
    attempts: usize,
    last: std::time::Instant,
}

/// Start another attempt when a build has not answered for this long.
const RETRY_AFTER: Duration = Duration::from_millis(1000);
const MAX_ATTEMPTS: usize = 3;

pub struct MenuService {
    worker: std::rc::Rc<Worker>,
    /// Attempt id -> (menu token, the worker that holds it).
    attempts: HashMap<u64, (u64, std::rc::Rc<Worker>)>,
    /// Menu token -> the attempt that answered.
    shown: HashMap<u64, u64>,
    pending: HashMap<u64, Pending>,
    keep: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Stops a running probe (set when a menu is requested).
    probe_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    replies_tx: Sender<Reply>,
    replies: Receiver<Reply>,
    ctx: egui::Context,
    next: u64,
}

impl MenuService {
    pub fn new(ctx: &egui::Context) -> Self {
        let (replies_tx, replies) = channel();
        let keep = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        Self {
            worker: std::rc::Rc::new(Worker::spawn(replies_tx.clone(), ctx.clone(), keep.clone())),
            attempts: HashMap::new(),
            shown: HashMap::new(),
            pending: HashMap::new(),
            keep,
            probe_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            replies_tx,
            replies,
            ctx: ctx.clone(),
            next: 1,
        }
    }

    /// Starts building a menu; the result arrives through `poll`.
    pub fn request(&mut self, hwnd: isize, target: Target) -> u64 {
        // The probe's current build finishes (well under a second); the rest
        // is skipped so this menu is not held up.
        self.probe_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        let token = self.next;
        self.next += 1;
        self.pending.insert(token, Pending { hwnd, target, attempts: 0, last: std::time::Instant::now() });
        self.attempt(token);
        token
    }

    fn attempt(&mut self, token: u64) {
        let id = self.next;
        self.next += 1;
        let Some(p) = self.pending.get_mut(&token) else { return };
        p.attempts += 1;
        p.last = std::time::Instant::now();
        let _ = self.worker.tx.send(Job::Build { id, hwnd: p.hwnd, target: p.target.clone() });
        self.attempts.insert(id, (token, self.worker.clone()));
    }

    /// Finds out, for each context menu handler, which items it adds to the
    /// menu of `target`. Results arrive through `poll` as `Probed`.
    pub fn probe(&mut self, hwnd: isize, target: Target, clsids: Vec<String>) {
        self.probe_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        self.probe_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _ = self.worker.tx.send(Job::Probe { hwnd, target, clsids, cancel: self.probe_cancel.clone() });
    }

    pub fn invoke(&mut self, token: u64, hwnd: isize, cmd: u32) {
        if let Some(id) = self.shown.remove(&token) {
            if let Some((_, w)) = self.attempts.remove(&id) {
                let _ = w.tx.send(Job::Invoke { id, hwnd, cmd });
            }
        }
    }

    pub fn close(&mut self, token: u64) {
        if let Some(id) = self.shown.remove(&token) {
            if let Some((_, w)) = self.attempts.remove(&id) {
                let _ = w.tx.send(Job::Close { id });
            }
        }
        // Attempts still running are closed when they answer.
        self.pending.remove(&token);
    }

    /// The Properties dialog, from a thread of its own.
    pub fn properties(&mut self, path: PathBuf) {
        let _ = std::thread::Builder::new().name("shell-properties".into()).spawn(move || {
            shell::com_init();
            crate::platform::show_properties(&path);
            let until = std::time::Instant::now() + Duration::from_secs(2);
            while std::time::Instant::now() < until {
                shell::pump_messages();
                std::thread::sleep(Duration::from_millis(20));
            }
        });
    }

    pub fn poll(&mut self) -> Vec<Reply> {
        let mut out = Vec::new();
        let replies: Vec<Reply> = self.replies.try_iter().collect();
        for r in replies {
            let id = match &r {
                Reply::Ready { token, .. } | Reply::Failed { token, .. } => *token,
                Reply::Probed { .. } | Reply::ProbeDone => {
                    out.push(r);
                    continue;
                }
            };
            let Some((token, worker)) = self.attempts.get(&id).cloned() else { continue };
            let wanted = self.pending.contains_key(&token);
            match r {
                Reply::Ready { items, .. } if wanted => {
                    self.pending.remove(&token);
                    self.shown.insert(token, id);
                    out.push(Reply::Ready { token, items });
                }
                Reply::Ready { .. } => {
                    // A late answer for a menu shown or dismissed already.
                    self.attempts.remove(&id);
                    let _ = worker.tx.send(Job::Close { id });
                }
                Reply::Probed { .. } | Reply::ProbeDone => {}
                Reply::Failed { error, .. } => {
                    self.attempts.remove(&id);
                    if wanted || self.shown.get(&token) == Some(&id) {
                        self.pending.remove(&token);
                        self.shown.remove(&token);
                        out.push(Reply::Failed { token, error });
                    }
                }
            }
        }
        // A build that does not answer: the resident thread is blocked.
        // Replace it, keep menus from now on, and build again.
        let slow: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.last.elapsed() > RETRY_AFTER && p.attempts < MAX_ATTEMPTS)
            .map(|(t, _)| *t)
            .collect();
        if !slow.is_empty() {
            self.keep.store(true, std::sync::atomic::Ordering::SeqCst);
            self.worker = std::rc::Rc::new(Worker::spawn(self.replies_tx.clone(), self.ctx.clone(), self.keep.clone()));
            for t in slow {
                self.attempt(t);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_items_count_duplicates() {
        let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
        assert_eq!(missing(&s(&["Open", "WinMerge", "Copy", "WinMerge"]), &s(&["Open", "Copy", "WinMerge"])), s(&["WinMerge"]));
        assert!(missing(&s(&["Open"]), &s(&["Open"])).is_empty());
    }

    #[test]
    fn menus_are_built_off_the_calling_thread() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let mut s = MenuService::new(&ctx);
        let dir = std::env::temp_dir().join(format!("filer_svc_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        // The service retries builds that a shell extension blocks.
        let wait = |s: &mut MenuService, token: u64| {
            let start = std::time::Instant::now();
            loop {
                if let Some(r) = s.poll().into_iter().next() {
                    match r {
                        Reply::Ready { token: t, items } => {
                            assert_eq!(t, token);
                            return items;
                        }
                        Reply::Failed { error, .. } => panic!("{error}"),
                        Reply::Probed { .. } | Reply::ProbeDone => {}
                    }
                }
                assert!(start.elapsed() < Duration::from_secs(30), "no menu within 30 s");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        let token = s.request(0, Target::Items(vec![file.clone()]));
        let items = wait(&mut s, token);
        assert!(items.iter().any(|i| i.verb == "properties"));
        // Accelerator hints stay, as in File Pilot ("開く(O)" / "Open").
        assert!(items.iter().all(|i| !i.text.contains('&') || i.text.contains("&&") || i.text.contains(" & ")));
        s.close(token);
        // The empty area of a folder has a menu too (New, Paste, ...).
        let bg = s.request(0, Target::Background(dir.clone()));
        assert!(!wait(&mut s, bg).is_empty());
        s.close(bg);
        let _ = std::fs::remove_dir_all(&dir);
    }
}


