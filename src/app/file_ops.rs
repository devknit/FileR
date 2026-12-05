//! File operations: opening files, copying, moving, pasting, dropping,
//! renaming, and the file the shell's New menu makes.

use super::*;

impl App {
    /// Opens a file with its associated application, from a thread of its
    /// own: ShellExecute can wait for a long time (or for good) and would
    /// freeze the window.
    /// A shortcut to a folder goes to the folder in the active tab instead
    /// (Google Drive's shortcuts would open in the browser).
    pub fn open_file(&mut self, path: &Path) {
        if let Some(dir) = fsutil::folder_shortcut(path) {
            self.tab_mut().navigate(dir);
            return;
        }
        self.open_file_with(path, "");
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

    // ------------------------------------------------------------ file ops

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

    pub fn drop_paths(&mut self, paths: Vec<PathBuf>, dest: PathBuf, mods: Modifiers) {
        if paths.is_empty() || !dest.is_dir() {
            return;
        }
        let op = crate::tab::drop_op(&paths, &dest, mods);
        if op == crate::tab::DropOp::Nothing {
            return;
        }
        if op == crate::tab::DropOp::Link {
            for p in &paths {
                let name = trf("drag.link_name", &[("name", &fsutil::display_name(p))]);
                let lnk = fsutil::unique_target(&dest, &format!("{name}.lnk"), false);
                if let Err(e) = crate::shell::create_shortcut(p, &lnk) {
                    self.toast(e.message().to_string(), true);
                }
            }
            for pn in &mut self.panels {
                pn.tab_mut().reload();
            }
            return;
        }
        let copy = op == crate::tab::DropOp::Copy;
        if paths.iter().any(|p| fsutil::is_within(&dest, p)) {
            self.toast(tr("error.into_itself"), true);
            return;
        }
        let paths = crate::tab::drop_sources(paths, &dest, mods);
        self.start_job(if copy { OpKind::Copy } else { OpKind::Move }, paths, Some(dest));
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
        let target = old.with_file_name(&name);
        let case_only = target.to_string_lossy().to_lowercase() == old.to_string_lossy().to_lowercase();
        if target.exists() && !case_only {
            self.toast(trf("error.exists", &[("name", &name)]), true);
            return;
        }
        match std::fs::rename(&old, &target) {
            Ok(()) => {
                if let Some(p) = self.panel_mut(panel) {
                    p.tab_mut().reload_and_select(target, false);
                }
            }
            Err(e) => self.toast(trf("error.rename", &[("error", &e)]), true),
        }
    }

    /// The shell's New > (a kind of file) was run in `dir`: the file it makes
    /// is named next, as in Explorer.
    pub fn watch_new_file(&mut self, panel: u64, dir: PathBuf, ext: &str) {
        let before = std::fs::read_dir(&dir).map(|r| r.flatten().map(|e| e.file_name()).collect()).unwrap_or_default();
        self.new_file = Some(NewFile { panel, dir, ext: ext.to_lowercase(), before, until: Instant::now() + NEW_FILE_WAIT });
    }

    pub(super) fn poll_new_file(&mut self) {
        let Some(w) = &self.new_file else { return };
        if Instant::now() > w.until {
            self.new_file = None;
            return;
        }
        let found = std::fs::read_dir(&w.dir).ok().and_then(|r| {
            r.flatten()
                .map(|e| e.file_name())
                .find(|n| !w.before.contains(n) && n.to_string_lossy().to_lowercase().ends_with(&w.ext))
        });
        match found {
            Some(name) => {
                let w = self.new_file.take().unwrap();
                if let Some(p) = self.panel_mut(w.panel) {
                    if p.tab().path == w.dir {
                        p.tab_mut().reload_and_select(w.dir.join(name), true);
                    }
                }
            }
            None => self.ctx.request_repaint_after(Duration::from_millis(100)),
        }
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
