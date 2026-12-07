//! Tabs and panels: opening, splitting, closing (and opening again),
//! and moving tabs between panels and windows.

use super::*;

impl App {
    pub fn open_tab_in(&mut self, panel: u64, path: PathBuf) {
        let ctx = self.ctx.clone();
        let view = self.tab().view;
        if let Some(p) = self.panel_mut(panel) {
            let at = (p.active + 1).min(p.tabs.len());
            p.tabs.insert(at, Tab::new(&ctx, path, view));
            p.active = at;
        }
    }

    pub fn split(&mut self, path: PathBuf, below: bool) {
        let view = self.tab().view;
        let panel = Panel::new(Tab::new(&self.ctx, path, view));
        let new_id = panel.id;
        self.panels.push(panel);
        self.root.split(self.active_panel, new_id, below);
        self.active_panel = new_id;
    }

    pub fn close_panel(&mut self, id: u64) {
        let closed: Vec<ClosedTab> = self.panel(id).map(|p| p.tabs.iter().enumerate().map(|(i, t)| ClosedTab::of(id, i, t)).collect()).unwrap_or_default();
        if self.root.remove(id) {
            self.remember_closed(closed);
            self.panels.retain(|p| p.id != id);
            if self.active_panel == id {
                let mut ids = Vec::new();
                self.root.leaves(&mut ids);
                self.active_panel = ids[0];
            }
        }
    }

    pub fn close_tab(&mut self, panel: u64, i: usize) {
        let ctx = self.ctx.clone();
        // The only panel of this window (other windows have panels too).
        let only_panel = matches!(self.root, Node::Leaf(_));
        let Some(p) = self.panel_mut(panel) else { return };
        if i >= p.tabs.len() {
            return;
        }
        if p.tabs[i].locked {
            self.toast(tr("tab.locked"), false);
            return;
        }
        if p.tabs.len() == 1 {
            if only_panel {
                let closed = ClosedTab::of(panel, 0, &p.tabs[0]);
                let home = dirs::home_dir().unwrap_or_default();
                let view = p.tabs[0].view;
                p.tabs[0] = Tab::new(&ctx, home, view);
                self.remember_closed(vec![closed]);
            } else {
                self.close_panel(panel);
            }
            return;
        }
        let closed = ClosedTab::of(panel, i, &p.tabs.remove(i));
        if p.active >= p.tabs.len() || p.active > i {
            p.active = p.active.saturating_sub(1).min(p.tabs.len() - 1);
        }
        self.remember_closed(vec![closed]);
    }

    /// Keeps `closed` (in the order closed) to open again, the oldest
    /// going past `CLOSED_TABS`.
    fn remember_closed(&mut self, closed: Vec<ClosedTab>) {
        self.remember(closed.into_iter().map(Closed::Tab));
    }

    /// Keeps tabs or windows closed (in the order closed) to open again,
    /// the oldest going past `CLOSED_TABS`.
    pub fn remember(&mut self, closed: impl IntoIterator<Item = Closed>) {
        self.closed_tabs.extend(closed);
        let over = self.closed_tabs.len().saturating_sub(CLOSED_TABS);
        self.closed_tabs.drain(..over);
    }

    /// Opens again what was closed last whose folders are still there: a
    /// window in a new window; a tab at its place in its panel when that
    /// panel is in this window, or else after the active tab of the active
    /// panel. Whether they are there is asked as `when_there` does.
    pub fn reopen_closed_tab(&mut self) {
        let Some(c) = self.closed_tabs.pop() else { return };
        self.when_there(c, |s, c, there| {
            let opened = match c {
                Closed::Tab(c) if there.contains(&c.path) => {
                    s.reopen_tab(c, true);
                    true
                }
                Closed::Tab(_) => false,
                Closed::Window(w) => s.reopen_window(w, &there),
            };
            if !opened {
                s.reopen_closed_tab();
            }
        });
    }

    /// Asks which folders of `c`'s tabs are still there (see
    /// `ClosedTab::there`), then does `then` with them in this window: on a
    /// thread of its own when some are on the network (a share that does
    /// not answer would freeze the window, #474), as `ask_telling` does.
    fn when_there(&mut self, c: Closed, then: impl FnOnce(&mut App, Closed, HashSet<PathBuf>) + Send + 'static) {
        let paths = c.paths();
        let told = super::file_ops::checking(fsutil::first_on_network(paths.iter().map(PathBuf::as_path)));
        self.ask_telling(told, move || paths.into_iter().filter(|p| ClosedTab::there(p)).collect(), move |s, there| then(s, c, there));
    }

    /// Opens closed tab `c` in this window: at its place in its panel when
    /// `in_place` and that panel is here, or else after the active tab of
    /// the active panel.
    pub fn reopen_tab(&mut self, c: ClosedTab, in_place: bool) {
        let mut here = Vec::new();
        self.root.leaves(&mut here);
        let tab = c.open(&self.ctx.clone());
        let panel = if in_place && here.contains(&c.panel) { c.panel } else { self.active_panel };
        let Some(p) = self.panel_mut(panel) else { return };
        let at = if panel == c.panel && in_place { c.index.min(p.tabs.len()) } else { (p.active + 1).min(p.tabs.len()) };
        p.tabs.insert(at, tab);
        p.active = at;
        self.active_panel = panel;
        self.side_focus = false;
    }

    /// Opens closed window `w` again in a new window, as it was: its panels
    /// and their tabs (those whose folders are `there`), the active ones,
    /// its place and size. False when none of its folders is left.
    pub fn reopen_window(&mut self, w: ClosedWindow, there: &HashSet<PathBuf>) -> bool {
        let ctx = self.ctx.clone();
        let mut root = w.root.clone();
        let mut ids = Vec::new();
        w.root.leaves(&mut ids);
        let mut panels: Vec<Panel> = Vec::new();
        let mut active = None;
        for id in ids {
            let Some((_, tabs, act)) = w.panels.iter().find(|p| p.0 == id) else { continue };
            let kept: Vec<(usize, &ClosedTab)> = tabs.iter().enumerate().filter(|(_, t)| there.contains(&t.path)).collect();
            if kept.is_empty() {
                if !root.remove(id) && panels.is_empty() {
                    // The last panel: the window has nothing left.
                    return false;
                }
                continue;
            }
            // The active tab, where it is among those kept.
            let at = kept.iter().filter(|(i, _)| *i < *act).count();
            let mut it = kept.into_iter().map(|(_, t)| t.open(&ctx));
            let mut p = Panel::new(it.next().expect("a tab kept"));
            p.tabs.extend(it);
            p.active = at.min(p.tabs.len() - 1);
            root.rename(id, p.id);
            if id == w.active_panel {
                active = Some(p.id);
            }
            panels.push(p);
        }
        if panels.is_empty() {
            return false;
        }
        let active = active.unwrap_or(panels[0].id);
        self.panels.extend(panels);
        let size = w.size.unwrap_or(crate::wins::WINDOW_SIZE);
        self.add_window(root, active, w.pos_px.map(crate::wins::Place::at), size, w.maximized);
        true
    }

    /// Opens again the `k`-th item of the closed tabs and windows (newest
    /// first), in this window: a tab after the active tab of the active
    /// panel, a window in a new window. Whether its folders are there is
    /// asked as `when_there` does.
    pub fn reopen_closed_at(&mut self, k: usize) {
        let Some(i) = self.closed_tabs.len().checked_sub(k + 1) else { return };
        let c = self.closed_tabs.remove(i);
        self.when_there(c, |s, c, there| match c {
            Closed::Tab(c) => {
                if there.contains(&c.path) {
                    s.reopen_tab(c, false);
                } else {
                    s.toast(trf("closed.gone", &[("name", &fsutil::display_name(&c.path))]), true);
                }
            }
            Closed::Window(w) => {
                if !s.reopen_window(w, &there) {
                    s.toast(tr("closed.window_gone"), true);
                }
            }
        });
    }

    /// Opens again, in this window, tab `t` of the `k`-th closed item
    /// (newest first), a window: the tab leaves it.
    pub fn reopen_closed_window_tab(&mut self, k: usize, t: usize) {
        let Some(i) = self.closed_tabs.len().checked_sub(k + 1) else { return };
        let Some(Closed::Window(w)) = self.closed_tabs.get_mut(i) else { return };
        let Some((c, left)) = w.take_tab(t) else { return };
        if !left {
            self.closed_tabs.remove(i);
        }
        self.when_there(Closed::Tab(c), |s, c, there| {
            let Closed::Tab(c) = c else { return };
            if there.contains(&c.path) {
                s.reopen_tab(c, false);
            } else {
                s.toast(trf("closed.gone", &[("name", &fsutil::display_name(&c.path))]), true);
            }
        });
    }

    /// Closes the tabs of a panel that `pick` chooses (by place), leaving the
    /// locked ones. The active tab stays active while it is left.
    pub fn close_tabs(&mut self, panel: u64, pick: impl Fn(usize) -> bool) {
        let Some(p) = self.panel_mut(panel) else { return };
        let keep: Vec<bool> = p.tabs.iter().enumerate().map(|(i, t)| t.locked || !pick(i)).collect();
        if !keep.contains(&true) {
            // Every tab goes: as closing them one by one (the panel closes,
            // or the last one shows the home folder).
            for _ in 0..keep.len() {
                self.close_tab(panel, 0);
            }
            return;
        }
        let before = keep[..p.active.min(keep.len())].iter().filter(|k| **k).count();
        let closed: Vec<ClosedTab> = p.tabs.iter().enumerate().filter(|(i, _)| !keep[*i]).map(|(i, t)| ClosedTab::of(panel, i, t)).collect();
        let mut it = keep.iter();
        p.tabs.retain(|_| *it.next().unwrap());
        p.active = before.min(p.tabs.len() - 1);
        self.remember_closed(closed);
    }

    /// Locked tabs a panel holds.
    pub fn panel_locked(&self, panel: u64) -> bool {
        self.panel(panel).is_some_and(|p| p.tabs.iter().any(|t| t.locked))
    }

    /// Opens, next to each locked tab, a new tab making the moves asked of
    /// it.
    pub fn open_redirects(&mut self) {
        for p in &mut self.panels {
            let mut i = 0;
            while i < p.tabs.len() {
                if p.tabs[i].redirect.is_empty() {
                    i += 1;
                    continue;
                }
                let navs = std::mem::take(&mut p.tabs[i].redirect);
                let mut t = p.tabs[i].duplicate();
                for n in navs {
                    t.apply_nav(n);
                }
                p.tabs.insert(i + 1, t);
                p.active = i + 1;
                i += 2;
            }
        }
    }

    /// A tab dropped away from the guides: it opens in a window of its own
    /// at the pointer, and leaves this one unless copied. The last tab of
    /// the window stays.
    pub fn tear_off_tab(&mut self, from: u64, index: usize, copy: bool) {
        let Some(w) = self.window_of(from) else { return };
        let last = matches!(self.in_window(w, |s| s.root.clone()), Node::Leaf(_)) && self.panel(from).is_some_and(|p| p.tabs.len() == 1);
        if last && !copy {
            return;
        }
        let Some(tab) = self.take_tab(from, index, copy) else { return };
        let at = self.ctx.input(|i| i.pointer.latest_pos()).unwrap_or_default();
        let (x, y) = platform::cursor_pos();
        let ppp = self.ctx.pixels_per_point();
        let screen = if cfg!(test) { [(at.x * ppp).round() as i32, (at.y * ppp).round() as i32] } else { [x, y] };
        // The new window's tab under the pointer.
        self.new_window(tab, crate::wins::Place { anchor: screen, offset: -(self.first_tab_offset() + egui::Vec2::new(40.0, 14.0)) });
        if !copy {
            self.remove_if_empty(from);
        }
    }

    /// Moves (or copies) a dragged tab into a strip, a panel, or a new split.
    pub fn drop_tab(&mut self, from: u64, index: usize, to: u64, zone: crate::tab::TabZone, copy: bool) {
        use crate::tab::TabZone;
        let Some(src) = self.panel(from) else { return };
        if index >= src.tabs.len() || self.panel(to).is_none() {
            return;
        }
        let Some(tw) = self.window_of(to) else { return };
        let splitting = !matches!(zone, TabZone::Strip(_));
        let only_tab = src.tabs.len() == 1;
        let window_side = matches!(zone, TabZone::WindowLeft | TabZone::WindowRight | TabZone::WindowTop | TabZone::WindowBottom);
        let panels_there = {
            let mut ids = Vec::new();
            self.in_window(tw, |s| s.root.leaves(&mut ids));
            ids.len()
        };
        if from == to && only_tab && !copy && !(window_side && panels_there > 1) {
            return; // nothing would change (or the panel would split with itself)
        }
        let Some(tab) = self.take_tab(from, index, copy) else { return };
        self.in_window(tw, |s| {
            if splitting {
                let (vertical, new_first) = match zone {
                    TabZone::Left | TabZone::WindowLeft => (false, true),
                    TabZone::Right | TabZone::WindowRight => (false, false),
                    TabZone::Top | TabZone::WindowTop => (true, true),
                    _ => (true, false),
                };
                let panel = Panel::new(tab);
                let new_id = panel.id;
                s.panels.push(panel);
                if window_side {
                    s.root.wrap(new_id, vertical, new_first);
                } else {
                    s.root.split_side(to, new_id, vertical, new_first);
                }
                s.active_panel = new_id;
            } else if let Some(p) = s.panel_mut(to) {
                let at = match zone {
                    TabZone::Strip(i) => {
                        let i = if from == to && !copy && i > index { i - 1 } else { i };
                        i.min(p.tabs.len())
                    }
                    _ => p.tabs.len(),
                };
                p.tabs.insert(at, tab);
                p.active = at;
                s.active_panel = to;
            }
        });
        if !copy {
            self.remove_if_empty(from);
        }
    }
}
