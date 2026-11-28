//! UI tests that drive the real app with synthetic pointer input.

use crate::app::App;
use crate::commands::Cmd;
use crate::settings::{Options, State};
use egui::{Event, Modifiers, PointerButton, Pos2, RawInput, Rect, Vec2};
use std::path::PathBuf;

struct Harness {
    _guard: std::sync::MutexGuard<'static, ()>,
    ctx: egui::Context,
    app: App,
    time: f64,
    mods: Modifiers,
    pointer: Pos2,
}

impl Harness {
    fn new() -> Self {
        let guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        crate::i18n::init(None);
        let ctx = egui::Context::default();
        let dir = std::env::temp_dir();
        let app = App::with_context(ctx.clone(), 0, Options::default(), State::default(), Some(dir));
        let mut h = Self { _guard: guard, ctx, app, time: 0.0, mods: Modifiers::NONE, pointer: Pos2::ZERO };
        for _ in 0..3 {
            h.step(Vec::new());
        }
        h
    }

    fn step(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))),
            time: Some(self.time),
            modifiers: self.mods,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        let _ = self.ctx.run(raw, |ctx| app.frame(ctx));
    }

    fn move_to(&mut self, p: Pos2) {
        self.pointer = p;
        self.step(vec![Event::PointerMoved(p)]);
    }

    fn button(&mut self, pressed: bool) {
        let ev = Event::PointerButton { pos: self.pointer, button: PointerButton::Primary, pressed, modifiers: self.mods };
        self.step(vec![ev]);
    }

    /// Press at `from`, move in small steps to `to`, release there.
    fn drag(&mut self, from: Pos2, to: Pos2) {
        self.move_to(from);
        self.button(true);
        for k in 1..=12 {
            let t = k as f32 / 12.0;
            self.move_to(from + (to - from) * t);
        }
        self.button(false);
        self.step(Vec::new());
        self.step(Vec::new());
    }

    fn tab_center(&self, panel: u64, index: usize) -> Pos2 {
        let (x, w, _) = self.app.strips[&panel];
        let r = self.app.panel_rect(panel);
        Pos2::new(x + index as f32 * (w + 2.0) + w / 2.0, r.top() + 22.0)
    }

    fn layout(&self) -> Vec<usize> {
        let mut ids = Vec::new();
        self.app.root.leaves(&mut ids);
        ids.iter().map(|id| self.app.panel(*id).unwrap().tabs.len()).collect()
    }
}

fn tab_paths(h: &Harness, panel: u64) -> Vec<PathBuf> {
    h.app.panel(panel).unwrap().tabs.iter().map(|t| t.path.clone()).collect()
}

#[test]
fn drag_tab_to_panel_edge_splits_and_back_merges() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    assert_eq!(h.layout(), vec![2]);
    let first = h.app.panels[0].id;

    // Drop the first tab near the right edge of the panel body: split right.
    let r = h.app.panel_rect(first);
    let from = h.tab_center(first, 0);
    h.drag(from, Pos2::new(r.right() - 20.0, r.center().y));
    assert_eq!(h.layout(), vec![1, 1], "split right");

    // Drag the new panel's tab back into the middle of the first panel: merge.
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (left, right) = (ids[0], ids[1]);
    let from = h.tab_center(right, 0);
    let target = h.app.panel_rect(left);
    h.drag(from, target.center());
    assert_eq!(h.layout(), vec![2], "merged back");
}

#[test]
fn drag_tab_within_strip_reorders() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    // Give the tabs different paths to tell them apart.
    let sys = PathBuf::from(std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()));
    h.app.panel_mut(id).unwrap().tabs[1].navigate(sys.clone());
    h.step(Vec::new());
    let before = tab_paths(&h, id);
    let from = h.tab_center(id, 1);
    let (x, _, _) = h.app.strips[&id];
    h.drag(from, Pos2::new(x + 4.0, from.y));
    let after = tab_paths(&h, id);
    assert_eq!(after, vec![before[1].clone(), before[0].clone()], "reordered");
}

#[test]
fn drag_tab_to_bottom_edge_splits_vertically() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let from = h.tab_center(id, 1);
    h.drag(from, Pos2::new(r.center().x, r.bottom() - 20.0));
    assert_eq!(h.layout(), vec![1, 1]);
    assert!(matches!(h.app.root, crate::layout::Node::Split { vertical: true, .. }));
}
