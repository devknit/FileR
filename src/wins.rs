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
    /// Where the window goes, until it is there (see `settle_place`).
    pub place: Option<Place>,
    /// Maximized once there, before it shows (see `show_when_drawn`).
    pub maximize: bool,
    /// Where the window goes back to and whether maximized, last seen out
    /// of full screen (see `App::track_places`).
    pub normal: Option<((i32, i32, i32, i32), bool)>,
}

impl Win {
    pub fn main() -> Self {
        Self { vid: ViewportId::ROOT, st: WinState::default(), builder: ViewportBuilder::default(), closing: false, hidden_frames: None, focus_on_show: false, place: None, maximize: false, normal: None }
    }
}

/// Where a window is: the place it goes back to when neither maximized,
/// minimized nor full screen (physical pixels: left, top, right, bottom),
/// and whether it is maximized (or goes back to that) and full screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placement {
    pub rect: (i32, i32, i32, i32),
    pub maximized: bool,
    pub fullscreen: bool,
}

impl Placement {
    /// Its top-left corner (pixels).
    pub fn pos_px(&self) -> [i32; 2] {
        [self.rect.0, self.rect.1]
    }

    /// Its size in points at `ppp` pixels per point.
    pub fn size(&self, ppp: f32) -> Vec2 {
        Vec2::new((self.rect.2 - self.rect.0) as f32 / ppp, (self.rect.3 - self.rect.1) as f32 / ppp)
    }
}

/// Where a window to open goes.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Spot {
    At(Place),
    /// Saved by an older version, in points: given to egui as those
    /// versions did.
    Points(Pos2),
}

impl Spot {
    /// Whether a window of `size` (points) there would show on a monitor.
    fn on_a_monitor(&self, size: Vec2) -> bool {
        let scale = crate::platform::primary_scale();
        let px = match self {
            Spot::At(place) => place.px(scale),
            Spot::Points(p) => crate::settings::points_to_px([p.x, p.y], scale),
        };
        crate::platform::on_a_monitor(px, [size.x, size.y])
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
    /// Where the main window goes, taking another window over while full
    /// screen: once out of it (see `App::put_main`).
    pub adopted: Option<Placement>,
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
            adopted: None,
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

    /// The window the main one takes over when it closes or empties: the
    /// last opened of those staying, neither closing nor in `leaving`
    /// (asked to close with it). Taking over one of those would keep its
    /// tabs in the main window, and out of the closed windows.
    pub fn heir(&self, leaving: &[ViewportId]) -> Option<usize> {
        self.list.iter().rposition(|w| !w.closing && !leaving.contains(&w.vid)).filter(|k| *k != 0)
    }
}

pub const WINDOW_SIZE: Vec2 = Vec2::new(1100.0, 680.0);

/// Where a window goes on the screen: a point in physical pixels (the
/// same on every monitor) and an offset from it in the window's points,
/// taken at the scale of the monitor the window is on.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Place {
    pub anchor: [i32; 2],
    pub offset: Vec2,
}

impl Place {
    pub fn at(anchor: [i32; 2]) -> Self {
        Self { anchor, offset: Vec2::ZERO }
    }

    /// The window's top-left corner in physical pixels, for a window at
    /// `ppp` pixels per point.
    pub fn px(&self, ppp: f32) -> [i32; 2] {
        [(self.anchor[0] as f32 + self.offset.x * ppp).round() as i32, (self.anchor[1] as f32 + self.offset.y * ppp).round() as i32]
    }

    /// The position to create the window at (points): egui turns it into
    /// pixels by the primary monitor's scale (`primary`), which puts the
    /// window on the right monitor, then again by the scale of the monitor
    /// it is on, which puts it elsewhere when the two differ (corrected by
    /// `settle_place`).
    pub fn create_at(&self, primary: f32) -> Pos2 {
        Pos2::new(self.anchor[0] as f32 / primary, self.anchor[1] as f32 / primary) + self.offset
    }
}

/// The position to give egui (in the points of a window at `ppp`, which it
/// turns into pixels by that) to move a window whose top-left corner is at
/// `now` (physical pixels) to `target`; None when it is there.
pub fn place_step(now: Pos2, target: [i32; 2], ppp: f32) -> Option<Pos2> {
    let off = (now.x - target[0] as f32).abs().max((now.y - target[1] as f32).abs());
    (off >= 0.5).then(|| Pos2::new(target[0] as f32 / ppp, target[1] as f32 / ppp))
}

/// Where a window opened from another one goes: below and right of
/// `corner` (that window's top-left corner, pixels; None: the screen's), but
/// not right over another window's corner (`corners`) (two opened in a row).
/// `ppp`: pixels per point there, to compare the corners by.
pub fn cascade(corner: Option<[i32; 2]>, corners: &[[i32; 2]], ppp: f32) -> Place {
    let mut place = match corner {
        Some(c) => Place { anchor: c, offset: Vec2::splat(32.0) },
        None => Place { anchor: [0, 0], offset: Vec2::splat(80.0) },
    };
    let near = |p: [i32; 2]| corners.iter().any(|c| Vec2::new((c[0] - p[0]) as f32, (c[1] - p[1]) as f32).length() < 8.0 * ppp);
    while near(place.px(ppp)) {
        place.offset += Vec2::splat(32.0);
    }
    place
}

/// How many frames a new window may stay hidden while it is moved to its
/// place: shown then wherever it is.
const PLACE_FRAMES: u8 = 8;

/// A window's builder, created at `at` (points: see `Place::create_at`).
pub fn window_builder(at: Option<Pos2>, size: Vec2) -> ViewportBuilder {
    let b = ViewportBuilder::default()
        .with_title("FileR")
        .with_inner_size(size)
        .with_min_inner_size([520.0, 320.0])
        .with_decorations(false)
        .with_resizable(true)
        // Drops are FileR's own (see `shell::accept_drops`).
        .with_drag_and_drop(false)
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

    /// Opens a window holding `tab`, its top-left corner at `at`.
    pub fn new_window(&mut self, tab: Tab, at: Place) -> ViewportId {
        let panel = Panel::new(tab);
        let id = panel.id;
        self.panels.push(panel);
        self.add_window(Node::Leaf(id), id, Some(at), WINDOW_SIZE, false)
    }

    /// Opens a window on the panels of `root` (already in `panels`), its
    /// top-left corner at `at` (else a little below and right of the window
    /// last in the foreground), `size` in its own points, maximized there
    /// if `maximized`.
    pub fn add_window(&mut self, root: Node, active_panel: u64, at: Option<Place>, size: Vec2, maximized: bool) -> ViewportId {
        self.push_window(root, active_panel, at.map(Spot::At), size, maximized, true)
    }

    /// Opens a window as `add_window` does, at `at` only if it would show
    /// on a monitor there (one may have gone since it was there), brought
    /// to the foreground when it shows if `focus_on_show`.
    pub fn push_window(&mut self, root: Node, active_panel: u64, at: Option<Spot>, size: Vec2, maximized: bool, focus_on_show: bool) -> ViewportId {
        let primary = crate::platform::primary_scale();
        let (create, place) = match at.filter(|a| a.on_a_monitor(size)) {
            Some(Spot::Points(p)) => (p, None),
            Some(Spot::At(place)) => (place.create_at(primary), Some(place)),
            None => {
                let place = self.next_window_at();
                (place.create_at(primary), Some(place))
            }
        };
        let vid = self.wins.new_vid();
        self.wins.list.push(Win {
            vid,
            st: WinState { root, active_panel, ..Default::default() },
            builder: window_builder(Some(create), size),
            closing: false,
            hidden_frames: Some(0),
            focus_on_show,
            place,
            maximize: maximized,
            normal: None,
        });
        vid
    }

    /// Where a window opened now goes: a little below and right of the
    /// window last in the foreground, not right over another window (by
    /// where each goes back to: one minimized is off the screen, one
    /// maximized or full screen over all of it).
    fn next_window_at(&self) -> Place {
        let i = self.focused_window();
        let corner = |k: usize| self.placement_of(k).map(|p| p.pos_px()).or_else(|| self.wins.list[k].place.map(|p| p.px(self.ppp_of(&self.ctx, k))));
        let corners: Vec<[i32; 2]> = (0..self.wins.list.len()).filter_map(corner).collect();
        cascade(corner(i), &corners, self.ppp_of(&self.ctx, i))
    }

    fn fullscreen_of(&self, i: usize) -> bool {
        if i == self.wins.cur {
            self.fullscreen
        } else {
            self.wins.list[i].st.fullscreen
        }
    }

    fn set_fullscreen_of(&mut self, i: usize, on: bool) {
        if i == self.wins.cur {
            self.fullscreen = on;
        } else {
            self.wins.list[i].st.fullscreen = on;
        }
    }

    /// Where window `i` is (see `Placement`): what is kept of every window
    /// (closed, at exit) and what the main window takes on from one it
    /// takes over. Full screen, where it goes back to is where it was last
    /// seen out of it. None while its handle is unknown.
    pub fn placement_of(&self, i: usize) -> Option<Placement> {
        if i == 0 {
            if let Some(p) = self.wins.adopted {
                return Some(p);
            }
        }
        let w = &self.wins.list[i];
        let fullscreen = self.fullscreen_of(i);
        let (rect, maximized) = if fullscreen { w.normal? } else { crate::app::win_ops::normal_place(self.hwnd_of(i))? };
        Some(Placement { rect, maximized: maximized || w.maximize, fullscreen })
    }

    /// Once a frame: where each window goes back to, kept while out of full
    /// screen (full screen, a window covers its monitor, and only winit
    /// knows where it goes back to).
    pub fn track_places(&mut self) {
        for i in 0..self.wins.list.len() {
            if self.fullscreen_of(i) || (i == 0 && self.wins.adopted.is_some()) {
                continue;
            }
            if let Some(n) = crate::platform::normal_place(self.hwnd_of(i)) {
                self.wins.list[i].normal = Some(n);
            }
        }
    }

    /// Puts the main window (the current one) where `p` says, as it takes
    /// another window over. Full screen, it first leaves that, which winit
    /// does once this frame is over (putting it back where it was): it is
    /// put there on the next frame (see `put_adopted`), as is one taking
    /// over another again meanwhile (winit would put it back then).
    fn put_main(&mut self, ctx: &Context, p: Placement) {
        if self.fullscreen || self.wins.adopted.is_some() {
            if self.fullscreen {
                self.fullscreen = false;
                ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Fullscreen(false));
            }
            self.wins.adopted = Some(p);
            ctx.request_repaint();
            return;
        }
        self.wins.adopted = None;
        crate::platform::put_window(self.hwnd, p.rect, p.maximized);
        self.wins.list[0].normal = Some((p.rect, p.maximized));
        if p.fullscreen {
            self.fullscreen = true;
            ctx.send_viewport_cmd_to(ViewportId::ROOT, ViewportCommand::Fullscreen(true));
        }
    }

    /// The main window, out of full screen now, goes where the window it
    /// took over was (see `put_main`).
    pub fn put_adopted(&mut self, ctx: &Context) {
        if let Some(p) = self.wins.adopted.take() {
            self.activate(0);
            self.put_main(ctx, p);
        }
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
    /// its tabs were dragged away). `ppp`: the window's own pixels per
    /// point (its size is kept in those).
    fn closed_window_of(&self, i: usize, ppp: f32) -> Option<ClosedWindow> {
        let (place, mut root) = self.window_to_keep(i);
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
        let (pos_px, size) = (place.map(|p| p.pos_px()), place.map(|p| p.size(ppp)));
        Some(ClosedWindow { root, panels, active_panel, pos_px, size, maximized: place.is_some_and(|p| p.maximized) })
    }

    /// Shows window `i` once it has been drawn (the second frame: egui
    /// lays out on the first). One to maximize is maximized once in its
    /// place, still hidden, and shows once drawn so (see
    /// `platform::maximize_hidden`).
    fn show_when_drawn(&mut self, ctx: &Context, i: usize) {
        let hwnd = self.hwnd_of(i);
        let w = &mut self.wins.list[i];
        let Some(n) = w.hidden_frames else { return };
        let placed = w.place.is_none() || n >= PLACE_FRAMES;
        if w.maximize && placed && hwnd != 0 {
            w.maximize = false;
            w.place = None;
            w.hidden_frames = Some(0);
            crate::platform::maximize_hidden(hwnd);
            ctx.request_repaint();
            return;
        }
        if n < 2 || !placed {
            w.hidden_frames = Some(n + 1);
            ctx.request_repaint();
            return;
        }
        w.hidden_frames = None;
        w.place = None;
        crate::platform::let_show(hwnd);
        ctx.send_viewport_cmd(ViewportCommand::Visible(true));
        if std::mem::take(&mut w.maximize) {
            // Its handle unknown: maximized once shown.
            ctx.send_viewport_cmd(ViewportCommand::Maximized(true));
        }
        if w.focus_on_show {
            ctx.send_viewport_cmd(ViewportCommand::Focus);
        }
    }

    /// Moves window `i`, still hidden, to its place in pixels: egui turns
    /// the position a window is created at into pixels by the primary
    /// monitor's scale and then again by the scale of the monitor the window
    /// is on, which puts it elsewhere when those differ. A window following a
    /// dragged tab is moved by the drag.
    fn settle_place(&mut self, ctx: &Context, i: usize) {
        let following = self.wins.tab_drag.is_some_and(|d| d.floating == Some(self.wins.list[i].vid));
        let outer = ctx.input(|inp| inp.viewport().outer_rect);
        let w = &mut self.wins.list[i];
        let Some(place) = w.place else { return };
        let Some(outer) = outer.filter(|_| w.hidden_frames.is_some() && !following && !ctx.embed_viewports()) else {
            w.place = None;
            return;
        };
        let ppp = ctx.pixels_per_point();
        match place_step(outer.min * ppp, place.px(ppp), ppp) {
            None => w.place = None,
            Some(p) => {
                ctx.send_viewport_cmd(ViewportCommand::OuterPosition(p));
                ctx.request_repaint();
            }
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
                crate::widgets::clear_cancelled_conversion(ctx);
                self.settle_place(ctx, i);
                self.activate(i);
                if self.hwnd == 0 {
                    self.hwnd = self.unclaimed_window(ctx, self.wins.list[i].maximize);
                    crate::platform::cancel_drags_by_buttons(self.hwnd);
                    crate::shell::accept_drops(self.hwnd, &self.os_drops, &self.ctx, vid);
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
    /// Found while still hidden by one to maximize before it shows.
    fn unclaimed_window(&self, ctx: &Context, hidden: bool) -> isize {
        let known: Vec<isize> = (0..self.wins.list.len()).map(|i| self.hwnd_of(i)).collect();
        let free = crate::platform::thread_windows(hidden).into_iter().filter(|h| !known.contains(h));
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
        // Drops on it not taken (it is drawn no more): their folders held go.
        self.os_drops.forget(self.hwnd_of(i));
        let st = self.wins.list.remove(i).st;
        self.keep_bm_rename(st.bm_renaming);
        // What moved to the main window (the dialogs and the message shown
        // in this one, a bookmark's rename) is drawn on its next frame,
        // asked for here: the windows closed are removed once the main one
        // is drawn (see `show_windows`), in a frame no input may follow
        // (the one that takes the requests to close once gathered) (#557).
        self.ctx.request_repaint_of(ViewportId::ROOT);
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
        let ppp = self.ppp_of(ctx, 0);
        // Where it goes back to, maximized or full screen as it is (one
        // minimized is off the screen).
        let place = self.placement_of(k);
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
        self.forget_closes_of(ViewportId::ROOT);
        if let Some(p) = place {
            self.put_main(ctx, p);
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
        let heir = self.heir_window(&[]);
        if w == 0 && heir.is_none() {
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
        if let (0, Some(k)) = (w, heir) {
            self.adopt_window(ctx, k);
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

    /// Where the dragged tab is (screen points), and whether the left
    /// button is still held. Another button cancels the drag before (see
    /// `App::other_buttons_cancel_drags`).
    fn drag_pointer(&self, ctx: &Context) -> (Option<Pos2>, bool) {
        #[cfg(test)]
        {
            (ctx.pointer_latest_pos(), !ctx.input(|i| i.pointer.primary_released()))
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
            // Leaving full screen this frame: moved from the next.
            let mut leaving_full = false;
            // A window with a single tab moves with it, as in a browser.
            if td.floating.is_none() && !cfg!(test) {
                if let Some(w) = self.window_of(td.drag.panel) {
                    let single = matches!(self.root_of(w), Node::Leaf(_)) && self.panel(td.drag.panel).is_some_and(|p| p.tabs.len() == 1);
                    if single && !copy {
                        // Maximized or snapped beside others, it first goes
                        // back to its own size, as when its title bar is
                        // dragged: moving it would leave it maximized where
                        // it is let go. Full screen, it leaves that: winit
                        // puts it back where it was once this frame is over
                        // (maximized there, it then goes back to its size as
                        // it follows).
                        if self.fullscreen_of(w) {
                            self.set_fullscreen_of(w, false);
                            ctx.send_viewport_cmd_to(self.wins.list[w].vid, ViewportCommand::Fullscreen(false));
                            leaving_full = true;
                        } else if let Some(grab) = crate::platform::restore_to_follow(self.hwnd_of(w), crate::platform::cursor_pos(), ctx.zoom_factor()) {
                            td.grab = Vec2::new(grab[0], grab[1]);
                        }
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
                    let ppp = ctx.pixels_per_point();
                    let vid = self.new_window(tab, Place { anchor: [(at.x * ppp).round() as i32, (at.y * ppp).round() as i32], offset: -td.grab });
                    let new_panel = self.panels.last().map(|p| p.id).unwrap_or(0);
                    td.drag = TabDrag { panel: new_panel, index: 0 };
                    td.floating = Some(vid);
                    ctx.send_viewport_cmd_to(vid, ViewportCommand::WindowLevel(egui::WindowLevel::AlwaysOnTop));
                    self.remove_if_empty(from);
                }
            }
            if let Some(v) = td.floating {
                // Moved in pixels by the scale of the monitor it is on now:
                // its scale as last drawn is the old one for a frame once
                // the move takes it onto a monitor of another scale.
                let hwnd = self.wins.list.iter().position(|w| w.vid == v).map_or(0, |i| self.hwnd_of(i));
                if hwnd != 0 && !cfg!(test) {
                    if !leaving_full {
                        // Back from full screen maximized: to its own size,
                        // what is under the pointer kept under it.
                        if let Some(grab) = crate::platform::restore_to_follow(hwnd, crate::platform::cursor_pos(), ctx.zoom_factor()) {
                            td.grab = Vec2::new(grab[0], grab[1]);
                        }
                        crate::platform::follow_pointer(hwnd, [td.grab.x, td.grab.y], ctx.zoom_factor());
                    }
                } else {
                    // In that window's points: egui puts it in pixels by its own
                    // (not known before it is first drawn: as it is).
                    let ppp = ctx.pixels_per_point();
                    let theirs = ctx.input_for(v, |i| i.viewport().native_pixels_per_point.map(|_| i.pixels_per_point)).unwrap_or(ppp);
                    let at = at * (ppp / theirs);
                    ctx.send_viewport_cmd_to(v, ViewportCommand::OuterPosition(at - td.grab));
                }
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
        self.end_tab_drag(ctx, td, copy, false);
    }

    /// Cancels the drag of a tab (another button pressed, Escape): it drops
    /// nowhere. A window that followed the pointer stays where it is, an
    /// ordinary window again, as when let go outside every window.
    pub fn cancel_tab_drag(&mut self, ctx: &Context) {
        let Some(td) = self.wins.tab_drag else { return };
        self.wins.tab_drop = None;
        self.end_tab_drag(ctx, td, false, true);
    }

    /// Ends the drag of a tab, let go (or `cancelled`): applies the drop.
    fn end_tab_drag(&mut self, ctx: &Context, td: TabDragState, copy: bool, cancelled: bool) {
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
            None if td.floating.is_none() && !cancelled => self.acts.push(Act::TearOffTab { from: td.drag.panel, index: td.drag.index, copy }),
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
        let label = match crate::tab::drop_op(ctx, &fc.paths, &dest, fc.mods) {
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
    use super::{cascade, place_step, Place, Win, WinManager, WinState, window_builder, WINDOW_SIZE};
    use egui::{Pos2, Vec2};

    /// Where egui puts a window created at `points`: turned into pixels by
    /// the primary monitor's scale, then again by the scale of the monitor
    /// the window lands on (`egui_winit::create_winit_window_attributes`
    /// and `apply_viewport_builder_to_window`).
    fn egui_creates(points: Pos2, primary: f32, landed: f32) -> (Pos2, Pos2) {
        (points * primary, points * landed)
    }

    #[test]
    fn a_window_created_on_a_monitor_of_another_scale_lands_elsewhere_until_moved_in_pixels() {
        // The primary monitor at 125 %, the one above it (y < 0) at 100 %:
        // a window restored at (100, -900) pixels.
        let (primary, upper) = (1.25, 1.0);
        let place = Place::at([100, -900]);
        let (created, moved) = egui_creates(place.create_at(primary), primary, upper);
        assert_eq!(created, Pos2::new(100.0, -900.0), "created on the right monitor");
        assert_eq!(moved, Pos2::new(80.0, -720.0), "then moved by egui with the monitor's own scale");
        // Moved back to its place in pixels, in that window's points.
        let step = place_step(moved, place.px(upper), upper).expect("not there");
        assert_eq!(step * upper, Pos2::new(100.0, -900.0));
        assert_eq!(place_step(step * upper, place.px(upper), upper), None, "there now");
        // On a monitor of the same scale nothing moves.
        let (created, moved) = egui_creates(place.create_at(1.0), 1.0, 1.0);
        assert_eq!(created, moved);
        assert_eq!(place_step(moved, place.px(1.0), 1.0), None);
    }

    #[test]
    fn a_place_offset_in_points_is_taken_at_the_scale_of_the_monitor_the_window_is_on() {
        // A torn-off tab: the pointer in pixels, the tab's corner in points.
        let place = Place { anchor: [500, -300], offset: Vec2::new(-280.0, -20.0) };
        assert_eq!(place.px(1.0), [220, -320]);
        assert_eq!(place.px(1.25), [150, -325]);
        assert_eq!(place.px(1.5), [80, -330]);
        assert_eq!(Place::at([-7, 3]).px(1.75), [-7, 3], "a pixel place does not scale");
    }

    #[test]
    fn a_window_opened_from_another_one_steps_past_the_windows_there() {
        let alone = cascade(Some([100, 100]), &[[100, 100]], 1.25);
        assert_eq!(alone.px(1.25), [140, 140]);
        // One opened already there: the next one goes further.
        let next = cascade(Some([100, 100]), &[[100, 100], [140, 140]], 1.25);
        assert_eq!(next.px(1.25), [180, 180]);
        assert_eq!(cascade(None, &[], 1.0).px(1.0), [80, 80]);
    }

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
        w.list.push(Win { vid, st: WinState::default(), builder: window_builder(None, WINDOW_SIZE), closing: false, hidden_frames: None, focus_on_show: false, place: None, maximize: false, normal: None });
        assert_eq!(w.focused(), 0, "nothing in the foreground yet");
        w.last_focused = vid;
        assert_eq!(w.focused(), 1);
        w.list[1].closing = true;
        assert_eq!(w.focused(), 0, "a closing window is not the one");
    }
}
