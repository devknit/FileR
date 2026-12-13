//! Runs shell context menus and the Properties dialog on their own STA
//! thread. Shell extensions may block for seconds (or forever), so the UI
//! thread only sends requests and polls for results.
//!
//! The menu itself (asking the shell for it, reading its items, running a
//! command) is `crate::shell::menu`; this module runs it off the UI thread.

use crate::shell::{self, MenuItem, ShellMenu};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone)]
pub enum Target {
    Items(Vec<PathBuf>),
    Background(PathBuf),
}

enum Job {
    Build { id: u64, hwnd: isize, target: Target, wanted: Arc<AtomicBool> },
    /// A menu nobody asked for, built and thrown away (`MenuService::warm`);
    /// not once `wanted` turns false before it starts.
    Warm { hwnd: isize, target: Target, wanted: Arc<AtomicBool> },
    Invoke { id: u64, hwnd: isize, cmd: u32 },
    Close { id: u64 },
    Probe { hwnd: isize, target: Target, clsids: Vec<String>, cancel: std::sync::Arc<std::sync::atomic::AtomicBool> },
}

pub enum Reply {
    Ready { token: u64, items: Vec<MenuItem> },
    Failed { token: u64, error: String },
    /// A command ran (a failure is reported as `Failed` before this).
    Invoked { token: u64 },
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

/// Lets one build run at a time across all resident threads. A build that
/// has run for `stuck_after` is taken to be blocked for good, and the next
/// one may start (the blocked thread is abandoned).
#[derive(Default)]
struct BuildGate {
    /// The build running (its number) and since when.
    busy: Mutex<Option<(u64, Instant)>>,
    cv: Condvar,
    next: std::sync::atomic::AtomicU64,
    /// Set once a build was taken as blocked and another one let through.
    took_over: AtomicBool,
    /// The number of the warm-up's build plus one (0: none), see `stuck`.
    warm_up: std::sync::atomic::AtomicU64,
}

/// A build let through the gate; the gate opens again when it is dropped.
struct Pass<'a> {
    gate: &'a BuildGate,
    number: u64,
}

impl BuildGate {
    /// Whether a build was ever taken as blocked: one ran for `after`.
    /// A build let through after it runs in its place at once, so this does
    /// not rely on seeing the blocked one still running. The warm-up (at
    /// startup, when the machine is busy) is not, for running long alone:
    /// only once a build asked for took over from it (#565).
    fn stuck(&self, after: Duration) -> bool {
        let warm_up = self.warm_up.load(Ordering::SeqCst);
        self.took_over.load(Ordering::SeqCst) || self.busy.lock().unwrap().is_some_and(|(n, since)| n + 1 != warm_up && since.elapsed() >= after)
    }

    /// Waits for the build running to end (or to be taken as blocked).
    /// None when `wanted` turns false meanwhile: the build is not needed.
    fn enter(&self, stuck_after: Duration, wanted: &AtomicBool) -> Option<Pass<'_>> {
        let number = self.next.fetch_add(1, Ordering::SeqCst);
        let mut busy = self.busy.lock().unwrap();
        loop {
            if !wanted.load(Ordering::SeqCst) {
                return None;
            }
            match *busy {
                Some((_, since)) if since.elapsed() < stuck_after => {
                    let wait = stuck_after.saturating_sub(since.elapsed()).min(Duration::from_millis(50));
                    busy = self.cv.wait_timeout(busy, wait).unwrap().0;
                }
                _ => {
                    if busy.is_some() {
                        self.took_over.store(true, Ordering::SeqCst);
                    }
                    *busy = Some((number, Instant::now()));
                    return Some(Pass { gate: self, number });
                }
            }
        }
    }
}

impl Drop for Pass<'_> {
    fn drop(&mut self) {
        let mut busy = self.gate.busy.lock().unwrap();
        // A build taken as blocked that ends after all leaves the one
        // running now alone.
        if busy.is_some_and(|(n, _)| n == self.number) {
            *busy = None;
        }
        self.gate.cv.notify_all();
    }
}

/// A build running this long is taken to be blocked for good.
const STUCK_AFTER: Duration = Duration::from_secs(5);

fn build(target: &Target, hwnd: isize) -> windows::core::Result<ShellMenu> {
    match target {
        Target::Items(paths) => ShellMenu::for_items(hwnd, paths),
        Target::Background(dir) => ShellMenu::for_background(hwnd, dir),
    }
}

/// The asks of the places of `target`'s menu: it is built (each handler
/// asked for its items) and its command run with the end of the process
/// held off (see `platform::PathAsks`). On a thread of FileR's, the menu of
/// an item on Google Drive's drive would leave FileR behind for good were it
/// closed meanwhile (#555). None is once FileR is ending. What a handler
/// goes on doing on threads of its own is not waited for.
fn asks_of(target: &Target) -> crate::platform::PathAsks {
    match target {
        Target::Items(paths) => crate::platform::PathAsks::of_any(paths.iter().map(PathBuf::as_path)),
        Target::Background(dir) => crate::platform::PathAsks::new(dir),
    }
}

/// How menus are built: `build`, or a slower one in tests.
type Builder = Arc<dyn Fn(&Target, isize) -> windows::core::Result<ShellMenu> + Send + Sync>;

/// Menus are built by one resident STA thread, as Explorer does: the shell
/// extensions stay loaded between menus. Measured: building every menu on a
/// fresh thread unloaded and reloaded all extensions each time, and
/// WorkfoldersShell.dll left one orphaned thread behind per menu.
///
/// A build that does not answer within a second (some extensions block for
/// good -- the PS4 SDK's OrbisNeighborhoodx64.dll does on the build right
/// after a menu is released) is started again on a new resident thread; the
/// blocked one is abandoned. Once a build has run for `STUCK_AFTER`, menus
/// are no longer released, which avoids that block (see
/// `ShellMenu::keep_extensions`); a build that is only slow does not do this
/// (#402). Builds never
/// run side by side on purpose: two at the same moment crashed the process
/// in the PS5 SDK's ProsperoTargetManagerx64.dll. So the new thread waits
/// at `BuildGate` until the build before it ends, or has run for
/// `STUCK_AFTER` and is taken to be blocked for good.
///
/// The threads are those of `shell::on_sta` and never end: COM would unload
/// the shell extensions a thread loaded while their threads still run
/// (#279, #294). A replaced thread that is no longer busy is used again at
/// the next replacement; once the service is gone, it takes other work.
struct Worker {
    tx: Sender<Job>,
    wake: shell::Wake,
    /// Jobs sent and not yet done: a thread blocked in a build keeps some.
    jobs: Arc<AtomicUsize>,
    /// The thread running it, once it ran.
    #[cfg(test)]
    thread: Arc<Mutex<Option<std::thread::ThreadId>>>,
}

/// Marks a menu answered when dropped: attempts waiting at the gate for it
/// then do not build it again (#402). Held outside `catch_unwind`, so a
/// build that panics is answered (as failed) before this.
struct Answered(Option<Arc<AtomicBool>>);

impl Drop for Answered {
    fn drop(&mut self) {
        if let Some(wanted) = &self.0 {
            wanted.store(false, Ordering::SeqCst);
        }
    }
}

/// Counts a job done when dropped.
struct Done<'a>(&'a AtomicUsize);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        // The thread finds the service gone.
        drop(std::mem::replace(&mut self.tx, channel().0));
        self.wake.wake();
    }
}

impl Worker {
    fn send(&self, job: Job) {
        self.jobs.fetch_add(1, Ordering::SeqCst);
        if self.tx.send(job).is_err() {
            self.jobs.fetch_sub(1, Ordering::SeqCst);
        }
        self.wake.wake();
    }

    fn idle(&self) -> bool {
        self.jobs.load(Ordering::SeqCst) == 0
    }

    fn spawn(replies: Sender<Reply>, ctx: egui::Context, keep: Arc<AtomicBool>, gate: Arc<BuildGate>, build: Builder) -> Self {
        let (tx, rx) = channel::<Job>();
        let wake = shell::Wake::default();
        let jobs = Arc::new(AtomicUsize::new(0));
        let counter = jobs.clone();
        #[cfg(test)]
        let thread = Arc::new(Mutex::new(None));
        #[cfg(test)]
        let seen = thread.clone();
        shell::on_sta(Some(wake.clone()), move || {
            // Each with the asks of its places, for its command.
            let mut menus: HashMap<u64, (ShellMenu, crate::platform::PathAsks)> = HashMap::new();
            // Menus whose command ran: released once the shell had time to
            // finish (dialogs, clipboard), then the clipboard is flushed.
            let mut finishing: Vec<(std::time::Instant, ShellMenu)> = Vec::new();
            let mut gone = false;
            #[cfg(test)]
            seen.lock().unwrap().replace(std::thread::current().id());
            move || {
                let release = |m: ShellMenu| {
                    if keep.load(std::sync::atomic::Ordering::SeqCst) {
                        m.keep_extensions();
                    } else {
                        drop(m);
                    }
                };
                let settle = |finishing: &mut Vec<(std::time::Instant, ShellMenu)>| {
                    if finishing.iter().any(|(at, _)| at.elapsed() > Duration::from_secs(1)) {
                        // Clipboard data put by a command belongs to this thread.
                        shell::flush_own_clipboard();
                        let (done, rest): (Vec<_>, Vec<_>) = std::mem::take(finishing).into_iter().partition(|(at, _)| at.elapsed() > Duration::from_secs(1));
                        *finishing = rest;
                        for (_, m) in done {
                            release(m);
                        }
                    }
                };
                while !gone {
                    let job = match rx.try_recv() {
                        Ok(job) => job,
                        Err(std::sync::mpsc::TryRecvError::Empty) => break,
                        Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                            gone = true;
                            break;
                        }
                    };
                    let _done = Done(&counter);
                    // A job that panics is answered as failed, and the thread
                    // goes on with the next ones.
                    let failed = match &job {
                        Job::Build { id, .. } => vec![Reply::Failed { token: *id, error: String::new() }],
                        Job::Invoke { id, .. } => vec![Reply::Failed { token: *id, error: String::new() }, Reply::Invoked { token: *id }],
                        Job::Probe { .. } => vec![Reply::ProbeDone],
                        Job::Close { .. } | Job::Warm { .. } => Vec::new(),
                    };
                    let answered = Answered(match &job {
                        Job::Build { wanted, .. } => Some(wanted.clone()),
                        _ => None,
                    });
                    let handled = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        match job {
                            Job::Build { id, hwnd, target, wanted } => {
                                let Some(_pass) = gate.enter(STUCK_AFTER, &wanted) else {
                                    // Answered by another attempt, or dismissed.
                                    let _ = replies.send(Reply::Failed { token: id, error: String::new() });
                                    return;
                                };
                                let asks = asks_of(&target);
                                let Some(ask) = asks.ask() else {
                                    let _ = replies.send(Reply::Failed { token: id, error: String::new() });
                                    return;
                                };
                                let built = build(&target, hwnd);
                                drop(ask);
                                let reply = match built {
                                    Ok(m) => {
                                        let items = m.items.clone();
                                        menus.insert(id, (m, asks));
                                        Reply::Ready { token: id, items }
                                    }
                                    Err(e) => Reply::Failed { token: id, error: e.message().to_string() },
                                };
                                let _ = replies.send(reply);
                                // Answered, and only then the pass is dropped:
                                // attempts waiting at the gate do not build
                                // again, and their answers come after this
                                // one (#402).
                                wanted.store(false, Ordering::SeqCst);
                                ctx.request_repaint();
                            }
                            Job::Warm { hwnd, target, wanted } => {
                                let Some(pass) = gate.enter(STUCK_AFTER, &wanted) else { return };
                                gate.warm_up.store(pass.number + 1, Ordering::SeqCst);
                                let Some(_ask) = asks_of(&target).ask() else { return };
                                // Never released: in some extensions the build
                                // right after a release blocks, and that would
                                // be the first menu asked for (see `Worker`).
                                if let Ok(m) = build(&target, hwnd) {
                                    m.keep_extensions();
                                }
                            }
                            Job::Invoke { id, hwnd, cmd } => {
                                if let Some((m, asks)) = menus.remove(&id) {
                                    // FileR ending: not run.
                                    let invoked = asks.ask().map(|_ask| m.invoke(hwnd, cmd));
                                    if let Some(error) = invoked.and_then(|r| r.err()).and_then(|e| shell::invoke_error(&e)) {
                                        let _ = replies.send(Reply::Failed { token: id, error });
                                    }
                                    let _ = replies.send(Reply::Invoked { token: id });
                                    ctx.request_repaint();
                                    finishing.push((std::time::Instant::now(), m));
                                }
                            }
                            Job::Close { id } => {
                                if let Some((m, _)) = menus.remove(&id) {
                                    release(m);
                                }
                            }
                            Job::Probe { hwnd, target, clsids, cancel } => {
                                // What each handler adds: the menu with it, minus the
                                // menu built while it is refused on this thread. The
                                // shell initializes the handlers itself, and builds
                                // stay one at a time on this thread.
                                let always = AtomicBool::new(true);
                                let asks = asks_of(&target);
                                let build = |release: &dyn Fn(ShellMenu)| {
                                    let m = {
                                        let _pass = gate.enter(STUCK_AFTER, &always);
                                        let _ask = asks.ask()?;
                                        build(&target, hwnd)
                                    };
                                    m.ok().map(|m| {
                                        let l = labels(&m.items);
                                        release(m);
                                        l
                                    })
                                };
                                if let Some(full) = build(&release) {
                                    for clsid in clsids {
                                        // A menu the user asked for goes first;
                                        // FileR ending, none is built.
                                        if cancel.load(std::sync::atomic::Ordering::SeqCst) || asks.ending() {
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
                        }
                    }));
                    if let Err(panic) = handled {
                        let error = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_default();
                        for reply in failed {
                            let reply = match reply {
                                Reply::Failed { token, .. } => Reply::Failed { token, error: error.clone() },
                                reply => reply,
                            };
                            let _ = replies.send(reply);
                        }
                        ctx.request_repaint();
                    }
                    drop(answered);
                    shell::pump_messages();
                    settle(&mut finishing);
                }
                settle(&mut finishing);
                if gone {
                    // The service is gone: no more work. Commands still
                    // finishing are released as before, then the thread takes
                    // other work (it does not end, see above).
                    for (_, (m, _)) in menus.drain() {
                        release(m);
                    }
                    if finishing.is_empty() {
                        return shell::Next::Done;
                    }
                }
                // Called again for the next job, or when a command has finished.
                shell::Next::Wait(finishing.iter().map(|(at, _)| (Duration::from_secs(1) + Duration::from_millis(1)).saturating_sub(at.elapsed())).min())
            }
        });
        Self {
            tx,
            wake,
            jobs,
            #[cfg(test)]
            thread,
        }
    }
}

/// A menu still being built, possibly by several attempts.
struct Pending {
    hwnd: isize,
    target: Target,
    attempts: usize,
    last: std::time::Instant,
    /// Cleared once the menu is answered or dismissed: attempts still
    /// waiting at the gate then do not build.
    wanted: Arc<AtomicBool>,
}

/// Start another attempt when a build has not answered for this long.
const RETRY_AFTER: Duration = Duration::from_millis(1000);
const MAX_ATTEMPTS: usize = 3;

pub struct MenuService {
    worker: std::rc::Rc<Worker>,
    /// Threads replaced while a build blocked them; used again once idle.
    replaced: Vec<std::rc::Rc<Worker>>,
    /// Attempt id -> (menu token, the worker that holds it).
    attempts: HashMap<u64, (u64, std::rc::Rc<Worker>)>,
    /// Menu token -> the attempt that answered.
    shown: HashMap<u64, u64>,
    /// Attempt running a command -> menu token (to report a failure).
    invoking: HashMap<u64, u64>,
    gate: Arc<BuildGate>,
    build: Builder,
    pending: HashMap<u64, Pending>,
    keep: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Stops a running probe (set when a menu is requested).
    probe_cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// Cleared when a menu is requested: a warm-up not begun is skipped.
    warming: Arc<AtomicBool>,
    replies_tx: Sender<Reply>,
    replies: Receiver<Reply>,
    ctx: egui::Context,
    next: u64,
}

impl MenuService {
    pub fn new(ctx: &egui::Context) -> Self {
        Self::with_builder(ctx, Arc::new(build))
    }

    fn with_builder(ctx: &egui::Context, build: Builder) -> Self {
        let (replies_tx, replies) = channel();
        let keep = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let gate = Arc::new(BuildGate::default());
        Self {
            worker: std::rc::Rc::new(Worker::spawn(replies_tx.clone(), ctx.clone(), keep.clone(), gate.clone(), build.clone())),
            replaced: Vec::new(),
            attempts: HashMap::new(),
            shown: HashMap::new(),
            invoking: HashMap::new(),
            gate,
            build,
            pending: HashMap::new(),
            keep,
            probe_cancel: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            warming: Arc::new(AtomicBool::new(false)),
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
        // Not held up by a warm-up either; this menu starts the loading.
        self.warming.store(false, Ordering::SeqCst);
        let token = self.next;
        self.next += 1;
        self.pending.insert(token, Pending { hwnd, target, attempts: 0, last: std::time::Instant::now(), wanted: Arc::new(AtomicBool::new(true)) });
        self.attempt(token);
        token
    }

    fn attempt(&mut self, token: u64) {
        let id = self.next;
        self.next += 1;
        let Some(p) = self.pending.get_mut(&token) else { return };
        p.attempts += 1;
        p.last = std::time::Instant::now();
        self.worker.send(Job::Build { id, hwnd: p.hwnd, target: p.target.clone(), wanted: p.wanted.clone() });
        self.attempts.insert(id, (token, self.worker.clone()));
    }

    /// Builds a menu in the background and throws it away, for the first
    /// menu asked for to be whole (#565). The first menu a process builds
    /// starts the shell loading, in the background, the verbs of packaged
    /// apps (Windows Terminal, PowerToys, WinMerge, Copilot...), the items
    /// of "Send to" and the libraries of "Include in library"; menus built
    /// before that is done lack them. Measured: done 0.3 to 0.5 s after the
    /// first build ended (seconds on a busy machine), for the process (menus
    /// of files, folders and a folder's empty area alike, on any thread);
    /// nothing else starts it. The menu is of the temporary folder: a folder
    /// (only those have "Include in library") of this computer (not of a
    /// drive that may hang). A menu asked for before the warm-up begins goes
    /// first, and the warm-up is skipped. The first menu asked for is also
    /// quicker: the extensions are loaded already.
    pub fn warm(&mut self, hwnd: isize) {
        self.warming = Arc::new(AtomicBool::new(true));
        let dir: PathBuf = std::env::temp_dir().components().collect();
        self.worker.send(Job::Warm { hwnd, target: Target::Items(vec![dir]), wanted: self.warming.clone() });
    }

    /// Finds out, for each context menu handler, which items it adds to the
    /// menu of `target`. Results arrive through `poll` as `Probed`.
    pub fn probe(&mut self, hwnd: isize, target: Target, clsids: Vec<String>) {
        self.probe_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
        self.probe_cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.worker.send(Job::Probe { hwnd, target, clsids, cancel: self.probe_cancel.clone() });
    }

    pub fn invoke(&mut self, token: u64, hwnd: isize, cmd: u32) {
        if let Some(id) = self.shown.remove(&token) {
            if let Some((_, w)) = self.attempts.remove(&id) {
                w.send(Job::Invoke { id, hwnd, cmd });
                self.invoking.insert(id, token);
            }
        }
    }

    pub fn close(&mut self, token: u64) {
        if let Some(id) = self.shown.remove(&token) {
            if let Some((_, w)) = self.attempts.remove(&id) {
                w.send(Job::Close { id });
            }
        }
        // Attempts still running are closed when they answer.
        self.unwant(token);
    }

    /// The Properties dialog, from a thread of its own; not of an item the
    /// shell would take for another, refused here to be told at once (see
    /// `platform::NotHanded`, `platform::shell_opens`), and there too.
    pub fn properties(&mut self, path: PathBuf) -> Result<(), crate::platform::NotHanded> {
        crate::platform::shell_opens(&path, None)?;
        shell::spawn_sta(Duration::from_secs(2), move || {
            let _ = crate::platform::show_properties(&path);
        });
        Ok(())
    }

    fn unwant(&mut self, token: u64) {
        if let Some(p) = self.pending.remove(&token) {
            p.wanted.store(false, Ordering::SeqCst);
        }
    }

    pub fn poll(&mut self) -> Vec<Reply> {
        let mut out = Vec::new();
        let replies: Vec<Reply> = self.replies.try_iter().collect();
        for r in replies {
            let id = match &r {
                Reply::Ready { token, .. } | Reply::Failed { token, .. } => *token,
                Reply::Invoked { token } => {
                    self.invoking.remove(token);
                    continue;
                }
                Reply::Probed { .. } | Reply::ProbeDone => {
                    out.push(r);
                    continue;
                }
            };
            if let Reply::Failed { error, .. } = &r {
                // A command of a menu that failed.
                if let Some(&token) = self.invoking.get(&id) {
                    out.push(Reply::Failed { token, error: error.clone() });
                    continue;
                }
            }
            let Some((token, worker)) = self.attempts.get(&id).cloned() else { continue };
            let wanted = self.pending.contains_key(&token);
            match r {
                Reply::Ready { items, .. } if wanted => {
                    self.unwant(token);
                    self.shown.insert(token, id);
                    out.push(Reply::Ready { token, items });
                }
                Reply::Ready { .. } => {
                    // A late answer for a menu shown or dismissed already.
                    self.attempts.remove(&id);
                    worker.send(Job::Close { id });
                }
                Reply::Invoked { .. } | Reply::Probed { .. } | Reply::ProbeDone => {}
                Reply::Failed { error, .. } => {
                    self.attempts.remove(&id);
                    if wanted || self.shown.get(&token) == Some(&id) {
                        self.unwant(token);
                        self.shown.remove(&token);
                        out.push(Reply::Failed { token, error });
                    }
                }
            }
        }
        // A build taken as blocked for good: keep menus from now on. Not
        // when a build is only slow (#402).
        if self.gate.stuck(STUCK_AFTER) {
            self.keep.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        // A build that does not answer: the resident thread may be blocked.
        // Replace it and build again; the new attempt waits at the gate and
        // does not build if the first one answers meanwhile.
        let slow: Vec<u64> = self
            .pending
            .iter()
            .filter(|(_, p)| p.last.elapsed() > RETRY_AFTER && p.attempts < MAX_ATTEMPTS)
            .map(|(t, _)| *t)
            .collect();
        if !slow.is_empty() {
            let next = match self.replaced.iter().position(|w| w.idle()) {
                Some(i) => self.replaced.swap_remove(i),
                None => std::rc::Rc::new(Worker::spawn(self.replies_tx.clone(), self.ctx.clone(), self.keep.clone(), self.gate.clone(), self.build.clone())),
            };
            self.replaced.push(std::mem::replace(&mut self.worker, next));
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
    fn builds_wait_for_the_one_running_unless_it_is_stuck() {
        let gate = Arc::new(BuildGate::default());
        let wanted = AtomicBool::new(true);
        let first = gate.enter(Duration::from_secs(60), &wanted).unwrap();
        // The second waits until the first ends.
        let (g, started) = (gate.clone(), Instant::now());
        let second = std::thread::spawn(move || {
            let w = AtomicBool::new(true);
            let _pass = g.enter(Duration::from_secs(60), &w).unwrap();
            started.elapsed()
        });
        std::thread::sleep(Duration::from_millis(300));
        drop(first);
        assert!(second.join().unwrap() >= Duration::from_millis(300), "ran side by side");
        // A build no longer wanted does not wait to run.
        let _busy = gate.enter(Duration::from_secs(60), &wanted).unwrap();
        let unwanted = AtomicBool::new(false);
        assert!(gate.enter(Duration::from_secs(60), &unwanted).is_none());
        drop(_busy);
        // One running too long is taken as blocked; when it ends after all,
        // the gate stays closed for the one that took over.
        let stuck = gate.enter(Duration::from_millis(100), &wanted).unwrap();
        let started = Instant::now();
        let took_over = gate.enter(Duration::from_millis(100), &wanted).unwrap();
        assert!(started.elapsed() >= Duration::from_millis(90));
        drop(stuck);
        assert!(gate.busy.lock().unwrap().is_some_and(|(n, _)| n == took_over.number));
    }

    #[test]
    fn a_warm_up_running_long_is_taken_as_blocked_only_once_a_build_takes_over() {
        let after = Duration::from_millis(100);
        let wanted = AtomicBool::new(true);
        // Another build running long is taken as blocked, as before.
        let gate = BuildGate::default();
        let slow = gate.enter(after, &wanted).unwrap();
        std::thread::sleep(after + Duration::from_millis(50));
        assert!(gate.stuck(after));
        drop(slow);
        // The warm-up is not...
        let gate = BuildGate::default();
        let warm = gate.enter(after, &wanted).unwrap();
        gate.warm_up.store(warm.number + 1, Ordering::SeqCst);
        std::thread::sleep(after + Duration::from_millis(50));
        assert!(!gate.stuck(after), "taken as blocked alone");
        // ... until a build asked for takes over from it.
        let asked = gate.enter(after, &wanted).unwrap();
        assert!(gate.stuck(after));
        drop(warm);
        drop(asked);
    }

    #[test]
    fn a_menu_command_that_fails_is_reported() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let mut s = MenuService::new(&ctx);
        let dir = std::env::temp_dir().join(format!("filer_svc_fail_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let token = s.request(0, Target::Items(vec![file]));
        let start = Instant::now();
        let mut failed = None;
        let mut asked = false;
        while start.elapsed() < Duration::from_secs(30) && failed.is_none() {
            for r in s.poll() {
                match r {
                    Reply::Ready { token: t, .. } if t == token => {
                        // No item has this id.
                        s.invoke(token, 0, 0x7FF0);
                        asked = true;
                    }
                    Reply::Failed { token: t, error } if t == token => failed = Some(error),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(asked, "no menu within 30 s");
        assert!(failed.is_some_and(|e| !e.is_empty()), "the failure is reported");
        let start = Instant::now();
        while !s.invoking.is_empty() && start.elapsed() < Duration::from_secs(5) {
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert!(s.invoking.is_empty(), "forgotten once the command ended");
    }

    /// Polls `s` until a reply is as `wanted`: whether one came (30 s at
    /// most).
    fn wait_for(s: &mut MenuService, wanted: impl Fn(&Reply) -> bool) -> bool {
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(30) {
            if s.poll().iter().any(&wanted) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        false
    }

    /// A menu is built (of items or of a folder's empty area), its handlers
    /// probed and its command run with the end of the process held off: on
    /// the resident thread, the menu of an item on Google Drive's drive
    /// would leave FileR behind for good were it closed meanwhile (#555).
    #[test]
    fn menus_are_built_and_run_with_the_end_of_the_process_held_off() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("filer_svc_held_off_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        // Built by one that fails at once: the shell is not asked.
        let failing: Builder = Arc::new(|_: &Target, _: isize| Err(windows::Win32::Foundation::E_FAIL.into()));
        for (target, held) in [(Target::Items(vec![file.clone()]), &file), (Target::Background(dir.clone()), &dir)] {
            let build = failing.clone();
            let answered = crate::platform::held_off(held, move || {
                let mut s = MenuService::with_builder(&egui::Context::default(), build);
                let token = s.request(0, target);
                wait_for(&mut s, |r| matches!(r, Reply::Failed { token: t, .. } if *t == token))
            });
            assert_eq!(answered, (true, true), "built: {}", held.display());
        }
        let (build, target) = (failing.clone(), Target::Items(vec![file.clone()]));
        let probed = crate::platform::held_off(&file, move || {
            let mut s = MenuService::with_builder(&egui::Context::default(), build);
            s.probe(0, target, vec!["{00000000-0000-0000-0000-000000000000}".into()]);
            wait_for(&mut s, |r| matches!(r, Reply::ProbeDone))
        });
        assert_eq!(probed, (true, true), "probed");
        // Run: one of the shell's.
        let mut s = MenuService::new(&egui::Context::default());
        let token = s.request(0, Target::Items(vec![file.clone()]));
        assert!(wait_for(&mut s, |r| matches!(r, Reply::Ready { token: t, .. } if *t == token)), "no menu within 30 s");
        crate::platform::hold_asks(&file);
        // No item has this id.
        s.invoke(token, 0, 0x7FF0);
        let held = (0..500).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            crate::platform::asks_held(&file) > 0
        });
        crate::platform::release_asks(&file);
        assert!(held, "run");
        assert!(wait_for(&mut s, |r| matches!(r, Reply::Failed { token: t, .. } if *t == token)), "the failure is reported");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn replaced_threads_are_used_again_and_do_not_end() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let mut s = MenuService::new(&ctx);
        let dir = std::env::temp_dir().join(format!("filer_svc_replaced_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let start = Instant::now();
        let mut threads: Vec<std::thread::ThreadId> = Vec::new();
        let gate = s.gate.clone();
        for _ in 0..3 {
            let current = std::rc::Rc::downgrade(&s.worker);
            // A build that does not answer within a second: the gate is
            // held here, so the thread waits at it.
            let held = AtomicBool::new(true);
            let pass = gate.enter(Duration::from_secs(60), &held).unwrap();
            let token = s.request(0, Target::Items(vec![file.clone()]));
            while current.upgrade().is_some_and(|w| std::rc::Rc::ptr_eq(&w, &s.worker)) {
                assert!(start.elapsed() < Duration::from_secs(60), "not replaced within 60 s");
                s.poll();
                std::thread::sleep(Duration::from_millis(20));
            }
            drop(pass);
            let mut shown = false;
            while !shown {
                assert!(start.elapsed() < Duration::from_secs(60), "no menu within 60 s");
                for r in s.poll() {
                    match r {
                        Reply::Ready { token: t, .. } if t == token => shown = true,
                        Reply::Failed { error, .. } => panic!("{error}"),
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            s.close(token);
            // Every attempt answered and every job done.
            while !s.attempts.is_empty() || !s.worker.idle() || s.replaced.iter().any(|w| !w.idle()) {
                assert!(start.elapsed() < Duration::from_secs(60), "jobs not done within 60 s");
                s.poll();
                std::thread::sleep(Duration::from_millis(20));
            }
            for w in s.replaced.iter().chain([&s.worker]) {
                let id = w.thread.lock().unwrap().expect("the thread ran");
                if !threads.contains(&id) {
                    threads.push(id);
                }
            }
        }
        // Idle threads are used again: no more threads than one menu can
        // keep busy (without that, at least one more each time).
        assert!(threads.len() <= MAX_ATTEMPTS, "replaced threads were not used again: {}", threads.len());
        // Threads get no more work once the service is gone, but do not
        // end: they wait for other work.
        drop(s);
        let start = Instant::now();
        while !threads.iter().all(|t| shell::sta_is_free(*t)) {
            assert!(start.elapsed() < Duration::from_secs(60), "a thread did not wait for other work");
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks for a menu whose build takes `delay`, waits until every attempt
    /// answered, and returns how many builds ran and whether menus are kept.
    fn build_slowly(delay: Duration) -> (usize, bool) {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let built = Arc::new(AtomicUsize::new(0));
        let count = built.clone();
        // `delay` from the end of the shell's own build, which a machine
        // under load may take longer than `STUCK_AFTER` over: the build is
        // taken as running from then at the gate too, and the menu is not
        // polled for (nor asked again) until then.
        let gate = Arc::new(std::sync::OnceLock::<Arc<BuildGate>>::new());
        let shell_built = Arc::new(AtomicBool::new(false));
        let (g, built_shell) = (gate.clone(), shell_built.clone());
        let mut s = MenuService::with_builder(
            &ctx,
            Arc::new(move |target: &Target, hwnd: isize| {
                count.fetch_add(1, Ordering::SeqCst);
                let menu = build(target, hwnd);
                if let Some(g) = g.get() {
                    if let Some((_, since)) = g.busy.lock().unwrap().as_mut() {
                        *since = Instant::now();
                    }
                }
                built_shell.store(true, Ordering::SeqCst);
                std::thread::sleep(delay);
                menu
            }),
        );
        let _ = gate.set(s.gate.clone());
        let dir = std::env::temp_dir().join(format!("filer_svc_slow_{}_{}", std::process::id(), delay.as_millis()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let start = Instant::now();
        let token = s.request(0, Target::Items(vec![file]));
        while !shell_built.load(Ordering::SeqCst) {
            assert!(start.elapsed() < Duration::from_secs(30), "the shell's own build not done within 30 s");
            std::thread::sleep(Duration::from_millis(20));
        }
        let mut shown = false;
        while !shown {
            assert!(start.elapsed() < Duration::from_secs(30), "no menu within 30 s");
            for r in s.poll() {
                match r {
                    Reply::Ready { token: t, .. } if t == token => shown = true,
                    Reply::Failed { error, .. } => panic!("{error}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        s.close(token);
        // Every attempt answered (one built again answers after building).
        while !s.attempts.is_empty() || !s.worker.idle() || s.replaced.iter().any(|w| !w.idle()) {
            assert!(start.elapsed() < Duration::from_secs(30), "jobs not done within 30 s");
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
        (built.load(Ordering::SeqCst), s.keep.load(Ordering::SeqCst))
    }

    #[test]
    fn a_slow_build_is_not_built_again_nor_keeps_menus() {
        // Retried after a second, but the first answers before the retries
        // pass the gate (#402).
        for delay in [Duration::from_millis(1500), Duration::from_millis(2500)] {
            let (built, keep) = build_slowly(delay);
            assert_eq!(built, 1, "built again ({delay:?})");
            assert!(!keep, "menus kept ({delay:?})");
        }
    }

    #[test]
    fn a_build_that_panics_is_reported_with_its_message() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let first = Arc::new(AtomicBool::new(true));
        let once = first.clone();
        // Slow enough that another attempt waits at the gate meanwhile.
        let mut s = MenuService::with_builder(
            &ctx,
            Arc::new(move |target: &Target, hwnd: isize| {
                if once.swap(false, Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(1500));
                    panic!("boom");
                }
                build(target, hwnd)
            }),
        );
        let dir = std::env::temp_dir().join(format!("filer_svc_panic_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        let start = Instant::now();
        let token = s.request(0, Target::Items(vec![file]));
        let mut failed = None;
        while failed.is_none() {
            assert!(start.elapsed() < Duration::from_secs(30), "no answer within 30 s");
            for r in s.poll() {
                match r {
                    Reply::Failed { token: t, error } if t == token => failed = Some(error),
                    Reply::Ready { token: t, .. } if t == token => panic!("shown after the panic"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(failed.as_deref(), Some("boom"));
        while !s.attempts.is_empty() || !s.worker.idle() || s.replaced.iter().any(|w| !w.idle()) {
            assert!(start.elapsed() < Duration::from_secs(30), "jobs not done within 30 s");
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_stuck_build_keeps_menus() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let mut s = MenuService::new(&ctx);
        let dir = std::env::temp_dir().join(format!("filer_svc_stuck_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        // A build holding the gate past `STUCK_AFTER`; the menu asked for
        // waits at it and is retried meanwhile.
        let held = AtomicBool::new(true);
        let gate = s.gate.clone();
        let pass = gate.enter(Duration::from_secs(60), &held).unwrap();
        let start = Instant::now();
        let token = s.request(0, Target::Items(vec![file]));
        // Polled as the app does while a menu is awaited: the attempt
        // waiting takes over at once, so the blocked build is seen still
        // running only for a moment.
        let every = Duration::from_millis(250);
        while start.elapsed() < STUCK_AFTER - Duration::from_millis(500) {
            s.poll();
            std::thread::sleep(every);
        }
        assert!(!s.keep.load(Ordering::SeqCst), "kept before taken as stuck");
        while !s.keep.load(Ordering::SeqCst) {
            assert!(start.elapsed() < STUCK_AFTER + Duration::from_secs(2), "not kept once stuck");
            s.poll();
            std::thread::sleep(every);
        }
        drop(pass);
        s.close(token);
        while !s.attempts.is_empty() || !s.worker.idle() || s.replaced.iter().any(|w| !w.idle()) {
            assert!(start.elapsed() < Duration::from_secs(60), "jobs not done within 60 s");
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Asks for the menu of `target` and waits for it.
    fn menu_of(s: &mut MenuService, target: Target) -> Vec<MenuItem> {
        let token = s.request(0, target);
        let start = Instant::now();
        loop {
            assert!(start.elapsed() < Duration::from_secs(60), "no menu within 60 s");
            for r in s.poll() {
                match r {
                    Reply::Ready { token: t, items } if t == token => {
                        s.close(token);
                        return items;
                    }
                    Reply::Failed { error, .. } => panic!("{error}"),
                    _ => {}
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Waits until every attempt answered and every job is done.
    fn settle(s: &mut MenuService) {
        let start = Instant::now();
        while !s.attempts.is_empty() || !s.worker.idle() || s.replaced.iter().any(|w| !w.idle()) {
            assert!(start.elapsed() < Duration::from_secs(60), "jobs not done within 60 s");
            s.poll();
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn a_warm_up_not_begun_gives_way_to_a_menu_asked_for() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let ctx = egui::Context::default();
        let built = Arc::new(Mutex::new(Vec::<PathBuf>::new()));
        let seen = built.clone();
        let temp: PathBuf = std::env::temp_dir().components().collect();
        let warm = temp.clone();
        let (warming, warm_built) = channel();
        let warming = Mutex::new(warming);
        let builder: Builder = Arc::new(move |target: &Target, hwnd: isize| {
            if let Target::Items(paths) = target {
                seen.lock().unwrap().push(paths[0].clone());
                if paths[0] == warm {
                    // Slow: seen while it builds.
                    let _ = warming.lock().unwrap().send(());
                    std::thread::sleep(Duration::from_millis(300));
                }
            }
            build(target, hwnd)
        });
        let mut s = MenuService::with_builder(&ctx, builder.clone());
        let dir = std::env::temp_dir().join(format!("filer_svc_warm_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "x").unwrap();
        // The warm-up waits at the gate held here (a build running); a menu
        // asked for meanwhile goes first, and the warm-up is skipped.
        let held = AtomicBool::new(true);
        let gate = s.gate.clone();
        let pass = gate.enter(Duration::from_secs(60), &held).unwrap();
        s.warm(0);
        std::thread::sleep(Duration::from_millis(200));
        let target = Target::Items(vec![file.clone()]);
        let token = s.request(0, target.clone());
        drop(pass);
        let start = Instant::now();
        let mut shown = false;
        while !shown {
            assert!(start.elapsed() < Duration::from_secs(60), "no menu within 60 s");
            shown = s.poll().iter().any(|r| matches!(r, Reply::Ready { token: t, .. } if *t == token));
            std::thread::sleep(Duration::from_millis(20));
        }
        s.close(token);
        settle(&mut s);
        assert_eq!(built.lock().unwrap().first(), Some(&file), "the menu asked for went first");
        assert!(!built.lock().unwrap().contains(&temp), "the warm-up was skipped");
        // With no menu asked for, it is built: of the temporary folder. It
        // is not taken as blocked for running long (a slow startup). With a
        // service of its own: on a busy machine the shell's build above may
        // run past `STUCK_AFTER`, and its second attempt take over from it.
        let mut s = MenuService::with_builder(&ctx, builder);
        s.warm(0);
        warm_built.recv_timeout(Duration::from_secs(30)).expect("the warm-up built");
        assert!(!s.gate.stuck(Duration::ZERO), "taken as blocked");
        settle(&mut s);
        assert_eq!(built.lock().unwrap().last(), Some(&temp));
        assert!(!s.keep.load(Ordering::SeqCst), "menus kept");
        // The menu asked for next is built as before.
        assert!(!menu_of(&mut s, target).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The items of a menu, each after the items it is under: `Send to >
    /// Desktop`.
    fn tree_of(items: &[MenuItem], above: &str, out: &mut Vec<String>) {
        for it in items.iter().filter(|i| !i.separator) {
            let path = format!("{above}{}", it.text);
            out.push(path.clone());
            tree_of(&it.submenu, &format!("{path} > "), out);
        }
    }

    /// Run alone in a process of its own by
    /// `the_first_menu_asked_for_in_a_process_is_whole`: asks for the menu
    /// of the folder `FILER_FIRST_MENU` names `FILER_FIRST_MENU_WAIT`
    /// seconds after the service starts (warmed up when
    /// `FILER_FIRST_MENU_WARM` is set), then again as long after, and prints
    /// both.
    #[test]
    #[ignore]
    fn first_menu_of_a_process() {
        let Some(dir) = std::env::var_os("FILER_FIRST_MENU").map(PathBuf::from) else { return };
        let wait = std::env::var("FILER_FIRST_MENU_WAIT").ok().and_then(|s| s.parse().ok()).map_or(Duration::from_secs(12), Duration::from_secs);
        crate::crash_reporter();
        let ctx = egui::Context::default();
        let mut s = MenuService::new(&ctx);
        if std::env::var_os("FILER_FIRST_MENU_WARM").is_some() {
            s.warm(0);
        }
        settle(&mut s);
        for label in ["first", "later"] {
            // For the shell to be done loading, started by the warm-up (for
            // the first) or by the first (for the later one). Not waited for
            // in any other way: a menu built to see would start it. Without
            // the warm-up the first lacks the items however long it waits.
            std::thread::sleep(wait);
            let mut tree = Vec::new();
            tree_of(&menu_of(&mut s, Target::Items(vec![dir.clone()])), "", &mut tree);
            println!("=== {label}");
            for line in tree {
                println!("{line}");
            }
        }
        println!("=== end");
    }

    /// The first menu a process builds starts the shell loading parts of
    /// menus in the background (the verbs of packaged apps, "Send to", the
    /// libraries); a menu built before that is done lacks them. Warmed up
    /// when the service starts, the first menu asked for has them (#565).
    /// Without the warm-up it lacks them where there are any to load: the
    /// later one is asked for after the shell had time to load them. Drives
    /// aside: those "Send to" lists (removable, or attached by USB) come and
    /// go with the device, seen in one menu and not in the next.
    #[test]
    fn the_first_menu_asked_for_in_a_process_is_whole() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let dir = std::env::temp_dir().join(format!("filer_first_menu_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        let drive = |item: &str| item.strip_suffix(":)").and_then(|t| t.strip_suffix(|c: char| c.is_ascii_alphabetic())).is_some_and(|t| t.ends_with('('));
        // The items the first menu lacks, waiting `wait` seconds.
        let run = |wait: u64| -> Result<Vec<String>, String> {
            let out = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "shell_menu::tests::first_menu_of_a_process", "--nocapture", "--test-threads=1"])
                .env("FILER_FIRST_MENU", dir.join("folder"))
                .env("FILER_FIRST_MENU_WARM", "1")
                .env("FILER_FIRST_MENU_WAIT", wait.to_string())
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let part = |label: &str| text.split(&format!("=== {label}\n")).nth(1).and_then(|t| t.split("\n===").next()).map(|t| t.lines().map(str::to_string).collect::<Vec<_>>());
            match (out.status.success(), part("first"), part("later")) {
                (true, Some(first), Some(later)) if !later.is_empty() => Ok(later.into_iter().filter(|item| !drive(item) && !first.contains(item)).collect()),
                _ => Err(format!("{text}{}", String::from_utf8_lossy(&out.stderr))),
            }
        };
        // The shell's loading takes 0.3 to 0.5 s, up to 10 s on a busy
        // machine, and longer with thrice as many processes using up the CPU
        // as there are CPUs: tried again in a new process, waiting longer.
        let mut lacked = Ok(Vec::new());
        for wait in [12, 30, 60] {
            lacked = run(wait);
            match &lacked {
                Ok(items) if !items.is_empty() => eprintln!("waited {wait} s: the first menu lacks {items:?}"),
                _ => break,
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(lacked, Ok(Vec::new()), "the first menu lacks items");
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
                        Reply::Invoked { .. } | Reply::Probed { .. } | Reply::ProbeDone => {}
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


