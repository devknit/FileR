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

/// What the UI asks of a menu's thread after it was built.
enum Request {
    Invoke { hwnd: isize, id: u32 },
    Close,
}

pub enum Reply {
    Ready { token: u64, items: Vec<MenuItem> },
    Failed { token: u64, error: String },
}

/// Each menu gets its own STA thread, which ends once the menu is used or
/// dismissed. Measured on a PC with the PS4 / PS5 SDK shell extensions
/// (OrbisNeighborhoodx64.dll, ProsperoTargetManagerx64.dll):
/// - after a menu is released, the next menu built in the process blocks
///   inside the extension for good (so every right click waited for a
///   retry: ~1.3 s);
/// - two menus built at the same moment crash the process in the PS5 one.
/// Menus are therefore never released: over 24 right clicks that showed
/// every menu in 167 ms on average and grew the process by 42 threads and
/// 66 MB -- less than releasing them (79 threads, 74 MB), since each blocked
/// build keeps its thread and memory too. A build that still does not
/// answer is started again on a fresh thread, one at a time.
fn spawn_menu_thread(token: u64, hwnd: isize, target: Target, replies: Sender<Reply>, ctx: egui::Context) -> Sender<Request> {
    let (tx, rx) = channel::<Request>();
    let _ = std::thread::Builder::new().name("shell-menu".into()).spawn(move || {
        shell::com_init();
        let menu = match &target {
            Target::Items(paths) => ShellMenu::for_items(hwnd, paths),
            Target::Background(dir) => ShellMenu::for_background(hwnd, dir),
        };
        let menu = match menu {
            Ok(m) => {
                let _ = replies.send(Reply::Ready { token, items: m.items.clone() });
                ctx.request_repaint();
                m
            }
            Err(e) => {
                let _ = replies.send(Reply::Failed { token, error: e.message().to_string() });
                ctx.request_repaint();
                return;
            }
        };
        let invoked = loop {
            match rx.recv_timeout(Duration::from_millis(30)) {
                Ok(Request::Invoke { hwnd, id }) => {
                    if let Err(e) = menu.invoke(hwnd, id) {
                        let _ = replies.send(Reply::Failed { token, error: e.message().to_string() });
                        ctx.request_repaint();
                    }
                    break true;
                }
                Ok(Request::Close) | Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => break false,
                Err(std::sync::mpsc::RecvTimeoutError::Timeout) => shell::pump_messages(),
            }
        };
        // Let the shell finish what a command started (dialogs it opened
        // run on threads of their own) before the thread ends. A dismissed
        // menu ends it at once.
        if invoked {
            let until = std::time::Instant::now() + Duration::from_millis(1000);
            while std::time::Instant::now() < until {
                shell::pump_messages();
                std::thread::sleep(Duration::from_millis(20));
            }
            // Clipboard data put by the command belongs to this thread.
            shell::flush_own_clipboard();
        }
        menu.keep_extensions();
    });
    tx
}

/// A menu still being built, possibly by several attempts.
struct Pending {
    hwnd: isize,
    target: Target,
    attempts: Vec<(u64, Sender<Request>)>,
    last: std::time::Instant,
}

/// Start another attempt when a build has not answered for this long.
const RETRY_AFTER: Duration = Duration::from_millis(1000);
const MAX_ATTEMPTS: usize = 3;

pub struct MenuService {
    /// The thread of each live menu (menus cannot move between threads).
    owners: HashMap<u64, Sender<Request>>,
    pending: HashMap<u64, Pending>,
    /// Attempt token -> menu token.
    attempt_of: HashMap<u64, u64>,
    replies_tx: Sender<Reply>,
    replies: Receiver<Reply>,
    ctx: egui::Context,
    next: u64,
}

impl MenuService {
    pub fn new(ctx: &egui::Context) -> Self {
        let (replies_tx, replies) = channel();
        Self {
            owners: HashMap::new(),
            pending: HashMap::new(),
            attempt_of: HashMap::new(),
            replies_tx,
            replies,
            ctx: ctx.clone(),
            next: 1,
        }
    }

    /// Starts building a menu; the result arrives through `poll`.
    pub fn request(&mut self, hwnd: isize, target: Target) -> u64 {
        let token = self.next;
        self.next += 1;
        self.pending.insert(token, Pending { hwnd, target, attempts: Vec::new(), last: std::time::Instant::now() });
        self.attempt(token);
        token
    }

    fn attempt(&mut self, token: u64) {
        let id = self.next;
        self.next += 1;
        let Some(p) = self.pending.get_mut(&token) else { return };
        let tx = spawn_menu_thread(id, p.hwnd, p.target.clone(), self.replies_tx.clone(), self.ctx.clone());
        p.attempts.push((id, tx));
        p.last = std::time::Instant::now();
        self.attempt_of.insert(id, token);
    }

    pub fn invoke(&mut self, token: u64, hwnd: isize, id: u32) {
        if let Some(tx) = self.owners.remove(&token) {
            let _ = tx.send(Request::Invoke { hwnd, id });
        }
    }

    pub fn close(&mut self, token: u64) {
        if let Some(tx) = self.owners.remove(&token) {
            let _ = tx.send(Request::Close);
        }
        if let Some(p) = self.pending.remove(&token) {
            // Attempts still running end as soon as they answer.
            for (_, tx) in p.attempts {
                let _ = tx.send(Request::Close);
            }
        }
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
            };
            let Some(token) = self.attempt_of.remove(&id) else { continue };
            let Some(p) = self.pending.get_mut(&token) else {
                // The shown menu's command failed; other late answers are dropped.
                if let Reply::Failed { error, .. } = r {
                    out.push(Reply::Failed { token, error });
                }
                continue;
            };
            match r {
                Reply::Ready { items, .. } => {
                    let p = self.pending.remove(&token).unwrap();
                    for (aid, tx) in p.attempts {
                        if aid == id {
                            self.owners.insert(token, tx);
                            self.attempt_of.insert(aid, token);
                        } else {
                            let _ = tx.send(Request::Close);
                        }
                    }
                    out.push(Reply::Ready { token, items });
                }
                Reply::Failed { error, .. } => {
                    p.attempts.retain(|(aid, _)| *aid != id);
                    if p.attempts.is_empty() {
                        self.pending.remove(&token);
                        out.push(Reply::Failed { token, error });
                    }
                }
            }
        }
        // Builds that do not answer are tried again on fresh threads.
        let slow: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.last.elapsed() > RETRY_AFTER && p.attempts.len() < MAX_ATTEMPTS)
            .map(|(t, _)| *t)
            .collect();
        for t in slow {
            self.attempt(t);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

