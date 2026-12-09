//! The shell's context menu: asking for it, opening it once built, and
//! looking up which shell extension adds which item.

use super::*;

/// A drop on a file through its drop handler: the file, and the effect it
/// told on the drop (None: it refused the items, not dropped on) or why it
/// failed.
pub type Dropped = (PathBuf, Result<Option<u32>, String>);

/// The token of a context menu of FileR's own items alone, with no menu of
/// the shell's behind it (none is ever given this one).
pub const OWN_MENU: u64 = 0;

impl App {
    /// Whether the shell was handed what `r` is of (its menus, Properties,
    /// opening, a drag out, a drop on a file, Explorer, the terminal); the
    /// user told why not (see `platform::NotHanded`): a device's name, or
    /// one ending in a dot or a space.
    pub(crate) fn handed(&mut self, r: Result<(), platform::NotHanded>) -> bool {
        match r {
            Ok(()) => true,
            Err(platform::NotHanded(name)) => {
                let why = if fsutil::device_alone(name.as_ref()) { "error.shell_device_name" } else { "error.shell_name" };
                self.toast(trf(why, &[("name", &name)]), true);
                false
            }
        }
    }

    /// Whether `paths` may be handed to the shell: one it would take for
    /// another item is not (`x` for `x.`, with or without `\\?\`, #592),
    /// and the user told why.
    pub(crate) fn shell_may_take<'a>(&mut self, paths: impl IntoIterator<Item = &'a Path>) -> bool {
        self.handed(platform::shell_takes(paths))
    }

    pub fn open_context_menu(&mut self, panel: u64, background: bool) {
        self.active_panel = panel;
        let dir = self.tab().path.clone();
        if fsutil::is_this_pc(&dir) && background {
            return;
        }
        let paths = if background { Vec::new() } else { self.tab().targets() };
        let handed = if background { std::slice::from_ref(&dir) } else { paths.as_slice() };
        // The shell would take one for another item: FileR's own items
        // alone, renaming it among them, as the user is told to (#596).
        if !self.shell_may_take(handed.iter().map(PathBuf::as_path)) {
            let anchor = self.menu_anchor(panel);
            if let Some((old, _, _, _, _)) = self.pending_menu.take() {
                self.menus.close(old);
            }
            let items = crate::ui_popups::own_menu(background);
            self.open_popup(Popup::Context { st: PaletteState::default(), token: OWN_MENU, items, stack: Vec::new(), paths, anchor, icons: HashMap::new() });
            return;
        }
        let target = if background {
            Target::Background(dir)
        } else if paths.is_empty() {
            return;
        } else if crate::shell::common_parent(&paths).is_none() {
            self.toast(tr("error.menu_mixed_folders"), true);
            return;
        } else {
            Target::Items(paths.clone())
        };
        let anchor = self.menu_anchor(panel);
        if let Some((old, _, _, _, _)) = self.pending_menu.take() {
            self.menus.close(old);
        }
        let token = self.menus.request(self.hwnd, target);
        self.pending_menu = Some((token, anchor, paths, Instant::now(), self.wins.list[self.wins.cur].vid));
    }

    /// Where a context menu of `panel` opens: at the pointer (File Pilot
    /// opens it at the pointer's x, just below the title bar); without a
    /// pointer over the panel (the menu key), near the panel's top left.
    fn menu_anchor(&self, panel: u64) -> Pos2 {
        let rect = self.panel_rect(panel);
        self.ctx
            .input(|i| i.pointer.hover_pos())
            .filter(|p| rect.contains(*p))
            .unwrap_or(Pos2::new(rect.left() + 160.0, rect.top() + self.title_h()))
    }

    /// Opens menus the shell worker has finished building.
    pub(super) fn poll_menus(&mut self) {
        while let Ok((path, r)) = self.opened.1.try_recv() {
            match r {
                Ok(()) => self.state.touch_recent(&path),
                Err(platform::Unopened::NotHanded(n)) => {
                    self.handed(Err(n));
                }
                Err(platform::Unopened::Missing) => {
                    let device = fsutil::altered_name(&path).is_some_and(fsutil::device_alone);
                    self.toast(trf(if device { "error.missing_device_named" } else { "error.missing_as_named" }, &[("path", &path.display())]), true);
                }
                Err(platform::Unopened::Failed(e)) => self.toast(trf("error.open", &[("error", &e)]), true),
            }
        }
        // A file that refused a drop says so, and is no recent. One dropped
        // on is, whatever effect it told (none for a move done as an
        // optimized one, or a drop done later).
        while let Ok((path, r)) = self.dropped.1.try_recv() {
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            match r {
                Ok(None) => self.toast(trf("error.drop_refused", &[("name", &name)]), true),
                Ok(Some(_)) => self.state.touch_recent(&path),
                Err(e) => self.toast(trf("error.drop_on", &[("name", &name), ("error", &e)]), true),
            }
        }
        // A shell extension that never answers would otherwise look like a
        // right click that did nothing.
        if let Some((token, _, _, at, _)) = &self.pending_menu {
            let token = *token;
            if at.elapsed() > Duration::from_secs(3) && self.menu_wait_noted != token {
                self.menu_wait_noted = token;
                self.toast(tr("toast.menu_waiting"), false);
            }
            self.ctx.request_repaint_after(Duration::from_millis(250));
        }
        for reply in self.menus.poll() {
            match reply {
                Reply::Ready { token, items } => {
                    let Some((_, anchor, paths, _, vid)) = self.pending_menu.take_if(|(t, _, _, _, _)| *t == token) else {
                        self.menus.close(token);
                        continue;
                    };
                    // The window right-clicked no longer in front (another
                    // window of FileR taken meanwhile): not shown, as it
                    // would close at once there (#393).
                    if self.wins.last_focused != vid {
                        self.menus.close(token);
                        continue;
                    }
                    let mut icons = HashMap::new();
                fn walk(ctx: &Context, items: &[crate::shell::MenuItem], path: &mut Vec<usize>, out: &mut HashMap<Vec<usize>, egui::TextureHandle>) {
                    for (i, it) in items.iter().enumerate() {
                        path.push(i);
                        if let Some(img) = &it.icon {
                            out.insert(path.clone(), crate::icons::texture(ctx, &format!("menu-{path:?}"), img));
                        }
                        walk(ctx, &it.submenu, path, out);
                        path.pop();
                    }
                }
                    walk(&self.ctx, &items, &mut Vec::new(), &mut icons);
                    // In the window right-clicked, not the one handling the reply.
                    self.open_popup_in(Popup::Context { st: PaletteState::default(), token, items, stack: Vec::new(), paths, anchor, icons }, vid);
                    self.ctx.request_repaint_of(vid);
                }
                Reply::Failed { token, error } => {
                    if self.pending_menu.take_if(|(t, _, _, _, _)| *t == token).is_some() || !error.is_empty() {
                        self.toast(error, true);
                    }
                }
                Reply::Probed { clsid, items } => {
                    self.state.extension_items.insert(clsid, items);
                }
                Reply::ProbeDone => self.ext_probing = false,
                Reply::Invoked { .. } => {}
            }
        }
        if let Some(rx) = &self.ext_scan_rx {
            if let Ok(list) = rx.try_recv() {
                self.ext_scan = Some(std::sync::Arc::new(list));
                self.ext_scan_rx = None;
            }
        }
    }

    /// Starts looking up the registered shell extensions (once).
    pub fn ensure_ext_scan(&mut self) {
        if self.ext_scan.is_some() || self.ext_scan_rx.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = self.ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(crate::shell_block::scan_extensions());
            ctx.request_repaint();
        });
        self.ext_scan_rx = Some(rx);
    }

    /// The DLL kept out with the current options without being listed.
    pub fn ignored_automatically(&self) -> Option<&'static str> {
        crate::shell_block::automatic(&self.opts.ignored_shell_extensions, self.opts.load_work_folders_extension, self.work_folders_unused)
    }

    /// The DLLs kept out with the current options (lowercase): those listed,
    /// and the one kept out without being listed.
    pub fn ignored_dlls(&self) -> Vec<String> {
        let listed = &self.opts.ignored_shell_extensions;
        listed.iter().map(String::as_str).chain(self.ignored_automatically()).map(str::to_lowercase).collect()
    }

    /// Looks up which items each (not ignored) context menu handler adds to
    /// the menu of `target`.
    pub fn probe_target(&mut self, target: Target) {
        let Some(scan) = self.ext_scan.clone() else { return };
        let ignored = self.ignored_dlls();
        let clsids: Vec<String> = scan
            .iter()
            .filter(|d| !ignored.contains(&d.file.to_lowercase()))
            .flat_map(|d| d.classes.iter())
            .filter(|c| c.roles.contains(&crate::shell_block::Role::ContextMenu))
            .map(|c| c.clsid.clone())
            .collect();
        self.ext_probing = true;
        self.menus.probe(self.hwnd, target, clsids);
    }

    /// The DLL whose context menu handler was seen adding `label`.
    pub fn extension_of_item(&self, label: &str) -> Option<String> {
        let scan = self.ext_scan.as_ref()?;
        let clsid = self.state.extension_items.iter().find(|(_, items)| items.iter().any(|i| i == label)).map(|(c, _)| c)?;
        scan.iter().find(|d| d.classes.iter().any(|c| &c.clsid == clsid)).map(|d| d.file.clone())
    }

    /// Looks up which items each (not ignored) context menu handler adds to
    /// the menu of the selected item, the first file, or the folder itself:
    /// the first of them the shell is handed (not `x.`, of which it gives
    /// no menu, #596); else of the temporary folder's empty area.
    pub fn probe_extensions(&mut self) {
        let Some(scan) = self.ext_scan.clone() else { return };
        let ignored = self.ignored_dlls();
        let clsids: Vec<String> = scan
            .iter()
            .filter(|d| !ignored.contains(&d.file.to_lowercase()))
            .flat_map(|d| d.classes.iter())
            .filter(|c| c.roles.contains(&crate::shell_block::Role::ContextMenu))
            .map(|c| c.clsid.clone())
            .collect();
        let t = self.tab();
        if fsutil::is_this_pc(&t.path) {
            return;
        }
        let takes = |p: &Path| platform::shell_takes([p]).is_ok();
        let file = t.targets().into_iter().find(|p| takes(p)).or_else(|| t.rows.iter().find(|r| !r.e.is_dir && takes(&r.e.path)).map(|r| r.e.path.clone()));
        let folder = Some(t.path.clone()).filter(|p| takes(p)).unwrap_or_else(|| std::env::temp_dir().components().collect());
        let (target, name) = match file {
            Some(f) => (Target::Items(vec![f.clone()]), fsutil::display_name(&f)),
            None => (Target::Background(folder.clone()), fsutil::display_name(&folder)),
        };
        self.ext_sample = Some(name);
        self.ext_probing = true;
        self.menus.probe(self.hwnd, target, clsids);
    }
}
