//! The command, GoTo and context menu palettes.

use super::*;
use crate::ui_chrome::small_icon_px;

impl App {
    // ------------------------------------------------------------ commands

    pub(super) fn commands_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut open_cat: Option<Cat>) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let pinned: Vec<String> = self.state.quick_commands();
        let mut rows: Rows<Result<Cat, Cmd>> = Rows::default();
        let cmd_row = |info: &commands::Info, hl: Vec<(usize, usize)>, cat_label: bool| -> PRow {
            let title = tr(&format!("cmd.{}", info.id));
            PRow {
                title,
                hl,
                desc: Some(tr(&format!("cmd.{}.desc", info.id))),
                right: RowRight::Chips(commands::chips(info.cmd)),
                category: cat_label.then(|| (info.cat.glyph(), tr(info.cat.key()))),
                pinned: Some(pinned.iter().any(|p| p == info.id)),
                action: Some(glyph::KEYBOARD),
                ..Default::default()
            }
        };
        if q.is_empty() {
            for cat in Cat::ALL {
                let open = open_cat == Some(cat);
                rows.push(PRow {
                    header: true,
                    expanded: open,
                    icon: RowIcon::Glyph(cat.glyph()),
                    title: tr(cat.key()),
                    ..Default::default()
                }, Ok(cat));
                if open {
                    let list: Vec<&commands::Info> = if cat == Cat::Quick {
                        pinned.iter().filter_map(|id| commands::by_id(id)).collect()
                    } else {
                        commands::ALL.iter().filter(|i| i.cat == cat).collect()
                    };
                    for info in list {
                        rows.push(PRow { indent: 22.0, ..cmd_row(info, Vec::new(), false) }, Err(info.cmd));
                    }
                }
            }
        } else {
            let mut scored: Vec<(usize, &commands::Info, Vec<(usize, usize)>)> = Vec::new();
            for info in commands::ALL {
                let title = tr(&format!("cmd.{}", info.id));
                let en = format!("{} {}", info.id.replace('_', " "), title);
                if let Some(hl) = match_name(&q, &title) {
                    let score = if hl.len() == 1 { 0 } else { hl.len() };
                    scored.push((score, info, hl));
                } else if match_name(&q, &en).is_some() || tr(&format!("cmd.{}.desc", info.id)).to_lowercase().contains(&q) {
                    scored.push((100, info, Vec::new()));
                }
            }
            scored.sort_by_key(|s| s.0);
            for (_, info, hl) in scored {
                rows.push(cmd_row(info, hl, true), Err(info.cmd));
            }
        }
        let spec = self.spec("commands", tr("palette.commands"), self.basic_footer(), false);
        match palette::show(ctx, &self.pal, &mut st, &spec, rows.rows()) {
            PEvent::Close => return None,
            PEvent::Activate(i) | PEvent::Right(i) | PEvent::Tab(i) | PEvent::CtrlEnter(i) => match rows.get(i).cloned() {
                Some(Ok(cat)) => {
                    open_cat = if open_cat == Some(cat) { None } else { Some(cat) };
                }
                Some(Err(cmd)) => {
                    self.exec(cmd);
                    return match self.overlay.popup.take() {
                        Some(p) => Some(p),
                        None => None,
                    };
                }
                None => {}
            },
            PEvent::Action(i) => {
                if let Some(Err(cmd)) = rows.get(i) {
                    return Some(Popup::KeyEdit { cmd: *cmd, st: palette::PaletteState::default(), capture: false, pending: None, from_list: false });
                }
            }
            PEvent::TogglePin(i) => {
                if let Some(Err(cmd)) = rows.get(i) {
                    let id = commands::info(*cmd).id.to_string();
                    let mut list = pinned.clone();
                    if let Some(k) = list.iter().position(|p| *p == id) {
                        list.remove(k);
                    } else {
                        list.push(id);
                    }
                    self.state.pinned_commands = list;
                    self.state.pinned_chosen = true;
                    self.save_state();
                }
            }
            _ => {}
        }
        Some(Popup::Commands { st, open_cat })
    }

    // ------------------------------------------------------------ goto

    pub(super) fn goto_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut collapsed: std::collections::HashSet<&'static str>, mut nav: crate::app::GoNav) -> Option<Popup> {
        let q = st.query.trim().to_string();
        let mut rows: Rows<GoTarget> = Rows::default();
        let icon_px = small_icon_px(ctx.pixels_per_point());
        let looks_like_path = q.contains('\\') || q.contains('/') || q.contains(':') || q.starts_with('~') || q.starts_with('%');
        // The browsed folder is still being read (on a thread).
        let mut loading = false;
        if q.is_empty() {
            // Network places are not asked every frame (a share that is gone
            // would stall the window).
            let recents: Vec<PathBuf> = self.state.recents.iter().filter(|p| fsutil::is_unc(p) || self.probe.may_be_folder(p)).take(12).cloned().collect();
            let drives = self.drives.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let sections: [(&'static str, char, Vec<(PathBuf, String, Option<f32>)>); 3] = [
                ("sidebar.recents", glyph::RECENT, recents.into_iter().map(|p| (p.clone(), fsutil::display_name(&p), None)).collect()),
                (
                    "sidebar.bookmarks",
                    glyph::STAR,
                    // Folders only: the palette goes to a place.
                    crate::bookmarks::links(self.bm_tree()).into_iter().filter(|l| fsutil::is_unc(&l.path) || self.probe.kind(&l.path) != Some(crate::probe::Kind::File)).map(|l| (l.path.clone(), l.label(), None)).collect(),
                ),
                (
                    "sidebar.storage",
                    glyph::DRIVE,
                    drives
                        .iter()
                        .map(|d| {
                            let e = fsutil::Entry::drive(d);
                            let used = if d.total > 0 { Some(1.0 - d.free as f32 / d.total as f32) } else { None };
                            (d.root.clone(), e.name, used)
                        })
                        .collect(),
                ),
            ];
            for (key, g, items) in sections {
                let open = !collapsed.contains(key);
                rows.push(PRow { header: true, expanded: open, icon: RowIcon::Glyph(g), title: tr(key), ..Default::default() }, GoTarget::Header(key));
                if open {
                    for (path, name, bar) in items {
                        let tex = self.icons.item_icon(&icon_source(&path), icon_px);
                        let trail = if bar.is_some() { None } else { Some(compact(&path)) };
                        rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, trail, bar, indent: 14.0, ..Default::default() }, GoTarget::Path(path));
                    }
                }
            }
        } else if looks_like_path {
            let expanded = fsutil::expand_path(&q);
            let slash = q.ends_with('\\') || q.ends_with('/');
            // A server alone ("\\NAS") is browsed like a folder: its shares.
            let server_only = fsutil::unc_server(&expanded).is_some();
            // A drive alone ("C:", made "C:\"): its root, asking nothing of
            // the file system (this runs every frame; a network drive that
            // does not answer would stall the window, #474).
            let drive = q.ends_with(':') && expanded.as_os_str().len() == 3;
            let (dir, partial) = if slash || server_only || drive {
                (expanded.clone(), String::new())
            } else {
                (
                    fsutil::parent_dir(&expanded),
                    fsutil::display_name(&expanded).to_lowercase(),
                )
            };
            // "E:\\dir\\" lists the folder's contents like File Pilot's address
            // bar; a partial name narrows them down. Read off the UI thread
            // (a network folder can take a while).
            let listing = partial.is_empty();
            let entries = self.goto_listing(&dir);
            let typed_exists = server_only && !slash
                || !listing && entries.as_ref().is_some_and(|v| v.iter().any(|(p, _)| p.to_string_lossy().eq_ignore_ascii_case(&expanded.to_string_lossy())));
            if typed_exists {
                let tex = self.icons.item_icon(&icon_source(&expanded), icon_px);
                rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: expanded.display().to_string(), ..Default::default() }, GoTarget::Path(expanded.clone()));
            }
            loading = entries.is_none();
            if loading {
                rows.push(PRow { title: tr("palette.loading"), ..Default::default() }, GoTarget::Nothing);
            }
            let skip = typed_exists.then_some(expanded.as_path());
            for (sub, name, hl) in goto_matches(entries.as_deref().map_or(&[], |v| v.as_slice()), &partial, skip) {
                let tex = self.icons.item_icon(&icon_source(sub), icon_px);
                let trail = if listing { None } else { Some(compact(&dir)) };
                rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, hl, trail, ..Default::default() }, GoTarget::Path(sub.clone()));
            }
        } else {
            let mut pool: Vec<PathBuf> = self.state.recents.clone();
            pool.extend(crate::bookmarks::flatten(self.bm_tree()).into_iter().filter(|p| self.probe.kind(p) != Some(crate::probe::Kind::File)));
            pool.extend(fsutil::known_folders().into_iter().map(|(_, p)| p));
            let mut seen = std::collections::HashSet::new();
            let ql = q.to_lowercase();
            for p in pool {
                if !seen.insert(p.clone()) || !fsutil::is_unc(&p) && !self.probe.may_exist(&p) {
                    continue;
                }
                let name = fsutil::display_name(&p);
                if let Some(hl) = match_name(&ql, &name) {
                    let tex = self.icons.item_icon(&icon_source(&p), icon_px);
                    rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, hl, trail: Some(compact(&p)), ..Default::default() }, GoTarget::Path(p));
                }
            }
        }
        let footer = vec![
            (vec!["Up", "Down"], tr("hint.navigate")),
            (vec!["Enter"], tr("hint.use")),
            (vec!["Tab"], tr("hint.expand")),
            (vec!["Ctrl+Enter"], tr("hint.open_in_panel")),
            (vec!["Escape"], tr("hint.dismiss")),
        ];
        // After "up": the folder we came from is chosen once the listing is
        // read (and forgotten if the listing does not have it).
        if let Some(want) = nav.select.take_if(|_| !loading) {
            if let Some(i) = rows.position(|t| matches!(t, GoTarget::Path(p) if fsutil::same_spelling(p, &want))) {
                st.select(i);
            }
        }
        // The folder the query browses (for "up").
        let browsing = looks_like_path.then(|| {
            let e = fsutil::expand_path(&q);
            if q.ends_with('\\') || q.ends_with('/') || fsutil::unc_server(&e).is_some() { e } else { fsutil::parent_dir(&e) }
        });
        let up_to = browsing.as_ref().and_then(|d| Some(fsutil::parent_dir(d)).filter(|p| !p.as_os_str().is_empty()).map(|p| (p, d.clone())));
        let mut spec = self.spec("goto", tr("palette.goto"), footer, false);
        spec.nav = Some([!nav.back.is_empty(), !nav.forward.is_empty(), up_to.is_some()]);
        spec.folder = browsing.is_some();
        match palette::show(ctx, &self.pal, &mut st, &spec, rows.rows()) {
            PEvent::Close => return None,
            PEvent::Activate(i) => match rows.get(i) {
                Some(GoTarget::Header(k)) => {
                    if !collapsed.remove(k) {
                        collapsed.insert(k);
                    }
                }
                Some(GoTarget::Path(p)) => {
                    // Asked off the UI thread when on the network (#474).
                    self.when_folder(p.clone(), |s, p| s.tab_mut().navigate(p), |s, p| s.open_file(&p));
                    return None;
                }
                Some(GoTarget::Nothing) | None => {}
            },
            // Tab browses into a folder and Ctrl+Enter opens it in a panel:
            // a file has neither.
            PEvent::Tab(i) => match rows.get(i) {
                Some(GoTarget::Path(p)) if self.may_browse(p) => {
                    nav.go(&mut st.query, format!("{}\\", p.display().to_string().trim_end_matches('\\')));
                }
                _ => {}
            },
            PEvent::NavUp => {
                if let Some((parent, from)) = up_to {
                    nav.go(&mut st.query, format!("{}\\", parent.display().to_string().trim_end_matches('\\')));
                    nav.select = Some(from);
                }
            }
            PEvent::NavBack => {
                if let Some(q) = nav.back.pop() {
                    nav.forward.push(std::mem::replace(&mut st.query, q));
                }
            }
            PEvent::NavForward => {
                if let Some(q) = nav.forward.pop() {
                    nav.back.push(std::mem::replace(&mut st.query, q));
                }
            }
            PEvent::CtrlEnter(i) => match rows.get(i) {
                Some(GoTarget::Path(p)) if fsutil::on_network(p) || fsutil::is_folder(p) => {
                    self.when_folder(p.clone(), |s, p| s.split(p, false), |_, _| {});
                    return None;
                }
                _ => {}
            },
            _ => {}
        }
        Some(Popup::GoTo { st, collapsed, nav })
    }

    /// Whether the GoTo palette browses into `p` (Tab): a folder. One on the
    /// network is taken for one until known otherwise (see `probe`): asked
    /// here, it could stall the window (#474); its listing is read in the
    /// background.
    fn may_browse(&self, p: &Path) -> bool {
        if fsutil::on_network(p) {
            self.probe.may_be_folder(p)
        } else {
            fsutil::is_folder(p)
        }
    }

    /// What the GoTo palette lists for `dir` (folders first), read on a
    /// thread; `None` until it is read. Kept while the palette browses the
    /// same folder.
    fn goto_listing(&mut self, dir: &Path) -> Option<std::sync::Arc<Vec<(PathBuf, bool)>>> {
        let hidden = self.opts.show_hidden;
        let fresh = self.goto_list.as_ref().is_some_and(|g| g.dir == dir && g.hidden == hidden);
        if !fresh {
            let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
            let (d, s, ctx) = (dir.to_path_buf(), slot.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let mut v: Vec<(PathBuf, bool)> = fsutil::read_dir(&d)
                    .map(|es| es.into_iter().filter(|e| hidden || !e.hidden).map(|e| (e.path, e.is_dir)).collect())
                    .unwrap_or_default();
                v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| fsutil::natural_cmp(&fsutil::display_name(&a.0), &fsutil::display_name(&b.0))));
                if let Ok(mut s) = s.lock() {
                    *s = Some(std::sync::Arc::new(v));
                }
                ctx.request_repaint();
            });
            self.goto_list = Some(crate::app::GoList { dir: dir.to_path_buf(), hidden, slot });
        }
        self.goto_list.as_ref().and_then(|g| g.slot.lock().ok().and_then(|v| v.clone()))
    }

    // ------------------------------------------------------------ context menu

    pub(super) fn context_palette(
        &mut self,
        ctx: &Context,
        mut st: palette::PaletteState,
        token: u64,
        items: Vec<MenuItem>,
        mut stack: Vec<Vec<usize>>,
        paths: Vec<PathBuf>,
        anchor: Pos2,
        icons: std::collections::HashMap<Vec<usize>, egui::TextureHandle>,
    ) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut rows: Rows<(Vec<usize>, bool)> = Rows::default();
        let icon_of = |path: &Vec<usize>| icons.get(path).map(|t| RowIcon::Tex(t.id())).unwrap_or(RowIcon::None);
        if q.is_empty() {
            // As in File Pilot, a submenu opens in place under its item,
            // indented one step per level; the parent menu stays.
            #[allow(clippy::too_many_arguments)]
            fn tree(
                items: &[MenuItem],
                path: &mut Vec<usize>,
                depth: usize,
                expanded: &[Vec<usize>],
                icon_of: &dyn Fn(&Vec<usize>) -> RowIcon,
                rows: &mut Rows<(Vec<usize>, bool)>,
            ) {
                for (i, it) in items.iter().enumerate() {
                    path.push(i);
                    let sub = !it.submenu.is_empty();
                    let open = sub && expanded.contains(path);
                    rows.push(PRow {
                        separator: it.separator,
                        title: it.text.clone(),
                        enabled: it.enabled,
                        submenu: sub,
                        expanded: open,
                        indent: depth as f32 * 24.0,
                        icon: icon_of(path),
                        right: verb_keys(&it.verb),
                        action: (!it.separator && verb_cmd(&it.verb).is_none()).then_some(glyph::BLOCKED),
                        ..Default::default()
                    }, (path.clone(), sub));
                    if open {
                        // A top-level group is set off by separators.
                        if depth == 0 {
                            rows.push(PRow { separator: true, ..Default::default() }, (Vec::new(), false));
                        }
                        tree(&it.submenu, path, depth + 1, expanded, icon_of, rows);
                        if depth == 0 && !items.get(i + 1).is_some_and(|n| n.separator) {
                            rows.push(PRow { separator: true, ..Default::default() }, (Vec::new(), false));
                        }
                    }
                    path.pop();
                }
            }
            tree(&items, &mut Vec::new(), 0, &stack, &icon_of, &mut rows);
        } else {
            fn walk(items: &[MenuItem], path: &mut Vec<usize>, parent: &str, q: &str, rows: &mut Rows<(Vec<usize>, bool)>) {
                for (i, it) in items.iter().enumerate() {
                    if it.separator {
                        continue;
                    }
                    path.push(i);
                    if it.submenu.is_empty() {
                        if let Some(hl) = match_name(q, &it.text) {
                            rows.push(PRow {
                                title: it.text.clone(),
                                hl,
                                trail: (!parent.is_empty()).then(|| parent.to_string()),
                                enabled: it.enabled,
                                action: verb_cmd(&it.verb).is_none().then_some(glyph::BLOCKED),
                                ..Default::default()
                            }, (path.clone(), false));
                        }
                    } else {
                        walk(&it.submenu, path, &it.text, q, rows);
                    }
                    path.pop();
                }
            }
            walk(&items, &mut Vec::new(), "", &q, &mut rows);
            for (r, (p, _)) in rows.iter_mut() {
                r.icon = icon_of(p);
            }
        }
        // File Pilot: a menu at the pointer's x, below the title bar; as wide
        // as its items (and the submenus open) need, no narrower than 250.
        let mut spec = self.spec("context", tr("palette.context"), Vec::new(), true);
        spec.width = 250.0;
        spec.fit = true;
        spec.anchor = Some(anchor);
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, rows.rows());
        let mut invoke: Option<Vec<usize>> = None;
        if let PEvent::Action(i) = ev {
            // An item inside a submenu belongs to the extension of the
            // top-level entry ("7-Zip ›").
            if let Some(top) = rows.get(i).and_then(|(path, _)| path.first()).and_then(|&t| items.get(t)) {
                let label = if top.submenu.is_empty() { top.text.clone() } else { format!("{} ›", top.text) };
                let target = if paths.is_empty() {
                    crate::shell_menu::Target::Background(self.tab().path.clone())
                } else {
                    crate::shell_menu::Target::Items(paths.clone())
                };
                self.menus.close(token);
                return Some(Popup::IgnoreItem { st: palette::PaletteState::default(), label, target, probing: false, found: None });
            }
        }
        match ev {
            PEvent::Close => return None,
            PEvent::Back => {
                stack.pop();
            }
            PEvent::Left(i) => {
                // Collapse the submenu, or the one the item is in.
                if let Some((path, _)) = rows.get(i).cloned() {
                    if let Some(pos) = stack.iter().position(|p| *p == path) {
                        stack.remove(pos);
                    } else if path.len() > 1 {
                        let parent = path[..path.len() - 1].to_vec();
                        stack.retain(|p| !p.starts_with(&parent));
                        if let Some(row) = rows.position(|(p, _)| *p == parent) {
                            st.sel = row;
                        }
                    }
                }
            }
            PEvent::Activate(i) | PEvent::Right(i) | PEvent::Tab(i) => {
                if let Some((path, sub)) = rows.get(i).cloned() {
                    if sub {
                        if st.query.trim().is_empty() {
                            // Toggle in place (Right only opens).
                            if !stack.contains(&path) {
                                stack.push(path);
                            } else if !matches!(ev, PEvent::Right(_)) {
                                stack.retain(|p| !p.starts_with(&path));
                            }
                        } else {
                            // From search results: open it in the full menu.
                            for n in 1..=path.len() {
                                let p = path[..n].to_vec();
                                if !stack.contains(&p) {
                                    stack.push(p);
                                }
                            }
                            st.query.clear();
                        }
                    } else if !matches!(ev, PEvent::Right(_)) && !path.is_empty() {
                        invoke = Some(path);
                    }
                }
            }
            _ => {}
        }
        if let Some(path) = invoke {
            let mut level: &Vec<MenuItem> = &items;
            let mut item: Option<&MenuItem> = None;
            for i in path {
                item = level.get(i);
                if let Some(it) = item {
                    level = &it.submenu;
                }
            }
            if let Some(it) = item {
                if !it.enabled {
                    return Some(Popup::Context { st, token, items, stack, paths, anchor, icons });
                }
                // The menu closes right away; the shell runs the command on
                // its own thread so a slow extension cannot freeze the UI.
                match verb_cmd(&it.verb) {
                    Some(cmd) => {
                        self.menus.close(token);
                        self.exec(cmd);
                    }
                    None => {
                        self.menus.invoke(token, self.hwnd, it.id);
                        // New > (a kind of file) in the empty area.
                        if paths.is_empty() && it.verb.starts_with('.') {
                            let dir = self.tab().path.clone();
                            let ext = it.verb.clone();
                            self.watch_new_file(self.active_panel, dir, &ext);
                        }
                    }
                }
            }
            for p in &mut self.panels {
                p.tab_mut().reload();
            }
            return None;
        }
        Some(Popup::Context { st, token, items, stack, paths, anchor, icons })
    }
}
