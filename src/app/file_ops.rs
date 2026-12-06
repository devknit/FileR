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
}

impl Default for Asked {
    fn default() -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        Self { tx, rx, last: 0 }
    }
}

/// What is done with the answer, on the UI thread.
type Finish = Box<dyn FnOnce(&mut App) + Send>;

/// Where an answer was asked for: the window, and for a place to go to,
/// which one and the window's active panel and tab (by id, and the folder
/// it showed).
struct Asking {
    window: egui::ViewportId,
    place: Option<(u64, u64, u64, PathBuf)>,
}

/// What a drop does, found out (see `drop_asked`).
enum Dropped {
    Nothing,
    /// Shortcuts made, with the errors of those that could not be.
    Linked(Vec<String>),
    IntoItself,
    Job(OpKind, Vec<PathBuf>, PathBuf),
}

/// What dropping `paths` into `dest` does, asking the file system (whether
/// `dest` is a folder, the volumes, whether it is inside one of the items)
/// and making the shortcuts asked for: may wait on the network.
fn drop_asked(paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) -> Dropped {
    #[cfg(test)]
    fsutil::wait_while_held(&dest);
    if paths.is_empty() || !dest.is_dir() {
        return Dropped::Nothing;
    }
    let op = crate::tab::drop_op_asked(&paths, &dest, mods);
    if op == crate::tab::DropOp::Nothing {
        return Dropped::Nothing;
    }
    if op == crate::tab::DropOp::Link {
        let failed = paths
            .iter()
            .filter_map(|p| {
                let name = trf("drag.link_name", &[("name", &fsutil::display_name(p))]);
                let lnk = fsutil::unique_target(&dest, &format!("{name}.lnk"), false);
                crate::shell::create_shortcut(p, &lnk).err().map(|e| e.message().to_string())
            })
            .collect();
        return Dropped::Linked(failed);
    }
    if paths.iter().any(|p| fsutil::is_within(&dest, p)) {
        return Dropped::IntoItself;
    }
    let kind = if op == crate::tab::DropOp::Copy { OpKind::Copy } else { OpKind::Move };
    Dropped::Job(kind, crate::tab::drop_sources(paths, &dest, mods), dest)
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
        let links = targets.iter().any(|(p, dir)| !dir && fsutil::is_shortcut(p));
        self.ask_then_go(
            links,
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
        self.ask_then_go(fsutil::on_network(&path), move || fsutil::is_folder(&p), move |s, dir| if dir { folder(s, path) } else { other(s, path) });
    }

    /// Asks `ask` (of the file system), then does `finish` with the answer
    /// in this window: at once unless `slow`; else `ask` on a thread of its
    /// own, `finish` once it answers, in this window if still open (else in
    /// the current one: what was asked for, a drop or a tab opened again,
    /// is still done).
    pub(crate) fn ask_then<T: Send + 'static>(&mut self, slow: bool, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        self.ask_in(slow, None, ask, finish);
    }

    /// As `ask_then`, for going to a place (a folder, a file opened): once
    /// it answers, not done when another place was asked for meanwhile, or
    /// the window closed (or the main window took it over), or its active
    /// panel, tab or the tab's folder changed.
    pub(crate) fn ask_then_go<T: Send + 'static>(&mut self, slow: bool, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        self.asked.last += 1;
        let t = self.tab();
        let place = (self.asked.last, self.active_panel, t.id, t.path.clone());
        self.ask_in(slow, Some(place), ask, finish);
    }

    fn ask_in<T: Send + 'static>(&mut self, slow: bool, place: Option<(u64, u64, u64, PathBuf)>, ask: impl FnOnce() -> T + Send + 'static, finish: impl FnOnce(&mut App, T) + Send + 'static) {
        if !slow {
            let v = ask();
            finish(self, v);
            return;
        }
        let asking = Asking { window: self.wins.list[self.wins.cur].vid, place };
        let (tx, ctx) = (self.asked.tx.clone(), self.ctx.clone());
        crate::shell::spawn_sta(Duration::ZERO, move || {
            let v = ask();
            let finish: Finish = Box::new(move |s: &mut App| finish(s, v));
            let _ = tx.send((asking, finish));
            ctx.request_repaint();
        });
    }

    /// Finishes what was asked (see `ask_then`) once answered, in the
    /// window it was asked in.
    pub(super) fn poll_asked(&mut self) {
        while let Ok((asking, finish)) = self.asked.rx.try_recv() {
            let window = self.wins.list.iter().position(|w| w.vid == asking.window && !w.closing);
            let cur = self.wins.cur;
            match asking.place {
                Some((seq, panel, tab, path)) => {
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
    }

    /// Opens a file as `open_file` does, with command-line arguments.
    pub fn open_file_with(&mut self, path: &Path, args: &str) {
        let tx = self.opened.0.clone();
        let ctx = self.ctx.clone();
        let path = path.to_path_buf();
        let args = args.to_string();
        // Tests never start the user's programs: the file counts as opened.
        if cfg!(test) {
            let _ = tx.send((path, Ok(())));
            return;
        }
        crate::shell::spawn_sta(Duration::from_secs(2), move || {
            let r = platform::shell_open(&path, &args);
            let _ = tx.send((path, r));
            ctx.request_repaint();
        });
    }

    pub fn start_job(&mut self, kind: OpKind, sources: Vec<PathBuf>, dest: Option<PathBuf>) {
        if !sources.is_empty() {
            self.jobs.push(ops::start(kind, sources, dest, self.ctx.clone()));
        }
    }

    pub(crate) fn set_clipboard(&mut self, paths: Vec<PathBuf>, cut: bool) {
        if paths.is_empty() || fsutil::is_this_pc(&self.tab().path) {
            return;
        }
        if !platform::clipboard_set_files(&paths, cut) {
            self.toast(tr("status.clipboard_failed"), true);
            return;
        }
        let n = paths.len();
        self.cut_set = if cut { paths.iter().cloned().collect() } else { HashSet::new() };
        self.clipboard = Some((paths, cut));
        self.toast(trf(if cut { "status.cut" } else { "status.copied" }, &[("count", &n)]), false);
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
    /// system as `ask_then` does, on a thread of its own when on the network.
    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) {
        if paths.is_empty() {
            return;
        }
        let slow = fsutil::any_on_network(std::iter::once(dest.as_path()).chain(paths.iter().map(PathBuf::as_path)));
        self.ask_then(slow, move || drop_asked(paths, dest, mods), |s, dropped| s.dropped(dropped));
    }

    fn dropped(&mut self, dropped: Dropped) {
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
            Dropped::Job(kind, paths, dest) => self.start_job(kind, paths, Some(dest)),
        }
    }

    pub(super) fn rename(&mut self, panel: u64, old: PathBuf, name: String) {
        let name = name.trim().to_string();
        if name == fsutil::display_name(&old) {
            return;
        }
        if let Err(k) = fsutil::validate_name(&name) {
            self.toast(tr(k), true);
            return;
        }
        // Not replacing: whether a name is taken (by another item, or by
        // this one in another case) is the file system's to say. Asked as
        // `ask_then` does: on the network, off the UI thread (#474).
        let target = old.with_file_name(&name);
        let (slow, to) = (fsutil::on_network(&old), target.clone());
        let shown = self.panel(panel).map(|p| (p.tab().id, p.tab().path.clone()));
        let rename = move || {
            #[cfg(test)]
            fsutil::wait_while_held(&old);
            fsutil::rename_no_replace(&old, &to)
        };
        self.ask_then(slow, rename, move |s, renamed| match renamed {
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
            std::fs::read_dir(d).ok().map(|r| r.flatten().map(|e| e.file_name()).collect())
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

    pub(super) fn handle_os_drop(&mut self, ctx: &Context) {
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if dropped.is_empty() {
            return;
        }
        // Into the panel under the pointer, which becomes active (its status
        // bar shows the progress); the active one without a pointer.
        if let Some(pos) = ctx.input(|i| i.pointer.latest_pos()) {
            if let Some((id, _)) = self.panel_rects.iter().find(|(_, r)| r.contains(pos)) {
                self.active_panel = *id;
            }
        }
        let dest = self.tab().path.clone();
        if fsutil::is_this_pc(&dest) {
            return;
        }
        let mods = ctx.input(|i| i.modifiers);
        self.drop_paths(dropped, dest, mods);
    }
}
