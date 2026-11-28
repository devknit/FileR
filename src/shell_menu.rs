//! Runs shell context menus and the Properties dialog on their own STA
//! thread. Shell extensions may block for seconds (or forever), so the UI
//! thread only sends requests and polls for results.

use crate::shell::{self, MenuItem, ShellMenu};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::time::{Duration, Instant};

pub enum Target {
    Items(Vec<PathBuf>),
    Background(PathBuf),
}

enum Request {
    Build { token: u64, hwnd: isize, target: Target },
    Invoke { token: u64, hwnd: isize, id: u32 },
    Close { token: u64 },
    Properties { path: PathBuf },
}

pub enum Reply {
    Ready { token: u64, items: Vec<MenuItem> },
    Failed { token: u64, error: String },
}

/// A worker is replaced when it has been busy this long: a hung shell
/// extension must not take later menus down with it.
const STUCK: Duration = Duration::from_secs(3);

struct Worker {
    tx: Sender<Request>,
    busy: std::sync::Arc<std::sync::Mutex<Option<Instant>>>,
}

impl Worker {
    fn spawn(replies: Sender<Reply>, ctx: egui::Context) -> Self {
        let (tx, rx) = channel::<Request>();
        let busy = std::sync::Arc::new(std::sync::Mutex::new(None::<Instant>));
        let flag = busy.clone();
        std::thread::Builder::new()
            .name("shell-menu".into())
            .spawn(move || {
                shell::com_init();
                let mut menus: HashMap<u64, ShellMenu> = HashMap::new();
                loop {
                    let req = match rx.recv_timeout(Duration::from_millis(30)) {
                        Ok(r) => r,
                        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
                            shell::pump_messages();
                            continue;
                        }
                        Err(_) => break,
                    };
                    *flag.lock().unwrap() = Some(Instant::now());
                    match req {
                        Request::Build { token, hwnd, target } => {
                            let menu = match &target {
                                Target::Items(paths) => ShellMenu::for_items(hwnd, paths),
                                Target::Background(dir) => ShellMenu::for_background(hwnd, dir),
                            };
                            let reply = match menu {
                                Ok(m) => {
                                    let items = m.items.clone();
                                    menus.insert(token, m);
                                    Reply::Ready { token, items }
                                }
                                Err(e) => Reply::Failed { token, error: e.message().to_string() },
                            };
                            let _ = replies.send(reply);
                            ctx.request_repaint();
                        }
                        Request::Invoke { token, hwnd, id } => {
                            if let Some(m) = menus.remove(&token) {
                                if let Err(e) = m.invoke(hwnd, id) {
                                    let _ = replies.send(Reply::Failed { token, error: e.message().to_string() });
                                    ctx.request_repaint();
                                }
                            }
                        }
                        Request::Close { token } => {
                            menus.remove(&token);
                        }
                        Request::Properties { path } => crate::platform::show_properties(&path),
                    }
                    *flag.lock().unwrap() = None;
                    shell::pump_messages();
                }
            })
            .expect("shell menu thread");
        Self { tx, busy }
    }

    fn stuck(&self) -> bool {
        self.busy.lock().unwrap().is_some_and(|t| t.elapsed() > STUCK)
    }
}

pub struct MenuService {
    worker: Worker,
    /// Which worker owns each live menu (they cannot move between threads).
    owners: HashMap<u64, Sender<Request>>,
    replies_tx: Sender<Reply>,
    replies: Receiver<Reply>,
    ctx: egui::Context,
    next: u64,
}

impl MenuService {
    pub fn new(ctx: &egui::Context) -> Self {
        let (replies_tx, replies) = channel();
        Self {
            worker: Worker::spawn(replies_tx.clone(), ctx.clone()),
            owners: HashMap::new(),
            replies_tx,
            replies,
            ctx: ctx.clone(),
            next: 1,
        }
    }

    fn sender(&mut self) -> Sender<Request> {
        if self.worker.stuck() {
            // Abandon the hung worker; it ends on its own if it ever returns.
            self.worker = Worker::spawn(self.replies_tx.clone(), self.ctx.clone());
        }
        self.worker.tx.clone()
    }

    /// Starts building a menu; the result arrives through `poll`.
    pub fn request(&mut self, hwnd: isize, target: Target) -> u64 {
        let token = self.next;
        self.next += 1;
        let tx = self.sender();
        let _ = tx.send(Request::Build { token, hwnd, target });
        self.owners.insert(token, tx);
        token
    }

    pub fn invoke(&mut self, token: u64, hwnd: isize, id: u32) {
        if let Some(tx) = self.owners.remove(&token) {
            let _ = tx.send(Request::Invoke { token, hwnd, id });
        }
    }

    pub fn close(&mut self, token: u64) {
        if let Some(tx) = self.owners.remove(&token) {
            let _ = tx.send(Request::Close { token });
        }
    }

    pub fn properties(&mut self, path: PathBuf) {
        let tx = self.sender();
        let _ = tx.send(Request::Properties { path });
    }

    pub fn poll(&mut self) -> Vec<Reply> {
        self.replies.try_iter().collect()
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
        let token = s.request(0, Target::Items(vec![file]));
        let start = Instant::now();
        let items = loop {
            if let Some(r) = s.poll().into_iter().next() {
                match r {
                    Reply::Ready { token: t, items } => {
                        assert_eq!(t, token);
                        break items;
                    }
                    Reply::Failed { error, .. } => panic!("{error}"),
                }
            }
            assert!(start.elapsed() < Duration::from_secs(20), "menu not built");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(items.iter().any(|i| i.verb == "properties"));
        // Accelerator hints stay, as in File Pilot ("開く(O)" / "Open").
        assert!(items.iter().all(|i| !i.text.contains('&') || i.text.contains("&&") || i.text.contains(" & ")));
        s.close(token);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
