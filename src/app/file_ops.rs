//! File operations: opening files, copying, moving, pasting, dropping,
//! renaming, and the file the shell's New menu makes.

use super::*;

/// What was asked of the file system on a thread of its own (a share that
/// does not answer would freeze the window for about 20 seconds, #384,
/// #474), finished on the UI thread once it answers (see `App::ask_then`).
pub struct Asked {
    tx: std::sync::mpsc::Sender<(Asking, Finish)>,
    rx: std::sync::mpsc::Receiver<(Asking, Finish)>,
    /// The last place asked for (see `App::ask_then_go`): an earlier one is
    /// not gone to.
    last: u64,
    /// The place asked for off the UI thread while it has not answered:
    /// told as being checked once it takes `CHECKING_AFTER` (#508).
    waiting: Option<Waiting>,
    /// What else was asked off the UI thread with something to tell while
    /// it has not answered (see `App::ask_telling`, #517), and the number
    /// of the last one.
    pending: Vec<Pending>,
    last_pending: u64,
    /// Which of those is told (the message held), while it is.
    telling: Option<Teller>,
    /// How many of what was asked off the UI thread are not finished (not
    /// answered, or the answer not taken): an update does not restart
    /// FileR meanwhile (see `App::may_restart_for_update`).
    unfinished: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Default for Asked {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { tx, rx, last: 0, waiting: None, pending: Vec::new(), last_pending: 0, telling: None, unfinished: Default::default() }
    }
}

/// One of `Asked::unfinished`, until finished or let go of (not done, or
/// the ask cut short).
struct Unfinished(std::sync::Arc<std::sync::atomic::AtomicUsize>);

impl Unfinished {
    fn new(count: &std::sync::Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count.clone())
    }
}

impl Drop for Unfinished {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

/// What is told as being checked: the place (`Asked::waiting`, by its
/// number), or one of `Asked::pending`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Teller {
    Place(u64),
    Pending(u64),
}

/// Something asked that has not answered, told meanwhile but not called off
/// (see `App::ask_telling`).
struct Pending {
    id: u64,
    told: String,
    /// When it was asked and when it is told, and the window asked in (it
    /// is told there while that window is open).
    asked: Instant,
    at: Instant,
    window: egui::ViewportId,
}

/// A place is told as being checked once it has not answered this long: a
/// quick answer shows nothing (#508).
pub(crate) const CHECKING_AFTER: Duration = Duration::from_millis(500);

/// A place asked for that has not answered (see `Asked::waiting`).
struct Waiting {
    /// Which one (see `Asked::last`).
    seq: u64,
    /// What is told meanwhile.
    told: String,
    /// When it was asked and when it is told; whether it has been.
    asked: Instant,
    at: Instant,
    shown: bool,
    /// The window asked in, and its active panel, tab and the tab's folder
    /// then: gone elsewhere, it is called off.
    window: egui::ViewportId,
    place: (u64, u64, PathBuf),
}

/// The place told as being checked for `path`: its shared folder
/// (`\\server\share`) or drive.
fn checked_place(path: &Path) -> String {
    if let Some(server) = fsutil::unc_server(path) {
        return server;
    }
    match path.components().next() {
        Some(std::path::Component::Prefix(p)) => p.as_os_str().to_string_lossy().into_owned(),
        _ => path.display().to_string(),
    }
}

/// What is told while `path` (on the network) is asked about, if any (see
/// `App::ask_telling`).
pub(crate) fn checking(path: Option<&Path>) -> Option<String> {
    path.map(|p| trf("status.checking_wait", &[("place", &checked_place(p))]))
}

/// What is done with the answer, on the UI thread.
type Finish = Box<dyn FnOnce(&mut App) + Send>;

/// Where an answer was asked for: the window, and for a place to go to,
/// which one and the window's active panel and tab (by id, and the folder
/// it showed).
struct Asking {
    window: egui::ViewportId,
    place: Option<(u64, u64, u64, PathBuf)>,
    /// What is told meanwhile (see `Asked::pending`).
    pending: Option<u64>,
}

/// What a drop does, found out (see `drop_asked`).
enum Dropped {
    Nothing,
    /// Shortcuts made, with the errors of those that could not be.
    Linked(Vec<String>),
    IntoItself,
    Job(OpKind, Vec<PathBuf>, PathBuf),
}

/// What dropping `paths` into `dest` does, the source allowing `allowed`,
/// asking the file system (whether `dest` is a folder, the volumes, whether
/// it is inside one of the items) and making the shortcuts asked for: may
/// wait on the network. Each step is asked with the end of the process held
/// off (see `platform::PathAsks`): off the UI thread, an item on Google
/// Drive's drive would leave FileR behind for good were it closed meanwhile
/// (#555). Nothing is done once FileR is ending.
fn drop_asked(paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers, allowed: crate::shell::Allowed) -> Dropped {
    #[cfg(test)]
    fsutil::wait_while_held(&dest);
    let asks = platform::PathAsks::of_any(std::iter::once(dest.as_path()).chain(paths.iter().map(PathBuf::as_path)));
    let asked = |ask: &dyn Fn() -> bool| asks.ask().map(|_ask| ask());
    if paths.is_empty() || asked(&|| fsutil::exact(&dest).is_dir()) != Some(true) {
        return Dropped::Nothing;
    }
    let op = crate::tab::drop_op_asked(&paths, &dest, mods);
    if op == crate::tab::DropOp::Nothing {
        return Dropped::Nothing;
    }
    // A move or a link the source does not allow is a copy, as the drag
    // showed it: a link's as with Ctrl (of those in `dest` already too, made
    // beside them), a move's as with the keys held (those in `dest` already
    // left out, as a copy to another volume has them). Before, done as the
    // keys had it (#602).
    let (op, mods) = match allowed.op(op) {
        copy if copy != op && op == crate::tab::DropOp::Link => (copy, Modifiers::CTRL | Modifiers::COMMAND),
        as_allowed => (as_allowed, mods),
    };
    if op == crate::tab::DropOp::Link {
        let mut failed = Vec::new();
        for p in &paths {
            let Some(_ask) = asks.ask() else { return Dropped::Nothing };
            let name = trf("drag.link_name", &[("name", &fsutil::display_name(p))]);
            let lnk = fsutil::unique_target(&dest, &format!("{name}.lnk"), false);
            if let Err(e) = crate::shell::create_shortcut(p, &lnk) {
                failed.push(e.message().to_string());
            }
        }
        return Dropped::Linked(failed);
    }
    for p in &paths {
        match asked(&|| fsutil::is_within(&dest, p)) {
            Some(false) => {}
            Some(true) => return Dropped::IntoItself,
            None => return Dropped::Nothing,
        }
    }
    let kind = if op == crate::tab::DropOp::Copy { OpKind::Copy } else { OpKind::Move };
    match asks.ask().map(|_ask| crate::tab::drop_sources(paths, &dest, mods)) {
        Some(sources) => Dropped::Job(kind, sources, dest),
        None => Dropped::Nothing,
    }
}

impl App {
    /// Opens a file with its associated application, from a thread of its
    /// own: ShellExecute can wait for a long time (or for good) and would
    /// freeze the window.
    /// A shortcut to a folder goes to the folder in the active tab instead
    /// (Google Drive's shortcuts would open in the browser).
    pub fn open_file(&mut self, path: &Path) {
        self.open_targets(vec![(path.to_path_buf(), false)]);
    }

    /// Opens items (path, whether a folder): one folder in the active tab,
    /// more in new tabs, files as `open_file` does. Shortcuts to folders go
    /// to their folders, as the folders do. Where shortcuts lead is read on
    /// a thread of its own (a share that does not answer would freeze the
    /// window, #384), the items opened once it is, as `ask_then_go` says.
    pub(crate) fn open_targets(&mut self, targets: Vec<(PathBuf, bool)>) {
        let link = targets.iter().find(|(p, dir)| !dir && fsutil::is_shortcut(p));
        let told = link.map(|(p, _)| trf("status.checking_link", &[("name", &fsutil::display_name(p))]));
        self.ask_then_go(
            told,
            move || {
                targets
                    .into_iter()
                    .map(|(p, dir)| match (!dir).then(|| fsutil::folder_shortcut(&p)).flatten() {
                        Some(folder) => (folder, true),
                        None => (p, dir),
                    })
                    .collect()
            },
            |s, targets| s.open_resolved(targets),
        );
    }

    fn open_resolved(&mut self, targets: Vec<(PathBuf, bool)>) {
        if let [(p, true)] = targets.as_slice() {
            let p = p.clone();
            self.tab_mut().navigate(p);
            return;
        }
        for (p, dir) in targets {
            if dir {
                self.open_tab_in(self.active_panel, p);
            } else {
                self.open_file_with(&p, "");
            }
        }
    }

    /// Goes to `path` (`folder`) when it is a folder (see
    /// `fsutil::is_folder`), else does `other`: asked as `ask_then_go` does,
    /// on a thread of its own when on the network.
    pub(crate) fn when_folder(&mut self, path: PathBuf, folder: impl FnOnce(&mut App, PathBuf) + Send + 'static, other: impl FnOnce(&mut App, PathBuf) + Send + 'static) {
        let p = path.clone();
        let told = fsutil::on_network(&path).then(|| trf("status.checking", &[("place", &checked_place(&path))]));
        self.ask_then_go(told, move || fsutil::is_folder(&p), move |s, dir| if dir { folder(s, path) } else { other(s, path) });
    }

    /// Asks `ask` (of the file system), then does `finish` with the answer
    /// in this window: at once unless `slow`; else `ask` on a thread of its
    /// own, `finish` once it answers, in this window if still open (else in
    /// the current one: what was asked for, a drop or a tab opened again,
    /// is still done).
    pub(crate) fn ask_then<T: Send + 'static>(&mut self, slow: bool, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        self.ask_in(slow, None, None, ask, finish);
    }

    /// As `ask_then`, slow when there is something to tell (`told`) while it
    /// has not answered: told once that takes `CHECKING_AFTER`, in this
    /// window while it is open, until it answers (#517). Not called off: it
    /// may already be done (a rename), or what was asked for would be lost
    /// (a tab closed, a drop).
    pub(crate) fn ask_telling<T: Send + 'static>(&mut self, told: Option<String>, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        let Some(told) = told else {
            self.ask_in(false, None, None, ask, finish);
            return;
        };
        self.asked.last_pending += 1;
        let id = self.asked.last_pending;
        let window = self.wins.list[self.wins.cur].vid;
        let asked = Instant::now();
        self.asked.pending.push(Pending { id, told, asked, at: asked + CHECKING_AFTER, window });
        self.ask_in(true, None, Some(id), ask, finish);
        self.show_told();
    }

    /// As `ask_then`, for going to a place (a folder, a file opened), slow
    /// when there is something to tell (`told`) while it has not answered:
    /// told once that takes `CHECKING_AFTER`, until it answers or is called
    /// off (see `call_off_asked`, #508). Once it answers, not done when
    /// another place was asked for meanwhile, or it was called off, or the
    /// window closed (or the main window took it over), or its active
    /// panel, tab or the tab's folder changed.
    pub(crate) fn ask_then_go<T: Send + 'static>(&mut self, told: Option<String>, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        self.asked.last += 1;
        let t = self.tab();
        let place = (self.asked.last, self.active_panel, t.id, t.path.clone());
        // One told of before is followed at once by this one (the message
        // not taken away for a moment); one not slow ends it.
        let was_shown = self.asked.waiting.take().is_some_and(|w| w.shown);
        let slow = told.is_some();
        if let Some(told) = told {
            let now = Instant::now();
            let at = if was_shown { now } else { now + CHECKING_AFTER };
            let window = self.wins.list[self.wins.cur].vid;
            self.asked.waiting = Some(Waiting { seq: place.0, told, asked: now, at, shown: false, window, place: (place.1, place.2, place.3.clone()) });
        }
        self.tell_waiting();
        self.ask_in(slow, Some(place), None, ask, finish);
    }

    /// Calls off the place being checked (see `ask_then_go`): its answer is
    /// not waited for (nor gone to once it comes), and what is told goes.
    pub(crate) fn call_off_asked(&mut self) {
        if self.asked.waiting.is_some() {
            self.drop_waiting();
        }
    }

    /// A place is told as being checked in window `vid` (see
    /// `ask_then_go`): Escape there calls it off.
    pub(crate) fn checking_told_in(&self, vid: egui::ViewportId) -> bool {
        let told = matches!(self.asked.telling, Some(Teller::Place(_)));
        told && self.asked.waiting.as_ref().is_some_and(|w| w.window == vid) && self.overlay.holds_toast()
    }

    /// Calls off the place being checked once its window closed or went
    /// elsewhere (another active panel, tab or folder), then tells what is
    /// being checked (see `show_told`).
    fn tell_waiting(&mut self) {
        if let Some(w) = &self.asked.waiting {
            let (window, place) = (w.window, w.place.clone());
            let there = match self.wins.list.iter().position(|x| x.vid == window && !x.closing) {
                Some(i) => {
                    let cur = self.wins.cur;
                    self.activate(i);
                    let t = self.tab();
                    let there = (self.active_panel, t.id) == (place.0, place.1) && t.path == place.2;
                    self.activate(cur);
                    there
                }
                None => false,
            };
            if !there {
                self.drop_waiting();
                return;
            }
        }
        self.show_told();
    }

    /// The place being checked is no longer waited for: its answer is not
    /// gone to, and what is told goes.
    fn drop_waiting(&mut self) {
        self.asked.last += 1;
        self.asked.waiting = None;
        self.show_told();
    }

    /// Tells (the message held) what has waited `CHECKING_AFTER` and not
    /// answered (a repaint asked for then): the place being checked, else
    /// the last of the rest asked in a window still open; takes it away once
    /// nothing is. Another message (an error an answer told, say) is not
    /// covered by what was asked before it came: that is told once it goes.
    fn show_told(&mut self) {
        if self.asked.telling.is_some() && !self.overlay.holds_toast() {
            self.asked.telling = None;
        }
        let open: Vec<egui::ViewportId> = self.wins.list.iter().filter(|w| !w.closing).map(|w| w.vid).collect();
        let a = &mut self.asked;
        a.pending.retain(|p| open.contains(&p.window));
        let now = Instant::now();
        let other = self.overlay.toast.as_ref().zip(self.overlay.toast_ends()).map(|(t, ends)| (t.2, ends));
        let mut next: Option<Instant> = None;
        let mut due = |asked: Instant, at: Instant| {
            let until = match other {
                Some((came, ends)) if asked <= came => at.max(ends),
                _ => at,
            };
            if until > now {
                next = Some(next.map_or(until, |n| n.min(until)));
            }
            until <= now
        };
        let place = a.waiting.as_ref().filter(|w| due(w.asked, w.at)).map(|w| (Teller::Place(w.seq), w.told.clone(), w.window));
        let mut rest = a.pending.iter().filter(|p| due(p.asked, p.at)).map(|p| (Teller::Pending(p.id), p.told.clone(), p.window)).collect::<Vec<_>>();
        let want = place.or_else(|| rest.pop());
        if let Some(at) = next {
            self.ctx.request_repaint_after_for(crate::repaint::once_due(at - now), egui::ViewportId::ROOT);
        }
        let a = &mut self.asked;
        if want.as_ref().map(|w| w.0) == a.telling {
            return;
        }
        a.telling = want.as_ref().map(|w| w.0);
        match want {
            Some((teller, told, window)) => {
                if let Teller::Place(_) = teller {
                    if let Some(w) = &mut a.waiting {
                        w.shown = true;
                    }
                }
                self.overlay.hold_toast(told, window);
                self.ctx.request_repaint_of(window);
            }
            None => self.overlay.drop_held_toast(),
        }
    }

    fn ask_in<T: Send + 'static>(&mut self, slow: bool, place: Option<(u64, u64, u64, PathBuf)>, pending: Option<u64>, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        if !slow {
            let v = ask();
            finish(self, v);
            return;
        }
        let asking = Asking { window: self.wins.list[self.wins.cur].vid, place, pending };
        let (tx, ctx) = (self.asked.tx.clone(), self.ctx.clone());
        let unfinished = Unfinished::new(&self.asked.unfinished);
        crate::shell::spawn_sta(Duration::ZERO, move || {
            let v = ask();
            let finish: Finish = Box::new(move |s: &mut App| {
                finish(s, v);
                drop(unfinished);
            });
            let _ = tx.send((asking, finish));
            ctx.request_repaint();
        });
    }

    /// Whether what was asked off the UI thread is not finished yet (see
    /// `Asked::unfinished`).
    pub(crate) fn asking(&self) -> bool {
        self.asked.unfinished.load(std::sync::atomic::Ordering::SeqCst) > 0
    }

    /// Finishes what was asked (see `ask_then`) once answered, in the
    /// window it was asked in.
    pub(super) fn poll_asked(&mut self) {
        while let Ok((asking, finish)) = self.asked.rx.try_recv() {
            let window = self.wins.list.iter().position(|w| w.vid == asking.window && !w.closing);
            let cur = self.wins.cur;
            // Answered: what is told while waiting goes (see `show_told`).
            if let Some(id) = asking.pending {
                self.asked.pending.retain(|p| p.id != id);
            }
            match asking.place {
                Some((seq, panel, tab, path)) => {
                    if self.asked.waiting.as_ref().is_some_and(|w| w.seq == seq) {
                        self.asked.waiting = None;
                    }
                    let Some(i) = window.filter(|_| seq == self.asked.last) else { continue };
                    self.activate(i);
                    let t = self.tab();
                    if panel == self.active_panel && tab == t.id && path == t.path {
                        finish(self);
                    }
                }
                None => {
                    if let Some(i) = window {
                        self.activate(i);
                    }
                    finish(self);
                }
            }
            self.activate(cur);
        }
        self.tell_waiting();
    }

    /// Opens a file as `open_file` does, with command-line arguments. One
    /// the shell would take for another is not, told why once answered
    /// (`platform::shell_open`). Tests never start the user's programs
    /// (`shell_open` does not there).
    pub fn open_file_with(&mut self, path: &Path, args: &str) {
        let tx = self.opened.0.clone();
        let ctx = self.ctx.clone();
        let path = path.to_path_buf();
        let args = args.to_string();
        crate::shell::spawn_sta(Duration::from_secs(2), move || {
            let r = platform::shell_open(&path, &args);
            let _ = tx.send((path, r));
            ctx.request_repaint();
        });
    }

    /// Starts a job of `kind`: something new begun, FileR closing stays
    /// open (see `call_off_close`), whatever starts it (a paste, a drop, a
    /// deletion confirmed). Every job starts here, or in `start_job_asked`.
    pub fn start_job(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        self.start_job_holding(kind, sources, dest, None);
    }

    /// As `start_job`, the sources in `held` (dropped by 7-Zip, see
    /// `shell::Held`), let go as the job ends, or now with no job.
    fn start_job_holding(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>, held: Option<crate::shell::Held>) {
        if !sources.is_empty() {
            let here = self.here();
            self.call_off_close(here);
            self.jobs.push(ops::start_holding(kind, sources, dest, self.ctx.clone(), held));
            self.hold_session_end();
        }
    }

    /// Starts a job as another one asked (deleting for good what the
    /// Recycle Bin refused): the rest of that one, which FileR closing
    /// waits for too (#553).
    pub(crate) fn start_job_asked(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        if !sources.is_empty() {
            self.jobs.push(ops::start(kind, sources, dest, self.ctx.clone()));
            self.hold_session_end();
        }
    }

    pub(crate) fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() || fsutil::is_this_pc(&self.tab().path) {
            return;
        }
        // One other apps would take for another item (`c` for `c.`, #592)
        // is kept for FileR alone: the system clipboard emptied, so that what
        // was on it is not pasted in its place. So too one named as a device
        // alone (`nul`): other apps take the device NUL for it, and Explorer
        // pastes nothing, as if it had (#608).
        let altered = paths.iter().find_map(|p| fsutil::altered_name(p));
        let device = altered.is_some_and(fsutil::device_alone);
        let altered = altered.map(|n| n.to_string_lossy().into_owned());
        let put = if altered.is_some() { platform::clipboard_clear() } else { platform::clipboard_set_files(&paths, cut) };
        if !put {
            self.toast(tr("status.clipboard_failed"), true);
            return;
        }
        let n = paths.len();
        self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        self.clipboard = Some((paths, cut));
        match altered {
            Some(name) => {
                let key = match (cut, device) {
                    (true, true) => "status.cut_in_filer_device",
                    (true, false) => "status.cut_in_filer",
                    (false, true) => "status.copied_in_filer_device",
                    (false, false) => "status.copied_in_filer",
                };
                self.toast(trf(key, &[("count", &n), ("name", &name)]), true);
            }
            None => self.toast(trf(if cut { "status.cut" } else { "status.copied" }, &[("count", &n)]), false),
        }
    }

    pub(crate) fn paste(&mut self, dest: PathBuf) {
        let (paths, cut) = match platform::clipboard_get_files() {
            Some((paths, sys_cut)) if !paths.is_empty() => {
                let internal = matches!(&self.clipboard, Some((p, true)) if *p == paths);
                (paths, sys_cut || internal)
            }
            _ => match &self.clipboard {
                Some((p, c)) => (p.clone(), *c),
                None => {
                    self.toast(tr("status.clipboard_empty"), true);
                    return;
                }
            },
        };
        if cut {
            self.start_job(OpKind::Move, paths, Some(dest));
            self.clipboard = None;
            self.cut_set.clear();
        } else {
            self.start_job(OpKind::Copy, paths, Some(dest));
        }
    }

    /// Drops `paths` into `dest` (see `tab::drop_op`): asked of the file
    /// system as `ask_telling` does, on a thread of its own when on the
    /// network.
    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) {
        self.drop_held(paths, dest, mods, None, crate::shell::Allowed::ALL);
    }

    /// As `drop_paths`, the items in `held` (dropped by 7-Zip, see
    /// `shell::Held`): let go once the job they go into ends, or once the
    /// drop comes to nothing. A move or a link the source does not allow
    /// (`allowed`) is a copy.
    fn drop_held(&mut self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers, held: Option<crate::shell::Held>, allowed: crate::shell::Allowed) {
        if paths.is_empty() {
            return;
        }
        let told = checking(fsutil::first_on_network(std::iter::once(dest.as_path()).chain(paths.iter().map(PathBuf::as_path))));
        self.ask_telling(told, move || drop_asked(paths, dest, mods, allowed), move |s, dropped| s.dropped(dropped, held));
    }

    fn dropped(&mut self, dropped: Dropped, held: Option<crate::shell::Held>) {
        match dropped {
            Dropped::Nothing => {}
            Dropped::Linked(failed) => {
                for e in failed {
                    self.toast(e, true);
                }
                for pn in &mut self.panels {
                    pn.tab_mut().reload();
                }
            }
            Dropped::IntoItself => self.toast(tr("error.into_itself"), true),
            Dropped::Job(kind, paths, dest) => self.start_job_holding(kind, paths, Some(dest), held),
        }
    }

    pub(super) fn rename(&mut self, panel: u64, old: PathBuf, name: String) {
        let name = name.trim().to_string();
        if name == fsutil::display_name(&old) {
            return;
        }
        // A name Windows keeps for a device is refused, but for an item
        // already so named (made otherwise) changing its case alone: the
        // name is not new to it (#597).
        match fsutil::validate_name(&name) {
            Err("error.name_reserved") if old.file_name().is_some_and(|n| n.to_string_lossy().to_lowercase() == name.to_lowercase()) => {}
            Err(k) => {
                self.toast(tr(k), true);
                return;
            }
            Ok(()) => {}
        }
        // Not replacing: whether a name is taken (by another item, or by
        // this one in another case) is the file system's to say. Asked as
        // `ask_telling` does: on the network, off the UI thread (#474).
        let target = old.with_file_name(&name);
        let (told, to) = (checking(Some(old.as_path()).filter(|p| fsutil::on_network(p))), target.clone());
        let shown = self.panel(panel).map(|p| (p.tab().id, p.tab().path.clone()));
        let rename = move || {
            #[cfg(test)]
            fsutil::wait_while_held(&old);
            fsutil::rename_no_replace(&old, &to)
        };
        self.ask_telling(told, rename, move |s, renamed| match renamed {
            Ok(()) => {
                if let Some(p) = s.panel_mut(panel) {
                    if shown == Some((p.tab().id, p.tab().path.clone())) {
                        p.tab_mut().reload_and_select(target, false);
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => s.toast(trf("error.exists", &[("name", &name)]), true),
            Err(e) => s.toast(trf("error.rename", &[("error", &e)]), true),
        });
    }

    /// The shell's New > (a kind of file) was run in `dir`: the file it makes
    /// is named next, as in Explorer. Looked for on a thread of its own
    /// (the folder read every 100 ms, which on the network could stall the
    /// window, #474), for `NEW_FILE_WAIT` at most. The names there before
    /// are read now, before the shell makes the file; on the network, those
    /// the panel lists are taken instead, or, while it has not read them
    /// all, they are read first on that thread (a file made before then is
    /// not named, rather than one already there; nor is any, if they cannot
    /// be read).
    pub fn watch_new_file(&mut self, panel: u64, dir: PathBuf, ext: &str) {
        let names = |d: &Path| -> Option<HashSet<std::ffi::OsString>> {
            #[cfg(test)]
            fsutil::wait_while_held(d);
            fsutil::items(d).ok().map(|r| r.map(|e| e.file_name()).collect())
        };
        let before = if fsutil::on_network(&dir) {
            self.panel(panel).map(|p| p.tab()).filter(|t| t.path == dir).and_then(|t| t.listed_names())
        } else {
            names(&dir)
        };
        let (d, ext) = (dir.clone(), ext.to_lowercase());
        let look = move || {
            let before = before.or_else(|| names(&d))?;
            let until = Instant::now() + NEW_FILE_WAIT;
            while Instant::now() < until {
                if let Some(n) = names(&d).into_iter().flatten().find(|n| !before.contains(n) && n.to_string_lossy().to_lowercase().ends_with(&ext)) {
                    return Some(n);
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            None
        };
        self.ask_then(true, look, move |s, found| {
            let Some(name) = found else { return };
            if let Some(p) = s.panel_mut(panel) {
                if p.tab().path == dir {
                    p.tab_mut().reload_and_select(dir.join(name), true);
                }
            }
        });
    }

    /// Files dropped on this window by other programs (see
    /// `shell::accept_drops`), with the keys held as the button was let go
    /// and where.
    pub(super) fn handle_os_drop(&mut self, ctx: &Context) {
        for d in self.os_drops.take(self.hwnd) {
            self.os_dropped(ctx, d);
        }
    }

    fn os_dropped(&mut self, ctx: &Context, d: crate::shell::OsDrop) {
        // Into the folder of the item dropped on, if a folder's, else into
        // the panel under the pointer, which becomes active (its status bar
        // shows the progress); the active one elsewhere. As the drag over
        // the window showed (see `show_drop_places`), a move or a link the
        // source does not allow copied (`shell::Allowed`).
        let ppp = ctx.pixels_per_point();
        let (cx, cy) = platform::screen_to_client(self.hwnd, d.at.0, d.at.1);
        let pos = Pos2::new(cx as f32 / ppp, cy as f32 / ppp);
        if let Some((id, _)) = self.panel_rects.iter().find(|(_, r)| r.contains(pos)) {
            self.active_panel = *id;
        }
        let dest = d.into.unwrap_or_else(|| self.tab().path.clone());
        if fsutil::is_this_pc(&dest) {
            return;
        }
        self.drop_held(d.paths, dest, d.mods, d.held, d.allowed);
    }

    /// Where a drop on this window goes, as drawn now (the panels, their
    /// folders, the active one, and while a drag from another program is
    /// over it, the items it may go into, see `os_drag`): what such a drag
    /// shows over it (see `shell::accept_drops`), drawn or not meanwhile.
    pub(super) fn show_drop_places(&mut self, ctx: &Context) {
        let items = self.os_drag.take().map(|d| d.items).unwrap_or_default();
        let panels = self.panel_rects.iter().filter_map(|(id, r)| self.panel(*id).map(|p| (*r, p.tab().path.as_path())));
        self.os_drops.set_places(self.hwnd, ctx.pixels_per_point(), panels, &self.tab().path, items);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a drop does is asked with the end of the process held off: off
    /// the UI thread (on the network), an item on Google Drive's drive
    /// would leave FileR behind for good were it closed meanwhile (#555).
    /// Moved, and linked (the shortcut made).
    #[test]
    fn a_drop_is_asked_with_the_end_of_the_process_held_off() {
        let dir = std::env::temp_dir().join(format!("filer_drop_held_off_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let to = dir.join("to");
        std::fs::create_dir_all(&to).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let drop_with = |mods: Modifiers| {
            let (f, t) = (file.clone(), to.clone());
            platform::held_off(&file, move || {
                crate::shell::com_init();
                drop_asked(vec![f], t, mods, crate::shell::Allowed::ALL)
            })
        };
        let (held, dropped) = drop_with(Modifiers::NONE);
        assert!(held, "moved");
        assert!(matches!(&dropped, Dropped::Job(OpKind::Move, sources, d) if *sources == [file.clone()] && *d == to));
        let (held, dropped) = drop_with(Modifiers::ALT);
        assert!(held, "linked");
        assert!(matches!(&dropped, Dropped::Linked(failed) if failed.is_empty()));
        assert_eq!(std::fs::read_dir(&to).unwrap().count(), 1, "the shortcut made");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A drop into a folder whose name ends in a dot (`d.`) is a drop into
    /// it, there without `d` too: Win32 would look for `d` (#592).
    #[test]
    fn a_drop_into_a_folder_named_with_a_dot_at_its_end_goes_into_it() {
        let dir = std::env::temp_dir().join(format!("filer_drop_into_dot_{}", std::process::id()));
        let verbatim = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
        let _ = std::fs::remove_dir_all(verbatim(&dir));
        let d_dot = dir.join("d.");
        std::fs::create_dir_all(verbatim(&d_dot)).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let dropped = drop_asked(vec![file.clone()], d_dot.clone(), Modifiers::NONE, crate::shell::Allowed::ALL);
        assert!(matches!(&dropped, Dropped::Job(OpKind::Move, sources, d) if *sources == [file.clone()] && *d == d_dot), "moved into d.");
        std::fs::remove_dir_all(verbatim(&dir)).unwrap();
    }

    /// A shortcut dropped into a folder whose name ends in a dot (`d.`, by
    /// `d`) is not made: the shell would save it in `d`, over the one of
    /// that name there (found free in `d.`), as it would make one to an
    /// item so named lead to the other. Told as an error (#583).
    #[test]
    fn no_shortcut_is_made_where_the_shell_takes_the_name_for_another() {
        let dir = std::env::temp_dir().join(format!("filer_drop_link_dot_{}", std::process::id()));
        let verbatim = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
        let _ = std::fs::remove_dir_all(&dir);
        let (d, d_dot) = (dir.join("d"), dir.join("d."));
        std::fs::create_dir_all(&d).unwrap();
        std::fs::create_dir(verbatim(&d_dot)).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let name = format!("{}.lnk", trf("drag.link_name", &[("name", &fsutil::display_name(&file))]));
        std::fs::write(d.join(&name), "kept").unwrap();
        let (t, f) = (d_dot.clone(), file.clone());
        let dropped = std::thread::spawn(move || {
            crate::shell::com_init();
            drop_asked(vec![f], t, Modifiers::ALT, crate::shell::Allowed::ALL)
        })
        .join()
        .unwrap();
        assert!(matches!(&dropped, Dropped::Linked(failed) if failed.len() == 1), "told");
        assert_eq!(std::fs::read(d.join(&name)).unwrap(), b"kept", "the one in d left as it was");
        assert_eq!(std::fs::read_dir(verbatim(&d_dot)).unwrap().count(), 0, "none made in d.");
        // Removed by its exact name, not as d.
        std::fs::remove_dir(verbatim(&d_dot)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
