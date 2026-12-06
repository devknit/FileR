//! Several windows in one process, as in a web browser: each window has its
//! own panel tree, and tabs move between windows by dragging.
//!
//! The window being drawn has its state swapped into `App` (`root`,
//! `active_panel`, ...), so the rest of the code works on "the current
//! window" as before. Panels of all windows live together in `App::panels`.

use crate::app::{Act, App, Closed, ClosedTab, ClosedWindow, Panel, Popup};
use crate::bookmarks::BmPath;
use crate::layout::Node;
use crate::tab::{Tab, TabDrag};
use crate::ui_chrome::{SideKey, SideRow};
use crate::widgets::FieldFocus;
use egui::{Context, Pos2, Rect, Vec2, ViewportBuilder, ViewportCommand, ViewportId};
use std::collections::HashMap;

/// What a window keeps for itself (see the fields of the same names in
/// `App`).
pub struct WinState {
    pub root: Node,
    pub active_panel: u64,
    pub panel_rects: Vec<(u64, Rect)>,
    pub strips: HashMap<u64, (f32, f32, usize)>,
    pub hwnd: isize,
    pub applied_corners: Option<bool>,
    pub fullscreen: bool,
    pub side_focus: bool,
    pub insp_focus: bool,
    pub filter_focus: bool,
    pub side_cursor: Option<SideKey>,
    pub side_rows: Vec<SideRow>,
    pub side_scroll: bool,
    pub side_page: usize,
    pub side_origin: f32,
    pub bm_renaming: Option<(BmPath, String, FieldFocus)>,
}

impl Default for WinState {
    fn default() -> Self {
        Self {
            root: Node::default(),
            active_panel: 0,
            panel_rects: Vec::new(),
            strips: HashMap::new(),
            hwnd: 0,
            applied_corners: None,
            fullscreen: false,
            side_focus: false,
            insp_focus: false,
            filter_focus: false,
            side_cursor: None,
            side_rows: Vec::new(),
            side_scroll: false,
            side_page: 10,
            side_origin: 0.0,
            bm_renaming: None,
        }
    }
}

pub struct Win {
    pub vid: ViewportId,
    /// The window's state while another window is the current one.
    pub st: WinState,
    pub builder: ViewportBuilder,
    /// Closed by the user: removed after this frame.
    pub closing: bool,
    /// Frames drawn while still hidden: a window shows once it has been
    /// drawn (shown at once, it would flash white as Windows animates it
    /// open). None once shown.
    pub hidden_frames: Option<u8>,
    /// Brought to the foreground when it shows (one the user opened).
    pub focus_on_show: bool,
}

impl Win {
    pub fn main() -> Self {
        Self { vid: ViewportId::ROOT, st: WinState::default(), builder: ViewportBuilder::default(), closing: false, hidden_frames: None, focus_on_show: false }
    }
}

/// A tab being dragged.
#[derive(Clone, Copy, Debug)]
pub struct TabDragState {
    pub drag: TabDrag,
    /// Pointer offset from the window's top-left corner, for a window that
    /// follows the pointer.
    pub grab: Vec2,
    /// The window following the pointer (a torn-off tab, or a window with a
    /// single tab dragged by it).
    pub floating: Option<ViewportId>,
    /// Pointer offset from the tab's own top-left corner.
    pub in_tab: Vec2,
}

/// Files dragged from one of our windows over another one: carried on by
/// FileR itself (Windows' drag and drop would run the target window's drop
/// handling inside the source window's frame, which does not work).
pub struct FileCross {
    pub paths: Vec<std::path::PathBuf>,
    pub mods: egui::Modifiers,
}

/// The windows: each one's own state while another is the current one, and
/// a tab or files dragged between them.
pub struct WinManager {
    /// Every window; the current one's state is swapped into `App` (see
    /// above). Index 0 is the main window.
    pub list: Vec<Win>,
    pub cur: usize,
    /// Windows opened so far (each gets a viewport of its own).
    pub next: u64,
    /// The window last in the foreground: the one a request goes to.
    pub last_focused: ViewportId,
    /// The window being drawn.
    pub drawing: Option<ViewportId>,
    /// Restored windows to stack as they were at exit (front first), once
    /// they all have their handles.
    pub restack: Option<Vec<usize>>,
    /// A tab being dragged (across windows too).
    pub tab_drag: Option<TabDragState>,
    /// Where the dragged tab would land: (panel, zone), from the window under the pointer.
    pub tab_drop: Option<(u64, crate::tab::TabZone)>,
    /// The window under a dragged tab.
    pub tab_target: Option<usize>,
    /// The window following a dragged tab is see-through (over another window).
    pub floating_hidden: bool,
    /// The main window lost its last panel to another window.
    pub main_empty: bool,
    /// Files dragged from one of our windows over another one.
    pub file_cross: Option<FileCross>,
}

impl WinManager {
    /// The main window alone.
    pub fn new() -> Self {
        Self {
            list: vec![Win::main()],
            cur: 0,
            next: 0,
            last_focused: ViewportId::ROOT,
            drawing: None,
            restack: None,
            tab_drag: None,
            tab_drop: None,
            tab_target: None,
            floating_hidden: false,
            main_empty: false,
            file_cross: None,
        }
    }

    /// The viewport of a window to open.
    pub fn new_vid(&mut self) -> ViewportId {
        self.next += 1;
        ViewportId::from_hash_of(("filer-window", self.next))
    }

    /// The window last in the foreground (the main one if it is gone).
    pub fn focused(&self) -> usize {
        self.list.iter().position(|w| w.vid == self.last_focused && !w.closing).unwrap_or(0)
    }
}

pub const WINDOW_SIZE: Vec2 = Vec2::new(1100.0, 680.0);

pub fn window_builder(at: Option<Pos2>, size: Vec2) -> ViewportBuilder {
    let b = ViewportBuilder::default()
        .with_title("FileR")
        .with_inner_size(size)
        .with_min_inner_size([520.0, 320.0])
        .with_decorations(false)
        .with_resizable(true)
        .with_drag_and_drop(true)
        .with_visible(false)
        .with_icon(crate::app_icon());
    match at {
        Some(p) => b.with_position(p),
        None => b,
    }
}

impl App {
    fn swap_state(&mut self, i: usize) {
        let w = &mut self.wins.list[i].st;
        std::mem::swap(&mut self.root, &mut w.root);
        std::mem::swap(&mut self.active_panel, &mut w.active_panel);
        std::mem::swap(&mut self.panel_rects, &mut w.panel_rects);
        std::mem::swap(&mut self.strips, &mut w.strips);
        std::mem::swap(&mut self.hwnd, &mut w.hwnd);
        std::mem::swap(&mut self.applied_corners, &mut w.applied_corners);
        std::mem::swap(&mut self.fullscreen, &mut w.fullscreen);
        std::mem::swap(&mut self.side_focus, &mut w.side_focus);
        std::mem::swap(&mut self.insp_focus, &mut w.insp_focus);
        std::mem::swap(&mut self.filter_focus, &mut w.filter_focus);
        std::mem::swap(&mut self.side_cursor, &mut w.side_cursor);
        std::mem::swap(&mut self.side_rows, &mut w.side_rows);
        std::mem::swap(&mut self.side_scroll, &mut w.side_scroll);
        std::mem::swap(&mut self.side_page, &mut w.side_page);
        std::mem::swap(&mut self.side_origin, &mut w.side_origin);
        std::mem::swap(&mut self.bm_renaming, &mut w.bm_renaming);
    }

    /// Makes window `i` the current one.
    pub fn activate(&mut self, i: usize) {
        if i != self.wins.cur && i < self.wins.list.len() {
            let cur = self.wins.cur;
            self.swap_state(cur);
            self.swap_state(i);
            self.wins.cur = i;
        }
    }

    /// Starts renaming bookmark `at` in the current window, ending a rename
    /// going on in another (one at a time).
    pub fn start_bm_rename(&mut self, at: BmPath, text: String) {
        for w in &mut self.wins.list {
            w.st.bm_renaming = None;
        }
        self.bm_renaming = Some((at, text, FieldFocus::Give));
    }

    /// The bookmarks moved: no window's sidebar cursor stays on one (it
    /// would be on another now).
    pub fn forget_side_cursors(&mut self) {
        self.side_cursor = None;
        for w in &mut self.wins.list {
            w.st.side_cursor = None;
        }
    }

    /// A bookmark's rename whose window is gone (closed, or the main one
    /// closed and this one's tabs moved into it) goes on in the main window
    /// (the current one), its field given the focus there: the bookmarks
    /// are the same in every window.
    fn keep_bm_rename(&mut self, gone: Option<(BmPath, String, FieldFocus)>) {
        if let Some((at, text, _)) = gone {
            if self.bm_renaming.is_none() {
                self.bm_renaming = Some((at, text, FieldFocus::Again));
            }
        }
    }

    fn root_of(&self, i: usize) -> &Node {
        if i == self.wins.cur {
            &self.root
        } else {
            &self.wins.list[i].st.root
        }
    }

    /// Physical pixels per point in window `i`: each window has its own
    /// monitor's (what egui turns its positions and sizes into pixels by).
    pub fn ppp_of(&self, ctx: &Context, i: usize) -> f32 {
        ctx.input_for(self.wins.list[i].vid, |inp| inp.pixels_per_point)
    }

    pub fn hwnd_of(&self, i: usize) -> isize {
        if i == self.wins.cur {
            self.hwnd
        } else {
            self.wins.list[i].st.hwnd
        }
    }

    /// The window holding panel `id`.
    pub fn window_of(&self, id: u64) -> Option<usize> {
        (0..self.wins.list.len()).find(|i| {
            let mut ids = Vec::new();
            self.root_of(*i).leaves(&mut ids);
            ids.contains(&id)
        })
    }

    /// Runs `f` with window `i` as the current one.
    pub fn in_window<R>(&mut self, i: usize, f: impl FnOnce(&mut Self) -> R) -> R {
        let prev = self.wins.cur;
        self.activate(i);
        let r = f(self);
        self.activate(prev);
        r
    }

    /// Opens a window holding `tab`, its top-left corner at `at` (screen points).
    pub fn new_window(&mut self, tab: Tab, at: Pos2) -> ViewportId {
        let panel = Panel::new(tab);
        let id = panel.id;
        self.panels.push(panel);
        self.add_window(Node::Leaf(id), id, Some(at), WINDOW_SIZE)
    }

    /// Opens a window on the panels of `root` (already in `panels`), its
    /// top-left corner at `at` (screen points; else a little below and
    /// right of the window last in the foreground).
    pub fn add_window(&mut self, root: Node, active_panel: u64, at: Option<Pos2>, size: Vec2) -> ViewportId {
        let at = at.unwrap_or_else(|| self.next_window_at());
        let vid = self.wins.new_vid();
        self.wins.list.push(Win {
            vid,
            st: WinState { root, active_panel, ..Default::default() },
            builder: window_builder(Some(at), size),
            closing: false,
            hidden_frames: Some(0),
            focus_on_show: true,
        });
        vid
    }

    /// Where a window opened now goes: a little below and right of the
    /// window last in the foreground, not right over another window.
    fn next_window_at(&self) -> Pos2 {
        let ppp = self.ctx.pixels_per_point();
        let i = self.focused_window();
        let corner = |k: usize| crate::platform::window_rect(self.hwnd_of(k)).map(|(l, t, _, _)| Pos2::new(l as f32 / ppp, t as f32 / ppp));
        let corners: Vec<Pos2> = (0..self.wins.list.len()).filter_map(corner).collect();
        let mut at = corner(i).unwrap_or(Pos2::new(48.0, 48.0)) + Vec2::splat(32.0);
        // Not right over another window (two opened in a row).
        while corners.iter().any(|c| (*c - at).length() < 8.0) {
            at += Vec2::splat(32.0);
        }
        at
    }

    /// Opens a window on `path`, a little below and right of the window
    /// last in the foreground.
    pub fn open_window(&mut self, path: std::path::PathBuf) -> ViewportId {
        let at = self.next_window_at();
        let view = self.tab().view;
        let tab = Tab::new(&self.ctx, path, view);
        self.new_window(tab, at)
    }

    /// Window `i` as it is, to open again once closed (None without tabs:
    /// its tabs were dragged away).
    fn closed_window_of(&self, i: usize, ppp: f32) -> Option<ClosedWindow> {
        let mut root = self.root_of(i).clone();
        let mut active_panel = if i == self.wins.cur { self.active_panel } else { self.wins.list[i].st.active_panel };
        let mut ids = Vec::new();
        root.leaves(&mut ids);
        let mut panels = Vec::new();
        for id in ids {
            let Some(p) = self.panel(id) else { continue };
            if p.tabs.is_empty() {
                if !root.remove(id) {
                    return None;
                }
                continue;
            }
            let tabs = p.tabs.iter().enumerate().map(|(k, t)| ClosedTab::of(id, k, t)).collect();
            panels.push((id, tabs, p.active.min(p.tabs.len() - 1)));
        }
        if panels.is_empty() {
            return None;
        }
        if !panels.iter().any(|p| p.0 == active_panel) {
            active_panel = panels[0].0;
        }
        let outer = crate::platform::window_rect(self.hwnd_of(i)).map(|(l, t, r, b)| Rect::from_min_max(Pos2::new(l as f32 / ppp, t as f32 / ppp), Pos2::new(r as f32 / ppp, b as f32 / ppp)));
        Some(ClosedWindow { root, panels, active_panel, outer })
    }

    /// Shows window `i` once it has been drawn (the second frame: egui
    /// lays out on the first).
    fn show_when_drawn(&mut self, ctx: &Context, i: usize) {
        let w = &mut self.wins.list[i];
        let Some(n) = w.hidden_frames else { return };
        if n < 2 {
            w.hidden_frames = Some(n + 1);
            ctx.request_repaint();
            return;
        }
        w.hidden_frames = None;
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        if w.focus_on_show {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    /// The window last in the foreground (the main one if it is gone).
    pub fn focused_window(&self) -> usize {
        self.wins.focused()
    }

    /// Draws the windows other than the main one (each in its own native
    /// window), then removes the ones that were closed.
    pub fn show_windows(&mut self, ctx: &Context) {
        self.activate(0);
        for i in 1..self.wins.list.len() {
            if self.wins.list[i].closing {
                continue;
            }
            let (vid, builder) = (self.wins.list[i].vid, self.wins.list[i].builder.clone());
            ctx.show_viewport_immediate(vid, builder, |ctx, _| {
                self.activate(i);
                if self.hwnd == 0 {
                    self.hwnd = self.unclaimed_window(ctx);
                }
                self.window_ui(ctx);
                self.activate(0);
                self.show_when_drawn(ctx, i);
            });
        }
        for i in (1..self.wins.list.len()).rev() {
            if self.wins.list[i].closing {
                self.drop_window(i);
            }
        }
    }

    /// The handle of the viewport `ctx` draws: of the top-level windows of
    /// this thread no window claims yet, the one where the viewport is
    /// (several windows restored at once appear together, in any order).
    fn unclaimed_window(&self, ctx: &Context) -> isize {
        let known: Vec<isize> = (0..self.wins.list.len()).map(|i| self.hwnd_of(i)).collect();
        let free = crate::platform::thread_windows().into_iter().filter(|h| !known.contains(h));
        let Some(rect) = ctx.input(|i| i.viewport().outer_rect) else { return 0 };
        let ppp = ctx.input(|i| i.viewport().native_pixels_per_point).unwrap_or_else(|| ctx.pixels_per_point());
        let at = rect.min.to_vec2() * ppp;
        free.filter_map(|h| crate::platform::window_rect(h).map(|(l, t, _, _)| (h, (Vec2::new(l as f32, t as f32) - at).length())))
            .filter(|(_, d)| *d < 64.0)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |(h, _)| h)
    }

    /// Removes window `i` (not the main one) and its panels.
    fn drop_window(&mut self, i: usize) {
        self.activate(0);
        let ctx = self.ctx.clone();
        let ppp = self.ppp_of(&ctx, i);
        if let Some(w) = self.closed_window_of(i, ppp) {
            self.remember([Closed::Window(w)]);
        }
        let mut ids = Vec::new();
        self.wins.list[i].st.root.leaves(&mut ids);
        self.panels.retain(|p| !ids.contains(&p.id));
        if self.wins.tab_drag.is_some_and(|d| d.floating == Some(self.wins.list[i].vid)) {
            self.wins.tab_drag = None;
        }
        self.window_gone(self.wins.list[i].vid);
        let st = self.wins.list.remove(i).st;
        self.keep_bm_rename(st.bm_renaming);
    }

    /// Window `vid` goes: the dialogs shown in it move to the main window
    /// (drawn only in their own window, they would wait unseen, keeping the
    /// keys from every window). A popup closes, and so does the question
    /// about closing that window; a context menu still being built for it
    /// is not shown (built for its handle, gone too).
    fn window_gone(&mut self, vid: ViewportId) {
        if let Some(Popup::Context { token, .. }) = self.overlay.window_gone(vid) {
            self.menus.close(token);
        }
        if let Some((token, ..)) = self.pending_menu.take_if(|m| m.4 == vid) {
            self.menus.close(token);
        }
        if self.wins.last_focused == vid {
            self.wins.last_focused = ViewportId::ROOT;
        }
    }

    /// The main window takes over window `k` (its panels, place and size,
    /// and which part has the keys), which closes: used when the main
    /// window closes or empties while other windows are open. A bookmark's
    /// rename goes on in the main window.
    pub fn adopt_window(&mut self, ctx: &Context, k: usize) {
        self.activate(0);
        // In the main window's points: it takes the place.
        let ppp = self.ppp_of(ctx, 0);
        let outer = crate::platform::window_rect(self.hwnd_of(k)).map(|(l, t, r, b)| Rect::from_min_max(Pos2::new(l as f32 / ppp, t as f32 / ppp), Pos2::new(r as f32 / ppp, b as f32 / ppp)));
        // The main window's own tabs close with it (none when it emptied).
        if let Some(w) = self.closed_window_of(0, ppp) {
            self.remember([Closed::Window(w)]);
        }
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        self.panels.retain(|p| !ids.contains(&p.id));
        let st = std::mem::take(&mut self.wins.list[k].st);
        self.root = st.root;
        self.active_panel = st.active_panel;
        self.panel_rects.clear();
        self.strips.clear();
        self.side_focus = st.side_focus;
        self.insp_focus = st.insp_focus;
        self.filter_focus = st.filter_focus;
        self.side_cursor = st.side_cursor;
        self.side_rows = st.side_rows;
        self.side_scroll = st.side_scroll;
        self.side_page = st.side_page;
        self.side_origin = st.side_origin;
        self.keep_bm_rename(st.bm_renaming);
        if let Some(d) = &mut self.wins.tab_drag {
            if d.floating == Some(self.wins.list[k].vid) {
                d.floating = Some(ViewportId::ROOT);
            }
        }
        self.window_gone(self.wins.list[k].vid);
        self.wins.list.remove(k);
        if let Some(r) = outer {
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::OuterPosition(r.min));
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::InnerSize(r.size()));
        }
    }

    /// The current window holds locked tabs.
    pub fn window_locked(&self) -> bool {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        ids.iter().any(|id| self.panel_locked(*id))
    }

    /// Closes a window, as asked in the dialog about its locked tabs:
    /// `carry` moves them to the end of the main window's active panel
    /// (when the main window closes, it takes over another window first, so
    /// they go there).
    pub fn close_window(&mut self, ctx: &Context, vid: ViewportId, carry: bool) {
        self.activate(0);
        let Some(w) = self.wins.list.iter().position(|x| x.vid == vid) else { return };
        if self.wins.list.len() == 1 {
            // The other windows closed meanwhile: closes as the only one.
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Close);
            return;
        }
        let mut ids = Vec::new();
        self.root_of(w).leaves(&mut ids);
        let mut moved = Vec::new();
        if carry {
            for p in self.panels.iter_mut().filter(|p| ids.contains(&p.id)) {
                let (locked, rest): (Vec<Tab>, Vec<Tab>) = std::mem::take(&mut p.tabs).into_iter().partition(|t| t.locked);
                moved.extend(locked);
                p.tabs = rest;
            }
        }
        if w == 0 {
            self.adopt_window(ctx, self.wins.list.len() - 1);
        } else {
            self.drop_window(w);
        }
        if moved.is_empty() {
            return;
        }
        let id = self.active_panel;
        if let Some(p) = self.panel_mut(id) {
            p.active = p.tabs.len();
            p.tabs.extend(moved);
        }
    }

    /// After a tab left panel `id`: an empty panel closes, and a window
    /// left without panels closes too.
    pub fn remove_if_empty(&mut self, id: u64) {
        if self.panel(id).is_none_or(|p| !p.tabs.is_empty()) {
            return;
        }
        let Some(w) = self.window_of(id) else { return };
        let alone = matches!(self.root_of(w), Node::Leaf(l) if *l == id);
        if !alone {
            self.in_window(w, |s| s.close_panel(id));
        } else if w == 0 {
            // Filled from another window on the main window's next frame.
            self.wins.main_empty = true;
        } else {
            self.wins.list[w].closing = true;
        }
    }

    /// Where the dragged tab is (screen points), and whether the button is
    /// still held.
    fn drag_pointer(&self, ctx: &Context) -> (Option<Pos2>, bool) {
        #[cfg(test)]
        {
            (ctx.pointer_latest_pos(), !ctx.input(|i| i.pointer.any_released()))
        }
        #[cfg(not(test))]
        {
            let (x, y) = crate::platform::cursor_pos();
            let ppp = ctx.pixels_per_point();
            (Some(Pos2::new(x as f32 / ppp, y as f32 / ppp)), crate::platform::primary_button_down())
        }
    }

    /// The window under the pointer (ignoring the one following it).
    pub fn window_under(&self, floating: Option<ViewportId>) -> Option<usize> {
        #[cfg(test)]
        {
            let _ = floating;
            Some(0)
        }
        #[cfg(not(test))]
        {
            let skip = floating.and_then(|v| self.wins.list.iter().position(|w| w.vid == v)).map(|i| self.hwnd_of(i)).unwrap_or(0);
            let (x, y) = crate::platform::cursor_pos();
            let h = crate::platform::top_window_at(x, y, skip);
            (0..self.wins.list.len()).find(|i| h != 0 && self.hwnd_of(*i) == h)
        }
    }

    /// The pointer in the current window's coordinates, when this window is
    /// the one a dragged tab is over.
    pub fn tab_drag_local(&self, ctx: &Context) -> Option<Pos2> {
        self.wins.tab_drag?;
        if self.wins.tab_target != Some(self.wins.cur) {
            return None;
        }
        #[cfg(test)]
        {
            ctx.pointer_latest_pos()
        }
        #[cfg(not(test))]
        {
            let (x, y) = crate::platform::cursor_pos();
            let (cx, cy) = crate::platform::screen_to_client(self.hwnd, x, y);
            let ppp = ctx.pixels_per_point();
            Some(Pos2::new(cx as f32 / ppp, cy as f32 / ppp))
        }
    }

    /// Once per frame while a tab is dragged: find the window under the
    /// pointer, move a window that follows the pointer, tear the tab off
    /// when it leaves every window, and apply the drop on release.
    pub fn tab_drag_tick(&mut self, ctx: &Context) {
        let Some(mut td) = self.wins.tab_drag else {
            self.wins.tab_target = None;
            return;
        };
        let (pointer, held) = self.drag_pointer(ctx);
        let copy = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
        if held {
            let Some(at) = pointer else { return };
            // A window with a single tab moves with it, as in a browser.
            if td.floating.is_none() && !cfg!(test) {
                if let Some(w) = self.window_of(td.drag.panel) {
                    let single = matches!(self.root_of(w), Node::Leaf(_)) && self.panel(td.drag.panel).is_some_and(|p| p.tabs.len() == 1);
                    if single && !copy {
                        td.floating = Some(self.wins.list[w].vid);
                        ctx.send_viewport_cmd_to(self.wins.list[w].vid, ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
                    }
                }
            }
            self.wins.tab_target = self.window_under(td.floating);
            if self.wins.tab_target.is_none() && td.floating.is_none() && !cfg!(test) {
                // Left every window: the tab becomes a window of its own,
                // following the pointer.
                if let Some(tab) = self.take_tab(td.drag.panel, td.drag.index, copy) {
                    let from = td.drag.panel;
                    // The new window shows the tab first in its strip: put
                    // that under the pointer, where it was grabbed.
                    td.grab = self.first_tab_offset() + td.in_tab;
                    let vid = self.new_window(tab, at - td.grab);
                    let new_panel = self.panels.last().map(|p| p.id).unwrap_or(0);
                    td.drag = TabDrag { panel: new_panel, index: 0 };
                    td.floating = Some(vid);
                    ctx.send_viewport_cmd_to(vid, ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
                    self.remove_if_empty(from);
                }
            }
            if let Some(v) = td.floating {
                // In that window's points: egui puts it in pixels by its own
                // (not known before it is first drawn: as it is).
                let ppp = ctx.pixels_per_point();
                let theirs = ctx.input_for(v, |i| i.viewport().native_pixels_per_point.map(|_| i.pixels_per_point)).unwrap_or(ppp);
                let at = at * (ppp / theirs);
                ctx.send_viewport_cmd_to(v, ViewportCommand::OuterPosition(at - td.grab));
                // Over another window the tab is shown there as a tab, as
                // in a browser; the window following the pointer turns
                // invisible so that window stays in sight.
                self.set_floating_hidden(v, self.wins.tab_target.is_some());
            }
            if self.wins.tab_target.is_none() {
                self.wins.tab_drop = None;
            }
            self.wins.tab_drag = Some(td);
            ctx.request_repaint();
            return;
        }
        // Released.
        self.wins.tab_drag = None;
        self.wins.tab_target = None;
        if let Some(v) = td.floating {
            // A window merged into another closes see-through (no flash); one
            // that stays, and the main window (it takes over the other), shows.
            if self.wins.tab_drop.is_none() || v == ViewportId::ROOT {
                self.set_floating_hidden(v, false);
            } else {
                self.wins.floating_hidden = false;
            }
            // In front while it followed the pointer; an ordinary window again.
            ctx.send_viewport_cmd_to(v, ViewportCommand::WindowLevel(egui::WindowLevel::Normal));
            ctx.send_viewport_cmd_to(v, ViewportCommand::Focus);
        }
        match self.wins.tab_drop.take() {
            Some((to, zone)) => {
                let copy = copy && td.floating.is_none();
                self.acts.push(Act::DropTab { from: td.drag.panel, index: td.drag.index, to, zone, copy });
            }
            None if td.floating.is_none() => self.acts.push(Act::TearOffTab { from: td.drag.panel, index: td.drag.index, copy }),
            None => {}
        }
    }

    /// Where the first tab of a new window is, from the window's top-left
    /// corner (after the sidebar, or after the menu buttons without it).
    pub fn first_tab_offset(&self) -> Vec2 {
        let side = if self.sidebar_visible { self.sidebar_w } else { 70.0 };
        Vec2::new(side + 4.0, 6.0)
    }

    /// Once per frame while files dragged from one of our windows are over
    /// another: on release, they go into the panel under the pointer there,
    /// which becomes active (its status bar shows the progress).
    pub fn file_cross_tick(&mut self, ctx: &Context) {
        if self.wins.file_cross.is_none() {
            return;
        }
        if cfg!(test) || crate::platform::primary_button_down() {
            ctx.request_repaint();
            return;
        }
        let Some(fc) = self.wins.file_cross.take() else { return };
        egui::DragAndDrop::clear_payload(ctx);
        let Some(w) = self.window_under(None) else { return };
        let vid = self.wins.list[w].vid;
        let ppp = self.ppp_of(ctx, w);
        let (x, y) = crate::platform::cursor_pos();
        self.in_window(w, |s| {
            let (cx, cy) = crate::platform::screen_to_client(s.hwnd, x, y);
            let at = egui::Pos2::new(cx as f32 / ppp, cy as f32 / ppp);
            let Some(&(id, _)) = s.panel_rects.iter().find(|(_, r)| r.contains(at)) else { return };
            s.active_panel = id;
            let dest = s.tab().path.clone();
            if !crate::fsutil::is_this_pc(&dest) {
                s.drop_paths(fc.paths, dest, fc.mods);
            }
        });
        ctx.send_viewport_cmd_to(vid, ViewportCommand::Focus);
        ctx.request_repaint();
    }

    /// In the window files are dragged over from another window: the panel
    /// they would go into, tinted, and what dropping does, by the pointer.
    pub fn draw_file_cross(&mut self, ctx: &Context) {
        let Some(fc) = &self.wins.file_cross else { return };
        if cfg!(test) || self.window_under(None) != Some(self.wins.cur) {
            return;
        }
        let (x, y) = crate::platform::cursor_pos();
        let (cx, cy) = crate::platform::screen_to_client(self.hwnd, x, y);
        let ppp = ctx.pixels_per_point();
        let at = egui::Pos2::new(cx as f32 / ppp, cy as f32 / ppp);
        let Some(&(id, r)) = self.panel_rects.iter().find(|(_, r)| r.contains(at)) else { return };
        let Some(dest) = self.panel(id).map(|p| p.tab().path.clone()) else { return };
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("file_cross")));
        painter.rect_filled(r, 0.0, self.pal.accent.gamma_multiply(0.18));
        let name = crate::fsutil::display_name(&dest);
        let label = match crate::tab::drop_op(&fc.paths, &dest, fc.mods) {
            crate::tab::DropOp::Copy => crate::i18n::trf("drag.copy_to", &[("name", &name)]),
            crate::tab::DropOp::Move => crate::i18n::trf("drag.move_to", &[("name", &name)]),
            crate::tab::DropOp::Link => crate::i18n::trf("drag.link_to", &[("name", &name)]),
            crate::tab::DropOp::Nothing => return,
        };
        let font = egui::FontId::proportional(self.font_px());
        let g = painter.layout_no_wrap(label, font, self.pal.text);
        let bx = egui::Rect::from_min_size(at + Vec2::new(14.0, 16.0), g.size() + Vec2::new(12.0, 6.0));
        painter.rect(bx, 4.0, self.pal.popup, egui::Stroke::new(1.0_f32, self.pal.border), egui::StrokeKind::Inside);
        painter.galley(bx.min + Vec2::new(6.0, 3.0), g, self.pal.text);
        ctx.request_repaint();
    }

    /// Makes the window following the pointer see-through (or not). It stays
    /// shown: hiding the main window would stop its frames, which drive
    /// every window.
    ///
    /// Checked against the window itself every frame: winit sets the
    /// window's extended style again when its level changes (the window is
    /// put on top as it starts to follow the pointer), which drops the
    /// see-through style set just before.
    fn set_floating_hidden(&mut self, vid: ViewportId, hidden: bool) {
        let Some(i) = self.wins.list.iter().position(|w| w.vid == vid) else {
            self.wins.floating_hidden = false;
            return;
        };
        let hwnd = self.hwnd_of(i);
        if hwnd != 0 && crate::platform::is_see_through(hwnd) != hidden {
            crate::platform::set_window_alpha(hwnd, if hidden { 0 } else { 255 });
        }
        self.wins.floating_hidden = hidden;
    }

    /// Takes a tab out of its panel (or a copy of it).
    pub fn take_tab(&mut self, panel: u64, index: usize, copy: bool) -> Option<Tab> {
        let p = self.panel_mut(panel)?;
        if index >= p.tabs.len() {
            return None;
        }
        if copy {
            return Some(p.tabs[index].duplicate());
        }
        let t = p.tabs.remove(index);
        if p.active > index || p.active >= p.tabs.len() {
            p.active = p.active.saturating_sub(1);
        }
        Some(t)
    }
}

#[cfg(test)]
mod tests {
    use super::{Win, WinManager, WinState, window_builder, WINDOW_SIZE};

    #[test]
    fn each_window_opened_gets_a_viewport_of_its_own() {
        let mut w = WinManager::new();
        let a = w.new_vid();
        let b = w.new_vid();
        assert_ne!(a, b);
        assert_ne!(a, egui::ViewportId::ROOT);
    }

    #[test]
    fn the_focused_window_falls_back_to_the_main_one() {
        let mut w = WinManager::new();
        let vid = w.new_vid();
        w.list.push(Win { vid, st: WinState::default(), builder: window_builder(None, WINDOW_SIZE), closing: false, hidden_frames: None, focus_on_show: false });
        assert_eq!(w.focused(), 0, "nothing in the foreground yet");
        w.last_focused = vid;
        assert_eq!(w.focused(), 1);
        w.list[1].closing = true;
        assert_eq!(w.focused(), 0, "a closing window is not the one");
    }
}
