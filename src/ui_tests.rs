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
    /// The commands the main window was sent, in every frame stepped.
    commands: Vec<egui::ViewportCommand>,
    /// What the last frame stepped drew.
    shapes: Vec<egui::epaint::ClippedShape>,
    /// Whether the last frame stepped turned the IME on.
    ime: bool,
    /// The pointer's look the last frame stepped asked for.
    cursor: egui::CursorIcon,
    /// The filter each texture was last given whole with, as the frames
    /// stepped sent it to be drawn.
    filters: std::collections::HashMap<egui::TextureId, egui::TextureOptions>,
    /// Input goes through `raw_input_hook` first, as eframe does for the
    /// main window (not for the other windows).
    hook: bool,
    /// The size of the main window, in points (1100 × 680).
    screen: Vec2,
    /// The longest side of a texture (none: egui's, 2048).
    max_texture_side: Option<usize>,
    /// How long the last frame stepped asked to wait for the next one.
    repaint_delay: std::time::Duration,
    /// The empty folder of this test the main window starts in (removed
    /// after the app is gone).
    dir: TestDir,
    /// The home folder of this test, with the places in it: what a window
    /// left without tabs shows, the sidebar's places.
    home: TestHome,
}

/// A folder of a test, removed when dropped.
struct TestDir(PathBuf);

impl TestDir {
    /// A new empty folder, of this harness alone: what another test left
    /// in the user's temp folder is not listed, nor its folders sized or
    /// its files' thumbnails made.
    fn new() -> Self {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("filer_harness_{}_{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The home folder of a test (on its thread) in place of the user's, with
/// the sidebar's places in it, all there (a place missing leaves the
/// sidebar once checked, moving the rows below it); the user's again when
/// dropped.
struct TestHome(TestDir);

impl TestHome {
    fn new() -> Self {
        let home = TestDir::new();
        for place in ["Desktop", "Downloads", "Documents", "Music", "Pictures", "Videos", "Favorites"] {
            std::fs::create_dir_all(home.0.join(place)).unwrap();
        }
        crate::fsutil::test_dirs::set_home(Some(home.0.clone()));
        Self(home)
    }

    fn path(&self) -> &std::path::Path {
        &self.0 .0
    }
}

impl Drop for TestHome {
    fn drop(&mut self) {
        crate::fsutil::test_dirs::set_home(None);
    }
}

impl Harness {
    /// Steps until the panel lists `n` items (it lists in the background,
    /// which takes a while on a busy machine), failing the test if it does
    /// not within a few seconds.
    fn wait_listed(&mut self, id: u64, n: usize) {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(5) {
            self.step(Vec::new());
            if self.app.panel(id).unwrap().tab().rows.len() == n {
                return;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        panic!("the panel lists {} items, not {n}", self.app.panel(id).unwrap().tab().rows.len());
    }

    /// Steps until the sidebar's rows stay the same for a while (the
    /// places are checked in the background), at most a few seconds.
    fn settle_sidebar(&mut self) {
        let keys = |h: &Self| h.app.side_rows.iter().map(|r| r.key.clone()).collect::<Vec<_>>();
        let start = std::time::Instant::now();
        let (mut last, mut same) = (keys(self), 0);
        while same < 10 && start.elapsed() < std::time::Duration::from_secs(5) {
            std::thread::sleep(std::time::Duration::from_millis(20));
            self.step(Vec::new());
            let now = keys(self);
            if now == last {
                same += 1;
            } else {
                (last, same) = (now, 0);
            }
        }
    }

    fn new() -> Self {
        Self::locked(crate::test_lock())
    }

    fn locked(guard: std::sync::MutexGuard<'static, ()>) -> Self {
        crate::settings::forget_app_config();
        crate::i18n::init(None);
        // How a folder was shown in an earlier test (its view remembered by
        // that app's frames, the default view set) is not this one's.
        crate::views::clear();
        crate::views::reset_default();
        let ctx = egui::Context::default();
        let dir = TestDir::new();
        let home = TestHome::new();
        let app = App::with_context(ctx.clone(), 0, Options::default(), State::default(), Some(dir.0.clone()));
        let mut h = Self { _guard: guard, ctx, app, time: 0.0, mods: Modifiers::NONE, pointer: Pos2::ZERO, commands: Vec::new(), shapes: Vec::new(), ime: false, cursor: egui::CursorIcon::Default, filters: Default::default(), hook: true, screen: Vec2::new(1100.0, 680.0), max_texture_side: None, repaint_delay: std::time::Duration::MAX, dir, home };
        for _ in 0..3 {
            h.step(Vec::new());
        }
        h
    }

    fn step(&mut self, events: Vec<Event>) {
        self.time += 1.0 / 60.0;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, self.screen)),
            max_texture_side: self.max_texture_side,
            time: Some(self.time),
            modifiers: self.mods,
            events,
            ..Default::default()
        };
        let app = &mut self.app;
        if self.hook {
            eframe::App::raw_input_hook(app, &self.ctx, &mut raw);
        }
        // As `App::frame_with_windows` (the other windows not drawn here).
        let out = self.ctx.run(raw, |ctx| {
            app.frame(ctx);
            app.settle_ending(ctx);
        });
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
            self.commands.extend(v.commands.iter().cloned());
            self.repaint_delay = v.repaint_delay;
        }
        self.shapes = out.shapes;
        for (id, delta) in out.textures_delta.set {
            if delta.pos.is_none() {
                self.filters.insert(id, delta.options);
            }
        }
        self.ime = out.platform_output.ime.is_some();
        self.cursor = out.platform_output.cursor_icon;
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

    fn click(&mut self, p: Pos2) {
        self.move_to(p);
        self.button(true);
        self.button(false);
        for _ in 0..3 {
            self.step(Vec::new());
        }
    }

    fn tab_center(&self, panel: u64, index: usize) -> Pos2 {
        let (x, w, _) = self.app.strips[&panel];
        let r = self.app.panel_rect(panel);
        Pos2::new(x + index as f32 * (w + 2.0) + w / 2.0, r.top() + 22.0)
    }

    /// The middle of a panel's drop guide for `zone`.
    fn guide(&self, panel: u64, zone: crate::tab::TabZone) -> Pos2 {
        self.app.tab_guides_of(panel).iter().find(|g| g.zone == zone).map(|g| g.rect.center()).unwrap()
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

    // Drop the first tab on the right guide: split right.
    let from = h.tab_center(first, 0);
    let to = h.guide(first, crate::tab::TabZone::Right);
    h.drag(from, to);
    assert_eq!(h.layout(), vec![1, 1], "split right");

    // Drag the new panel's tab back into the first panel, away from its
    // guides: merge.
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (left, right) = (ids[0], ids[1]);
    let from = h.tab_center(right, 0);
    let r = h.app.panel_rect(left);
    let to = Pos2::new(r.left() + 120.0, r.center().y + 150.0);
    assert!(h.app.tab_guides_of(left).iter().all(|g| !g.rect.contains(to)), "away from the guides");
    h.drag(from, to);
    assert_eq!(h.layout(), vec![2], "merged back");
}

#[test]
fn drag_tab_off_the_guides_stays_in_its_panel() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let from = h.tab_center(id, 1);
    let before = tab_paths(&h, id);
    // Near the right edge but not on a guide: it stays where it was.
    h.drag(from, Pos2::new(r.right() - 20.0, r.center().y + 120.0));
    assert_eq!(h.layout(), vec![2], "still in this panel");
    assert_eq!(h.app.wins.list.len(), 1, "no second window");
    assert_eq!(tab_paths(&h, id), before, "order kept");
}

#[test]
fn another_button_or_escape_cancels_the_drag_of_a_tab() {
    let other = |button: PointerButton| move |h: &Harness, pressed: bool| Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE };
    let escape = |_: &Harness, pressed: bool| Event::Key { key: egui::Key::Escape, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let cases: [(&str, Option<&dyn Fn(&Harness, bool) -> Event>); 4] = [("none", None), ("right", Some(&other(PointerButton::Secondary))), ("middle", Some(&other(PointerButton::Middle))), ("escape", Some(&escape))];
    for (name, cancel) in cases {
        let mut h = Harness::new();
        h.app.exec(Cmd::NewTab);
        h.step(Vec::new());
        let id = h.app.panels[0].id;
        let before = tab_paths(&h, id);
        // Onto the panel's right guide (a split there), then the other
        // button or Escape, held a while, before the left one is let go.
        let (from, to) = (h.tab_center(id, 0), h.guide(id, crate::tab::TabZone::Right));
        h.move_to(from);
        h.button(true);
        for k in 1..=12 {
            h.move_to(from + (to - from) * (k as f32 / 12.0));
        }
        assert!(h.app.wins.tab_drag.is_some(), "{name}: the tab is dragged");
        if let Some(event) = cancel {
            let e = event(&h, true);
            h.step(vec![e]);
            assert!(h.app.wins.tab_drag.is_none() && h.ctx.dragged_id().is_none(), "{name}: cancelled as it is pressed");
            h.step(Vec::new());
            let e = event(&h, false);
            h.step(vec![e]);
            // Moved on with the left button held: picked up again by none.
            h.move_to(to + Vec2::new(-30.0, 0.0));
            h.move_to(to);
            assert!(h.app.wins.tab_drag.is_none(), "{name}: dragged again");
        }
        h.button(false);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert_eq!(h.layout(), if cancel.is_none() { vec![1, 1] } else { vec![2] }, "{name}: split");
        if cancel.is_some() {
            assert_eq!(tab_paths(&h, id), before, "{name}: the tabs as they were");
            assert!(h.app.overlay.popup.is_none(), "{name}: a menu opened");
        }
        assert_eq!(h.app.wins.list.len(), 1, "{name}: no second window");
    }
}

#[test]
fn drag_tab_off_the_guides_of_another_panel_joins_its_strip() {
    use crate::tab::TabZone;
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    let from = h.tab_center(first, 0);
    let to = h.guide(first, TabZone::Right);
    h.drag(from, to);
    assert_eq!(h.layout(), vec![2, 1]);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (left, right) = (ids[0], ids[1]);
    let moved = h.app.panel(left).unwrap().tabs[1].path.clone();
    // Low in the right panel, away from its guides: last in its strip.
    let r = h.app.panel_rect(right);
    let from = h.tab_center(left, 1);
    h.drag(from, Pos2::new(r.center().x, r.bottom() - 10.0));
    assert_eq!(h.layout(), vec![1, 2]);
    assert_eq!(h.app.panel(right).unwrap().tabs[1].path, moved);
    assert_eq!(h.app.wins.list.len(), 1, "no second window");
}

#[test]
fn guides_of_two_panels_split_the_window_or_slot_between() {
    use crate::tab::TabZone;
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    // Side by side first.
    let from = h.tab_center(first, 0);
    let to = h.guide(first, TabZone::Right);
    h.drag(from, to);
    assert_eq!(h.layout(), vec![2, 1]);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let zones: Vec<TabZone> = h.app.tab_guides_of(ids[0]).iter().map(|g| g.zone).collect();
    // In a row: stacked splits in the middle; window edges on three sides;
    // a slot towards the right neighbour.
    for z in [TabZone::Top, TabZone::Bottom, TabZone::WindowLeft, TabZone::WindowTop, TabZone::WindowBottom, TabZone::Right] {
        assert!(zones.contains(&z), "{z:?} in {zones:?}");
    }
    assert!(!zones.contains(&TabZone::WindowRight));
    // A tab of the left panel along the whole bottom of the window.
    let from = h.tab_center(ids[0], 0);
    let to = h.guide(ids[0], TabZone::WindowBottom);
    h.drag(from, to);
    assert_eq!(h.layout(), vec![1, 1, 1]);
    assert!(matches!(h.app.root, crate::layout::Node::Split { vertical: true, .. }), "split the whole window");
}

#[test]
fn guides_of_a_window_with_one_panel_are_those_of_a_panel_alone() {
    use crate::tab::TabZone;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    // Another window has panels of its own.
    h.app.new_window(crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    let mut zones: Vec<TabZone> = h.app.tab_guides_of(first).iter().map(|g| g.zone).collect();
    zones.sort_by_key(|z| format!("{z:?}"));
    assert_eq!(zones, vec![TabZone::Bottom, TabZone::Left, TabZone::Right, TabZone::Top]);
}

/// The drop guides at the top of a panel (a split above it alone, a new
/// panel along the window's top, the slot between two panels one above the
/// other) stay as far below the tab strip, taller with a larger font, as at
/// the default font size (#544): the tab dragged into what of a guide is
/// below the strip goes where the guide says, not into the strip.
#[test]
fn the_drop_guides_below_the_tab_strip_are_in_reach_at_any_font_size() {
    use crate::tab::TabZone;
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    // How high each guide is below the strip, at 10 pt.
    let mut at_default = std::collections::HashMap::new();
    for layout in ["alone", "one above the other"] {
        if layout != "alone" {
            let (from, to) = (h.tab_center(first, 0), h.guide(first, TabZone::Bottom));
            h.drag(from, to);
            assert_eq!(h.layout(), vec![2, 1], "split");
        }
        let mut ids = Vec::new();
        h.app.root.leaves(&mut ids);
        for size in [10, 20, 14] {
            h.app.opts.font_size = size as f32;
            for _ in 0..3 {
                h.step(Vec::new());
            }
            // A tab of the first panel dragged over the part below its
            // panel's strip of each guide at the top of a panel.
            let from = h.tab_center(ids[0], 0);
            h.move_to(from);
            h.button(true);
            for k in 1..=6 {
                h.move_to(from + Vec2::new(0.0, 15.0 * k as f32));
            }
            for (n, &id) in ids.iter().enumerate() {
                let r = h.app.panel_rect(id);
                let body = Rect::from_min_max(Pos2::new(r.left(), r.top() + h.app.title_h()), r.max);
                let top: Vec<_> = h.app.tab_guides_of(id).into_iter().filter(|g| matches!(g.zone, TabZone::Top | TabZone::WindowTop)).collect();
                assert_eq!(top.len(), 1, "{layout}, panel {n}: a guide at the top {top:?}");
                for g in top {
                    let reach = g.rect.intersect(body);
                    let high = reach.height().max(0.0);
                    let at = format!("{layout}, {size} pt, panel {n}, {:?} {:?} (below the strip: {body:?})", g.zone, g.rect);
                    let d = *at_default.entry((layout, n, format!("{:?}", g.zone))).or_insert(high);
                    assert!(high > 0.0 && (high - d).abs() < 0.01, "{at}: {high} high below the strip, {d} at 10 pt");
                    h.move_to(reach.center());
                    assert_eq!(h.app.wins.tab_drop, Some((id, g.zone)), "{at}: dropped at {:?}", reach.center());
                }
            }
            h.app.cancel_tab_drag(&h.ctx);
            h.button(false);
            for _ in 0..3 {
                h.step(Vec::new());
            }
        }
    }
    assert_eq!(h.layout(), vec![2, 1], "no drop");
}

#[test]
fn drag_tab_within_strip_reorders() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    // Give the tabs different paths to tell them apart.
    let a = h.dir.0.join("a");
    std::fs::create_dir_all(&a).unwrap();
    h.app.panel_mut(id).unwrap().tabs[1].navigate(a.clone());
    h.step(Vec::new());
    let before = tab_paths(&h, id);
    let from = h.tab_center(id, 1);
    let (x, _, _) = h.app.strips[&id];
    h.drag(from, Pos2::new(x + 4.0, from.y));
    let after = tab_paths(&h, id);
    assert_eq!(after, vec![before[1].clone(), before[0].clone()], "reordered");
}

#[test]
fn dragged_tab_is_held_where_it_was_pressed() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    let from = h.tab_center(id, 1);
    let (x, w, _) = h.app.strips[&id];
    h.move_to(from);
    h.button(true);
    // One long move, as when the pointer is quick: the drag starts there.
    h.move_to(from + Vec2::new(30.0, -25.0));
    let td = h.app.wins.tab_drag.expect("dragging");
    assert_eq!(td.grab, from.to_vec2(), "from the window's corner to where the tab was pressed");
    assert!((x + w + 2.0 + td.in_tab.x - from.x).abs() < 1.0 && td.in_tab.y > 0.0, "in the tab, where it was pressed: {:?}", td.in_tab);
    h.button(false);
    h.step(Vec::new());
}

#[test]
fn only_the_left_button_drags_a_tab_or_the_window() {
    use crate::ui_chrome::SideKey;
    use egui::ViewportCommand;
    for button in [PointerButton::Secondary, PointerButton::Middle] {
        let mut h = Harness::new();
        h.app.exec(Cmd::NewTab);
        h.step(Vec::new());
        let id = h.app.panels[0].id;
        let press = |h: &mut Harness, pressed: bool| {
            let ev = Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE };
            h.step(vec![ev]);
        };
        let from = h.tab_center(id, 1);
        h.move_to(from);
        press(&mut h, true);
        for k in 1..=6 {
            h.move_to(from + Vec2::new(0.0, 10.0 * k as f32));
        }
        assert!(h.app.wins.tab_drag.is_none(), "{button:?}: the tab is not dragged");
        press(&mut h, false);
        h.step(Vec::new());
        h.step(Vec::new());
        assert_eq!(h.app.wins.list.len(), 1, "{button:?}: no window torn off");
        assert_eq!(h.app.panel(id).unwrap().tabs.len(), 2, "{button:?}: both tabs stay");
        // The strip's empty space and the sidebar's title move the window
        // only with the left button.
        let spaces: Vec<Rect> = h.app.title_rects.iter().filter(|r| r.width() > 60.0).copied().collect();
        assert_eq!(spaces.len(), 2, "the strip's and the sidebar's: {spaces:?}");
        for at in spaces.iter().map(|r| r.center()) {
            h.commands.clear();
            h.move_to(at);
            press(&mut h, true);
            for k in 1..=6 {
                h.move_to(at + Vec2::new(4.0 * k as f32, 0.0));
            }
            press(&mut h, false);
            h.step(Vec::new());
            assert!(!h.commands.iter().any(|c| matches!(c, ViewportCommand::StartDrag)), "{button:?} at {at:?}: {:?}", h.commands);
            h.drag(at, at + Vec2::new(24.0, 0.0));
            assert!(h.commands.iter().any(|c| matches!(c, ViewportCommand::StartDrag)), "the left button at {at:?}: {:?}", h.commands);
        }
        // Nor does it pick up a sidebar section to move.
        let header = h.app.side_rows.iter().find(|r| matches!(r.key, SideKey::Header(_))).map(|r| r.rect.center()).expect("a header");
        h.move_to(header);
        press(&mut h, true);
        for k in 1..=6 {
            h.move_to(header + Vec2::new(0.0, 6.0 * k as f32));
        }
        assert!(!egui::DragAndDrop::has_any_payload(&h.ctx), "{button:?}: no section picked up");
        press(&mut h, false);
        h.step(Vec::new());
    }
}

#[test]
fn only_the_left_button_resizes_the_sidebar_and_the_panels() {
    use crate::app::TITLE_H;
    // Press `button` at `from`, move to `to`, tell whether the pointer looks
    // like `look` while held there, release.
    let drag_by = |h: &mut Harness, button: PointerButton, from: Pos2, to: Pos2, look: egui::CursorIcon| -> bool {
        let press = |h: &mut Harness, pressed: bool| h.step(vec![Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE }]);
        h.move_to(from);
        press(h, true);
        for k in 1..=8 {
            h.move_to(from + (to - from) * (k as f32 / 8.0));
        }
        h.step(Vec::new());
        let looks = h.cursor == look;
        press(h, false);
        h.step(Vec::new());
        h.step(Vec::new());
        looks
    };
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    let to = h.guide(first, crate::tab::TabZone::Right);
    h.drag(h.tab_center(first, 0), to);
    assert_eq!(h.layout(), vec![1, 1], "split right");
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (left, right) = (ids[0], ids[1]);
    for button in [PointerButton::Secondary, PointerButton::Middle, PointerButton::Primary] {
        let primary = button == PointerButton::Primary;
        // The sidebar's edge (its right end, where the panels begin).
        let r = h.app.panel_rect(left);
        let edge = Pos2::new(r.left(), r.top() + TITLE_H + 200.0);
        let before = h.app.sidebar_w;
        let looks = drag_by(&mut h, button, edge, edge - Vec2::new(40.0, 0.0), egui::CursorIcon::ResizeHorizontal);
        assert_eq!(h.app.sidebar_w != before, primary, "{button:?}: the sidebar is resized");
        assert_eq!(looks, primary, "{button:?}: the pointer looks like resizing the sidebar");
        // The splitter between the two panels.
        let at = h.app.panel_rect(right).left();
        let split = Pos2::new(at - 0.5, h.app.panel_rect(right).center().y);
        let looks = drag_by(&mut h, button, split, split - Vec2::new(60.0, 0.0), egui::CursorIcon::ResizeHorizontal);
        assert_eq!(h.app.panel_rect(right).left() != at, primary, "{button:?}: the panels are resized");
        assert_eq!(looks, primary, "{button:?}: the pointer looks like resizing the panels");
    }
}
#[test]
fn only_the_left_button_drags_in_a_panel() {
    use crate::app::{BOTTOM_H, HEADER_H, TITLE_H, TOOLBAR_H};
    // Press `button` at `from`, move to `to` in `steps` steps (one jumps
    // there at once), release there.
    let drag_by = |h: &mut Harness, button: PointerButton, from: Pos2, to: Pos2, steps: usize, held: &mut dyn FnMut(&mut Harness)| {
        let press = |h: &mut Harness, pressed: bool| h.step(vec![Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE }]);
        h.move_to(from);
        press(h, true);
        for k in 1..=steps {
            h.move_to(from + (to - from) * (k as f32 / steps as f32));
        }
        h.step(Vec::new());
        held(h);
        press(h, false);
        h.step(Vec::new());
        h.step(Vec::new());
    };
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_left_only_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
    let row_h = h.app.row_h(16.0);
    let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
    let name_x = r.left() + 120.0;
    let file = Pos2::new(name_x, top + pitch + row_h / 2.0);
    let folder = Pos2::new(name_x + 20.0, top + row_h / 2.0);
    // The last column's header and its left edge (the edge resizes it).
    let last = *h.app.panel(id).unwrap().tab().columns.last().unwrap();
    let last_w = h.app.panel(id).unwrap().tab().col_widths[last];
    let header_y = top - HEADER_H / 2.0;
    let edge = Pos2::new(r.right() - 12.0 - last_w, header_y);
    let header = edge + Vec2::new(last_w / 2.0, 0.0);
    // The zoom box at the right end of the bottom bar.
    let zoom_box = Pos2::new(r.right() - 6.0 - 25.0, r.bottom() - BOTTOM_H / 2.0);
    for button in [PointerButton::Secondary, PointerButton::Middle, PointerButton::Primary] {
        let left = button == PointerButton::Primary;
        // An item dragged onto a folder: picked up by the left button only,
        // and dropped by none (the left one goes back to the item itself).
        let mut picked = false;
        drag_by(&mut h, button, file, folder, 12, &mut |h| {
            picked = egui::DragAndDrop::has_any_payload(&h.ctx);
            if left {
                h.move_to(file);
            }
        });
        assert_eq!(picked, left, "{button:?}: the item is picked up");
        for _ in 0..20 {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(dir.join("a.txt").exists() && !dir.join("sub").join("a.txt").exists(), "{button:?}: nothing moved");
        // A column header dragged far at once moves the column; its edge
        // resizes it.
        let order = h.app.panel(id).unwrap().tab().columns.clone();
        drag_by(&mut h, button, header, Pos2::new(r.left() + 40.0, header_y), 1, &mut |_| {});
        assert_eq!(h.app.panel(id).unwrap().tab().columns != order, left, "{button:?}: the column moves");
        h.app.panel_mut(id).unwrap().tab_mut().columns = order;
        for _ in 0..30 {
            h.step(Vec::new());
        }
        // Away from the edge (unless it follows), the pointer looks like
        // resizing only while the left button resizes.
        let mut resizing = false;
        drag_by(&mut h, button, edge, edge - Vec2::new(40.0, 0.0), 8, &mut |h| resizing = h.cursor == egui::CursorIcon::ResizeHorizontal);
        assert_eq!(resizing, left, "{button:?}: the pointer looks like resizing the column");
        let w = h.app.panel(id).unwrap().tab().col_widths[last];
        assert_eq!(w != last_w, left, "{button:?}: the column is resized");
        h.app.panel_mut(id).unwrap().tab_mut().col_widths[last] = last_w;
        h.step(Vec::new());
        // The zoom box scrubs the zoom sideways (in long steps: below 30 %
        // each step snaps to the nearest 10 %).
        let zoom = h.app.panel(id).unwrap().tab().zoom;
        drag_by(&mut h, button, zoom_box, zoom_box + Vec2::new(60.0, 0.0), 2, &mut |_| {});
        assert_eq!(h.app.panel(id).unwrap().tab().zoom != zoom, left, "{button:?}: the zoom changes");
        h.app.panel_mut(id).unwrap().tab_mut().set_zoom(zoom);
        h.step(Vec::new());
    }
    // The inspector's edge resizes it.
    h.app.exec(Cmd::ToggleInspector);
    h.step(Vec::new());
    let area = Rect::from_min_max(Pos2::new(r.left(), r.top() + TITLE_H), r.max);
    let y = area.center().y;
    for button in [PointerButton::Secondary, PointerButton::Middle, PointerButton::Primary] {
        let before = h.app.inspector_w;
        let x = area.right() - crate::app::inspector_extent(area.width(), before, crate::app::INSPECTOR_MIN_W);
        let mut resizing = false;
        drag_by(&mut h, button, Pos2::new(x, y), Pos2::new(x - 80.0, y), 8, &mut |h| resizing = h.cursor == egui::CursorIcon::ResizeHorizontal);
        assert_eq!(h.app.inspector_w != before, button == PointerButton::Primary, "{button:?}: the inspector is resized");
        assert_eq!(resizing, button == PointerButton::Primary, "{button:?}: the pointer looks like resizing the inspector");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_button_clicked_while_the_left_drags_drops_nothing() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    // Drag with the left button from `from` to `to`; there, click `other`
    // (if any) and go on a little before releasing the left one. Tells
    // whether anything was still dragged after the other click.
    let drag_with = |h: &mut Harness, from: Pos2, to: Pos2, other: Option<PointerButton>| -> bool {
        h.move_to(from);
        h.button(true);
        for k in 1..=12 {
            h.move_to(from + (to - from) * (k as f32 / 12.0));
        }
        let mut held = true;
        if let Some(button) = other {
            for pressed in [true, false] {
                h.step(vec![Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE }]);
            }
            h.step(Vec::new());
            held = egui::DragAndDrop::has_any_payload(&h.ctx);
            h.move_to(to + Vec2::new(1.0, 0.0));
            h.move_to(to);
        }
        h.button(false);
        h.step(Vec::new());
        h.step(Vec::new());
        held
    };
    // Through `raw_input_hook` (the main window) the other button cancels
    // the drag as it is pressed and clicks nothing (#479). Without it (as in
    // the other windows, which eframe gives no hook), egui ends the drag as
    // the other button is let go, and `take_dropped` drops nothing then
    // (#468): there the other click is a click of its own, which may open a
    // menu or a tab, so each case is in a fresh window.
    let others = [None, Some(PointerButton::Secondary), Some(PointerButton::Middle)];
    for (hooked, other) in [true, false].into_iter().flat_map(|k| others.map(|o| (k, o))) {
        let fresh = || {
            let mut h = Harness::new();
            h.hook = hooked;
            h
        };
        // An item dragged onto a folder.
        let mut h = fresh();
        let dir = std::env::temp_dir().join(format!("filer_other_button_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let id = h.app.panels[0].id;
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 2);
        let r = h.app.panel_rect(id);
        let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
        let row_h = h.app.row_h(16.0);
        let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
        let file = Pos2::new(r.left() + 120.0, top + pitch + row_h / 2.0);
        let folder = Pos2::new(r.left() + 140.0, top + row_h / 2.0);
        let held = drag_with(&mut h, file, folder, other);
        assert!(other.is_none() || !held, "{other:?} (hooked {hooked}): the other click ends the drag");
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs(if other.is_none() { 5 } else { 1 }) && dir.join("a.txt").exists() {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(dir.join("sub").join("a.txt").exists(), other.is_none(), "{other:?} (hooked {hooked}): the item moved into the folder");
        assert_eq!(dir.join("a.txt").exists(), other.is_some(), "{other:?} (hooked {hooked}): the item stays");
        let _ = std::fs::remove_dir_all(&dir);
        drop(h);
        // A sidebar section and a bookmark dragged below others.
        let mut h = fresh();
        h.app.state.sidebar.hidden_sections = vec!["storage".to_string()];
        for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
            h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
        }
        h.settle_sidebar();
        let row = |h: &Harness, key: &SideKey| h.app.side_rows.iter().find(|r| &r.key == key).map(|r| r.rect).expect("the row");
        let sections = h.app.state.sidebar.sections();
        let headers: Vec<SideKey> = h.app.side_rows.iter().filter(|r| matches!(r.key, SideKey::Header(_))).map(|r| r.key.clone()).collect();
        let (from, to) = (row(&h, &headers[0]).center(), row(&h, &headers[1]));
        drag_with(&mut h, from, Pos2::new(to.center().x, to.bottom() - 2.0), other);
        h.step(Vec::new());
        assert_eq!(h.app.state.sidebar.sections() != sections, other.is_none(), "{other:?} (hooked {hooked}): the section moved ({sections:?})");
        drop(h);
        let mut h = fresh();
        h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
        for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
            h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
        }
        h.settle_sidebar();
        let names = |h: &Harness| h.app.bm_tree().iter().map(|b| if let Bm::Folder { name, .. } = b { name.clone() } else { String::new() }).collect::<Vec<_>>();
        let before = names(&h);
        let (from, to) = (row(&h, &SideKey::Bm(vec![0])).center(), row(&h, &SideKey::Bm(vec![2])));
        drag_with(&mut h, from, Pos2::new(to.center().x, to.bottom() - 2.0), other);
        h.step(Vec::new());
        assert_eq!(names(&h) != before, other.is_none(), "{other:?} (hooked {hooked}): the bookmark moved ({before:?})");
    }
}

#[test]
fn another_button_pressed_while_the_left_drags_cancels_it_and_clicks_nothing() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    let dir = std::env::temp_dir().join(format!("filer_other_press_{}", std::process::id()));
    let open = |h: &mut Harness| -> (u64, Pos2, Pos2) {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let id = h.app.panels[0].id;
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 2);
        let r = h.app.panel_rect(id);
        let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
        let row_h = h.app.row_h(16.0);
        let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
        (id, Pos2::new(r.left() + 120.0, top + pitch + row_h / 2.0), Pos2::new(r.left() + 140.0, top + row_h / 2.0))
    };
    let stays = |h: &mut Harness, what: &str| {
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(500) {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(dir.join("a.txt").exists() && !dir.join("sub").join("a.txt").exists(), "{what}: the item moved into the folder");
    };
    for other in [PointerButton::Secondary, PointerButton::Middle] {
        let press = |h: &mut Harness, pressed: bool| h.step(vec![Event::PointerButton { pos: h.pointer, button: other, pressed, modifiers: Modifiers::NONE }]);
        // Clicked on the folder without a drag: a menu, a new tab.
        let mut h = Harness::new();
        let (id, _, folder) = open(&mut h);
        h.move_to(folder);
        press(&mut h, true);
        press(&mut h, false);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        // A right click chooses the folder (and asks for its menu), a middle
        // one opens it in a new tab.
        let clicked = |h: &Harness, id: u64| h.app.overlay.popup.is_some() || h.app.panel(id).unwrap().tabs.len() > 1 || h.app.panel(id).unwrap().tab().targets().contains(&dir.join("sub"));
        assert!(clicked(&h, id), "{other:?}: the click alone does nothing");
        drop(h);
        // Clicked there while an item is dragged (files carried over another
        // window too): cancelled as it is pressed, and it clicks nothing.
        let mut h = Harness::new();
        let (id, file, folder) = open(&mut h);
        h.move_to(file);
        h.button(true);
        for k in 1..=12 {
            h.move_to(file + (folder - file) * (k as f32 / 12.0));
        }
        assert!(egui::DragAndDrop::has_any_payload(&h.ctx), "{other:?}: the item is picked up");
        h.app.wins.file_cross = Some(crate::wins::FileCross { paths: vec![dir.join("a.txt")], mods: Modifiers::NONE });
        press(&mut h, true);
        assert!(!egui::DragAndDrop::has_any_payload(&h.ctx) && h.ctx.dragged_id().is_none(), "{other:?}: still dragged");
        assert!(h.app.wins.file_cross.is_none(), "{other:?}: still carried over another window");
        h.step(Vec::new());
        h.step(Vec::new());
        press(&mut h, false);
        h.step(Vec::new());
        // Pressed again with the left button still held: dropped too.
        press(&mut h, true);
        press(&mut h, false);
        h.move_to(folder + Vec2::new(8.0, 0.0));
        h.move_to(folder);
        assert!(!egui::DragAndDrop::has_any_payload(&h.ctx), "{other:?}: picked up again");
        h.button(false);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert!(!clicked(&h, id), "{other:?}: clicked while the left button dragged");
        stays(&mut h, &format!("{other:?}"));
        drop(h);
        // Held from before the drag and let go with the left one in the same
        // frame: cancelled, not dropped.
        let mut h = Harness::new();
        let (_, file, folder) = open(&mut h);
        h.move_to(file);
        press(&mut h, true);
        h.button(true);
        for k in 1..=12 {
            h.move_to(file + (folder - file) * (k as f32 / 12.0));
        }
        assert!(egui::DragAndDrop::has_any_payload(&h.ctx), "{other:?} held: the item is picked up");
        let up = |button| Event::PointerButton { pos: folder, button, pressed: false, modifiers: Modifiers::NONE };
        h.step(vec![up(other), up(PointerButton::Primary)]);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        stays(&mut h, &format!("{other:?} with the left one"));
        drop(h);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_button_pressed_in_another_window_while_the_left_drags_clicks_nothing() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_RBUTTONDOWN, WM_RBUTTONUP};
    let dir = std::env::temp_dir().join(format!("filer_other_window_press_{}", std::process::id()));
    for (other, down, up) in [(PointerButton::Secondary, WM_RBUTTONDOWN, WM_RBUTTONUP), (PointerButton::Middle, WM_MBUTTONDOWN, WM_MBUTTONUP)] {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        // The harness's window stands for a window other than the main one:
        // its input goes past no `raw_input_hook` (eframe calls it for the
        // main window, here with nothing), only past its native window's.
        let win = crate::platform::ButtonTestWindow::new();
        let mut h = Harness::new();
        h.hook = false;
        let id = h.app.panels[0].id;
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 2);
        let r = h.app.panel_rect(id);
        let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
        let row_h = h.app.row_h(16.0);
        let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
        let (file, folder) = (Pos2::new(r.left() + 120.0, top + pitch + row_h / 2.0), Pos2::new(r.left() + 140.0, top + row_h / 2.0));
        let step = |h: &mut Harness, events: Vec<Event>| {
            eframe::App::raw_input_hook(&mut h.app, &h.ctx, &mut RawInput::default());
            h.step(events);
        };
        let press = |h: &mut Harness, msg: u32, pressed: bool| {
            let through = win.send(msg, true);
            let events = if through { vec![Event::PointerButton { pos: h.pointer, button: other, pressed, modifiers: Modifiers::NONE }] } else { Vec::new() };
            step(h, events);
            through
        };
        h.move_to(file);
        h.button(true);
        for k in 1..=12 {
            let p = file + (folder - file) * (k as f32 / 12.0);
            h.pointer = p;
            step(&mut h, vec![Event::PointerMoved(p)]);
        }
        assert!(egui::DragAndDrop::has_any_payload(&h.ctx), "{other:?}: the item is picked up");
        assert!(crate::platform::left_drag().0, "{other:?}: the windows not told of the drag");
        let through = press(&mut h, down, true);
        assert!(!egui::DragAndDrop::has_any_payload(&h.ctx) && h.ctx.dragged_id().is_none(), "{other:?}: still dragged");
        step(&mut h, Vec::new());
        let through = press(&mut h, up, false) || through;
        // Pressed again with the left button still held: dropped too.
        let through = press(&mut h, down, true) || press(&mut h, up, false) || through;
        assert!(!through, "{other:?}: got past the window");
        win.send(WM_LBUTTONUP, false);
        h.button(false);
        for _ in 0..3 {
            step(&mut h, Vec::new());
        }
        let clicked = h.app.overlay.popup.is_some() || h.app.panel(id).unwrap().tabs.len() > 1 || h.app.panel(id).unwrap().tab().targets().contains(&dir.join("sub"));
        assert!(!clicked, "{other:?}: clicked while the left button dragged");
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_millis(500) {
            step(&mut h, Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(dir.join("a.txt").exists() && !dir.join("sub").join("a.txt").exists(), "{other:?}: the item moved into the folder");
        drop(h);
        drop(win);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_button_pressed_in_another_window_stops_the_drag_of_that_window() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP};
    // The harness's pass is a window other than the main one (egui keeps a
    // drag for each window); eframe calls `raw_input_hook` before the main
    // window's pass, outside this one.
    let other = egui::ViewportId::from_hash_of("another window");
    let run = |h: &mut Harness, events: Vec<Event>| {
        eframe::App::raw_input_hook(&mut h.app, &h.ctx, &mut RawInput::default());
        h.time += 1.0 / 60.0;
        let raw = RawInput {
            viewport_id: other,
            viewports: std::iter::once((other, egui::ViewportInfo::default())).collect(),
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))),
            time: Some(h.time),
            modifiers: h.mods,
            events,
            ..Default::default()
        };
        let app = &mut h.app;
        let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
    };
    let win = crate::platform::ButtonTestWindow::new();
    let mut h = Harness::new();
    h.app.hwnd = win.0;
    for _ in 0..3 {
        run(&mut h, Vec::new());
    }
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let header_y = r.top() + TITLE_H + TOOLBAR_H + HEADER_H / 2.0;
    let last = *h.app.panel(id).unwrap().tab().columns.last().unwrap();
    let last_w = h.app.panel(id).unwrap().tab().col_widths[last];
    let edge = Pos2::new(r.right() - 12.0 - last_w, header_y);
    let width = |h: &Harness| h.app.panel(id).unwrap().tab().col_widths[last];
    let left = |pressed: bool| Event::PointerButton { pos: Pos2::ZERO, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
    run(&mut h, vec![Event::PointerMoved(edge)]);
    run(&mut h, vec![Event::PointerMoved(edge), Event::PointerButton { pos: edge, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
    for k in 1..=4 {
        run(&mut h, vec![Event::PointerMoved(edge - Vec2::new(10.0 * k as f32, 0.0))]);
    }
    let resized = width(&h);
    assert_ne!(resized, last_w, "the column's edge not dragged");
    assert!(!win.send(WM_MBUTTONDOWN, true), "pressed: got past the window");
    run(&mut h, Vec::new());
    for k in 5..=8 {
        run(&mut h, vec![Event::PointerMoved(edge - Vec2::new(10.0 * k as f32, 0.0))]);
    }
    assert_eq!(width(&h), resized, "the column's edge still follows the pointer");
    assert!(!win.send(WM_MBUTTONUP, true));
    win.send(WM_LBUTTONUP, false);
    run(&mut h, vec![left(false)]);
    h.app.hwnd = 0;
    drop(h);
    drop(win);
}

#[test]
fn a_drag_whose_release_went_elsewhere_lets_the_left_button_go_in_its_own_window() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    use windows_sys::Win32::UI::WindowsAndMessaging::{PeekMessageW, MSG, PM_REMOVE, WM_LBUTTONUP, WM_MOUSEFIRST, WM_MOUSELAST, WM_MOUSEMOVE};
    // Windows' drag and drop takes the release (as `primary_button_down`
    // finds here, the button not held): the window the item was dragged
    // from lets the left button go in its egui. The main window by its
    // input; another by its native window, eframe calling `raw_input_hook`
    // for the main window only.
    let posted = |hwnd: isize| {
        let mut got = Vec::new();
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        while unsafe { PeekMessageW(&mut msg, hwnd as _, WM_MOUSEFIRST, WM_MOUSELAST, PM_REMOVE) } != 0 {
            got.push(msg.message);
        }
        got
    };
    let dir = std::env::temp_dir().join(format!("filer_release_elsewhere_{}", std::process::id()));
    for vid in [egui::ViewportId::ROOT, egui::ViewportId::from_hash_of("another window")] {
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let win = crate::platform::ButtonTestWindow::new();
        let mut h = Harness::new();
        h.hook = false;
        let id = h.app.panels[0].id;
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 2);
        h.app.hwnd = win.0;
        // In window `vid`; the main window's input goes past
        // `raw_input_hook` before, and is kept to see what it was given.
        let run = |h: &mut Harness, events: Vec<Event>| {
            let mut main = RawInput::default();
            eframe::App::raw_input_hook(&mut h.app, &h.ctx, &mut main);
            h.time += 1.0 / 60.0;
            let raw = RawInput {
                viewport_id: vid,
                viewports: std::iter::once((vid, egui::ViewportInfo::default())).collect(),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))),
                time: Some(h.time),
                modifiers: h.mods,
                events,
                ..Default::default()
            };
            let app = &mut h.app;
            let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
            main.events
        };
        let r = h.app.panel_rect(id);
        let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
        let row_h = h.app.row_h(16.0);
        let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
        let file = Pos2::new(r.left() + 120.0, top + pitch + row_h / 2.0);
        posted(win.0);
        run(&mut h, vec![Event::PointerMoved(file)]);
        run(&mut h, vec![Event::PointerButton { pos: file, button: PointerButton::Primary, pressed: true, modifiers: Modifiers::NONE }]);
        let mut main = Vec::new();
        for k in 1..=12 {
            main.extend(run(&mut h, vec![Event::PointerMoved(file + Vec2::new(0.0, 6.0 * k as f32))]));
        }
        main.extend(run(&mut h, Vec::new()));
        let released = main.iter().any(|e| matches!(e, Event::PointerButton { button: PointerButton::Primary, pressed: false, .. }));
        let got = posted(win.0);
        assert!(!egui::DragAndDrop::has_any_payload(&h.ctx), "{vid:?}: the drag goes on");
        if vid == egui::ViewportId::ROOT {
            assert!(released, "the main window: no release given");
            assert!(got.is_empty(), "the main window: posted {got:?}");
        } else {
            assert!(!released, "another window: a release given to the main window");
            assert_eq!(got, [WM_MOUSEMOVE, WM_MOUSEMOVE, WM_LBUTTONUP], "another window: the release not posted to it");
        }
        h.app.hwnd = 0;
        drop(h);
        drop(win);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn another_button_cancels_the_rubber_band_and_a_column_moved_by_its_header() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    // Drag with the left button through `path`; at its middle point, click
    // `other` (if any). `look` is called just after that click.
    let drag_with = |h: &mut Harness, path: [Pos2; 3], other: Option<PointerButton>, look: &mut dyn FnMut(&Harness)| {
        h.move_to(path[0]);
        h.button(true);
        for (a, b) in [(path[0], path[1]), (path[1], path[2])] {
            for k in 1..=12 {
                h.move_to(a + (b - a) * (k as f32 / 12.0));
            }
            if b == path[1] {
                if let Some(button) = other {
                    for pressed in [true, false] {
                        h.step(vec![Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE }]);
                    }
                    look(h);
                }
            }
        }
        h.button(false);
        for _ in 0..3 {
            h.step(Vec::new());
        }
    };
    for other in [None, Some(PointerButton::Secondary), Some(PointerButton::Middle)] {
        // The rubber band: from the side of the rows into the name column,
        // then on down.
        let mut h = Harness::new();
        let (id, dir) = files_in_panel(&mut h, "band_other", 6);
        let r = h.app.panel_rect(id);
        let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
        let row_h = h.app.row_h(16.0);
        let y = |k: f32| top + row_h * k;
        let chosen = |h: &Harness| h.app.panel(id).unwrap().tab().sel.set.len();
        let mut at_click = 0;
        drag_with(&mut h, [Pos2::new(r.right() - 40.0, y(0.3)), Pos2::new(r.left() + 120.0, y(1.5)), Pos2::new(r.left() + 120.0, y(5.5))], other, &mut |h| at_click = chosen(h));
        assert!(other.is_none() || (1..6).contains(&at_click), "{other:?}: {at_click} chosen as the other button is pressed");
        assert_eq!(chosen(&h), if other.is_none() { 6 } else { at_click }, "{other:?}: the band went on after the other click");
        let _ = std::fs::remove_dir_all(&dir);
        drop(h);
        // The last column's header moved to the left past the others: put
        // back as it was by the other click.
        let mut h = Harness::new();
        let id = h.app.panels[0].id;
        let r = h.app.panel_rect(id);
        let hy = r.top() + TITLE_H + TOOLBAR_H + HEADER_H / 2.0;
        let order = |h: &Harness| h.app.panel(id).unwrap().tab().columns.clone();
        let before = order(&h);
        let mut at_click = Vec::new();
        drag_with(&mut h, [Pos2::new(r.right() - 40.0, hy), Pos2::new(r.right() - 300.0, hy), Pos2::new(r.right() - 500.0, hy)], other, &mut |h| at_click = order(h));
        assert_eq!(order(&h) != before, other.is_none(), "{other:?}: the column moved ({before:?})");
        if other.is_some() {
            assert_eq!(at_click, before, "{other:?}: put back as the other button is pressed");
        }
    }
}

#[test]
fn a_harness_starts_with_no_view_an_earlier_test_left() {
    use crate::settings::ViewMode;
    // An earlier test leaves its folder in the list view (as the zoom box
    // scrubbed to 20 % does), remembered by its frames, and a default view
    // of its own: the columns' headers were gone in the next test.
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().set_zoom(20);
    h.step(Vec::new());
    assert_eq!(h.app.panel(id).unwrap().tab().view, ViewMode::List);
    crate::views::set_default(crate::views::View { mode: ViewMode::MediumIcons, ..Default::default() });
    let left = h.dir.0.clone();
    // The next test, without letting go of the lock meanwhile (a tab test
    // would open its folder with the default view left).
    let Harness { _guard: guard, app, dir, home, .. } = h;
    drop(app);
    drop(dir);
    drop(home);
    let h = Harness::locked(guard);
    assert_eq!(crate::views::snapshot().0.len(), 0, "the views remembered before");
    assert!(!crate::views::has_own_default(), "the default view set before");
    assert!(crate::views::resolve(&left).0.same(&crate::views::View::default()));
    let t = h.app.tab();
    assert_eq!((t.view, t.columns.clone()), (ViewMode::Details, crate::columns::FACTORY.to_vec()));
    assert!(t.path == h.dir.0 && t.path != left, "a folder of its own: {:?}", t.path);
    assert_eq!(t.rows.len(), 0, "an empty folder of its own");
}

#[test]
fn only_the_left_button_shows_the_window_edge_resizes() {
    let mut h = Harness::new();
    let edge = Pos2::new(2.0, 400.0);
    for button in [PointerButton::Secondary, PointerButton::Middle, PointerButton::Primary] {
        let press = |h: &mut Harness, pressed: bool| h.step(vec![Event::PointerButton { pos: h.pointer, button, pressed, modifiers: Modifiers::NONE }]);
        h.move_to(edge);
        assert_eq!(h.cursor, egui::CursorIcon::ResizeWest, "{button:?}: hovering the edge");
        press(&mut h, true);
        for k in 1..=6 {
            h.move_to(edge + Vec2::new(0.0, 8.0 * k as f32));
        }
        h.step(Vec::new());
        let looks = h.cursor == egui::CursorIcon::ResizeWest;
        press(&mut h, false);
        h.step(Vec::new());
        assert_eq!(looks, button == PointerButton::Primary, "{button:?}: the pointer looks like resizing the window while held");
        h.move_to(Pos2::new(500.0, 400.0));
    }
}

#[test]
fn a_slow_drag_on_the_zoom_box_moves_the_zoom_below_30() {
    use crate::app::BOTTOM_H;
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let zoom_box = Pos2::new(r.right() - 6.0 - 25.0, r.bottom() - BOTTOM_H / 2.0);
    // Start at `zoom`, press on the box, move by each of `moves` (one frame
    // each), release; the zoom after every frame.
    let scrub = |h: &mut Harness, zoom: u32, moves: &[f32]| -> Vec<u32> {
        h.app.panel_mut(id).unwrap().tab_mut().set_zoom(zoom);
        h.move_to(zoom_box);
        h.button(true);
        let mut seen = Vec::new();
        for dx in moves {
            h.move_to(h.pointer + Vec2::new(*dx, 0.0));
            seen.push(h.app.panel(id).unwrap().tab().zoom);
        }
        h.button(false);
        h.step(Vec::new());
        h.move_to(Pos2::new(r.center().x, r.center().y));
        seen
    };
    // Above 30 % and fast, as before: 1 % for 2 points, and what goes past
    // either end is not carried back.
    assert_eq!(scrub(&mut h, 50, &[30.0, 30.0]).last(), Some(&80));
    assert_eq!(scrub(&mut h, 50, &[-30.0, -30.0]).last(), Some(&20));
    assert_eq!(scrub(&mut h, 90, &[40.0, -20.0]), vec![100, 90]);
    assert_eq!(scrub(&mut h, 20, &[-60.0, 20.0]), vec![0, 10]);
    // Slowly (1 % a frame) up from 0 % and down from 30 %: it goes through
    // the 10 % steps.
    let up = scrub(&mut h, 0, &[2.0; 40]);
    assert!(up.windows(2).all(|w| w[0] <= w[1]), "{up:?}");
    assert!(up.contains(&10) && up.contains(&20) && *up.last().unwrap() >= 30, "{up:?}");
    let down = scrub(&mut h, 30, &[-2.0; 40]);
    assert!(down.windows(2).all(|w| w[0] >= w[1]), "{down:?}");
    assert!(down.contains(&20) && down.contains(&10) && *down.last().unwrap() == 0, "{down:?}");
    // Even more slowly (half a percent a frame).
    let slower = scrub(&mut h, 0, &[1.0; 80]);
    assert!(*slower.last().unwrap() >= 30, "{slower:?}");
    // A click (no drag) leaves it alone.
    assert_eq!(scrub(&mut h, 20, &[]), Vec::<u32>::new());
    assert_eq!(h.app.panel(id).unwrap().tab().zoom, 20);
}

#[test]
fn dragged_tab_leaves_its_strip_until_dropped() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    let a = h.dir.0.join("a");
    std::fs::create_dir_all(a.join("b")).unwrap();
    h.app.panel_mut(id).unwrap().tabs[1].navigate(a.clone());
    h.app.panel_mut(id).unwrap().tabs[2].navigate(a.join("b"));
    h.step(Vec::new());
    let before = tab_paths(&h, id);
    let from = h.tab_center(id, 0);
    let end = h.tab_center(id, 2) + Vec2::new(60.0, 0.0);
    h.move_to(from);
    h.button(true);
    for k in 1..=12 {
        let t = k as f32 / 12.0;
        let dragging = h.app.wins.tab_drag.is_some();
        h.move_to(from + (end - from) * t);
        if dragging {
            assert_eq!(h.app.strips[&id].2, 2, "only the other two tabs are shown");
        }
    }
    assert!(h.app.wins.tab_drag.is_some(), "still dragging");
    // After the last of the two shown: last of all.
    let (x, w, _) = h.app.strips[&id];
    h.move_to(Pos2::new(x + 2.0 * (w + 2.0) + 4.0, from.y));
    h.button(false);
    h.step(Vec::new());
    h.step(Vec::new());
    assert_eq!(tab_paths(&h, id), vec![before[1].clone(), before[2].clone(), before[0].clone()]);
    assert_eq!(h.app.strips[&id].2, 3, "all three shown again");
}

#[test]
fn drag_tab_to_bottom_edge_splits_vertically() {
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let id = h.app.panels[0].id;
    let from = h.tab_center(id, 1);
    let to = h.guide(id, crate::tab::TabZone::Bottom);
    h.drag(from, to);
    assert_eq!(h.layout(), vec![1, 1]);
    assert!(matches!(h.app.root, crate::layout::Node::Split { vertical: true, .. }));
}

#[test]
fn rubber_band_in_a_scrolled_list_selects_what_is_under_it() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_band_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..60 {
        std::fs::write(dir.join(format!("f{i:02}.txt")), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 60);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    // Scroll well down the list.
    h.move_to(Pos2::new(r.center().x, top + 100.0));
    for _ in 0..6 {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -120.0), modifiers: Modifiers::NONE }]);
    }
    // Until the wheel scrolling has settled (rows ignore presses meanwhile).
    for _ in 0..90 {
        h.step(Vec::new());
    }
    // What is under the pointer: click a row's name there.
    let y = top + 140.0;
    h.click(Pos2::new(r.left() + 120.0, y));
    let under: Vec<String> = h.app.panel(id).unwrap().tab().sel.set.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    assert_eq!(under.len(), 1, "one row clicked");
    // A band from the size column (outside the names) starting there, into
    // the name column (only there does it choose, by default).
    let x = r.right() - 40.0;
    h.drag(Pos2::new(x, y), Pos2::new(r.left() + 120.0, y + 3.0));
    let tab = h.app.panel(id).unwrap().tab();
    let mut names: Vec<String> = tab.sel.set.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, under, "the band picks the row under it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn wheel_scrolls_the_details_by_whole_rows_unless_smooth() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_wheel_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..80 {
        std::fs::write(dir.join(format!("f{i:02}.txt")), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 80);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let at = Pos2::new(r.left() + 120.0, top + 60.0);
    // Which row is at `at`: a click of its own, not one that makes a double
    // click with the last (which would open the file) or clicks the selected
    // item again (which would rename it).
    let selected = |h: &mut Harness| -> usize {
        let panel = h.app.panel_mut(id).unwrap();
        panel.pointer.last_click = None;
        panel.tab_mut().clear_selection();
        h.click(at);
        let tab = h.app.panel(id).unwrap().tab();
        assert_eq!(tab.sel.set.len(), 1, "one row clicked");
        let name = tab.sel.set.iter().next().unwrap().file_name().unwrap().to_string_lossy().into_owned();
        name[1..3].parse().unwrap()
    };
    let notch = |h: &mut Harness| {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, -1.0), modifiers: Modifiers::NONE }]);
    };
    let first = selected(&mut h);
    let lines = crate::platform::wheel_scroll_lines().unwrap_or(3) as usize;
    // At once, with no frames to settle: the rows move by whole rows.
    h.move_to(at);
    notch(&mut h);
    assert_eq!(selected(&mut h), first + lines, "one notch moves the lines Windows is set to");
    notch(&mut h);
    notch(&mut h);
    assert_eq!(selected(&mut h), first + 3 * lines, "three more");
    // Smooth: the same notch has not got there in its first frames.
    h.app.opts.smooth_scroll = true;
    let before = selected(&mut h);
    notch(&mut h);
    let mid = selected(&mut h);
    assert!(mid < before + lines, "smooth scrolling eases in: {before} -> {mid}");
    for _ in 0..90 {
        h.step(Vec::new());
    }
    assert!(selected(&mut h) > before, "and scrolls");
    // And no click opened a file (one opened goes into the recents).
    for _ in 0..10 {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert!(!h.app.state.recents.iter().any(|p| p.parent() == Some(dir.as_path())), "nothing opened: {:?}", h.app.state.recents);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rows_sorted_again_by_a_count_do_not_pull_back_what_the_wheel_scrolled() {
    use crate::tab::SortKey;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_count_wheel_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for k in 0..80usize {
        let d = dir.join(format!("d{k:02}"));
        std::fs::create_dir_all(&d).unwrap();
        for n in 0..(k * 7 % 23) {
            std::fs::write(d.join(format!("f{n}.txt")), b"x").unwrap();
        }
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 80);
    // Sorted by the files, most first (kept for the folder).
    {
        let t = h.app.panel_mut(id).unwrap().tab_mut();
        t.set_sort(SortKey::Files, false);
        t.remember_view();
    }
    let first = dir.join("d13");
    let start = std::time::Instant::now();
    while h.app.panel(id).unwrap().tab().rows.first().map(|r| &r.e.path) != Some(&first) && start.elapsed() < std::time::Duration::from_secs(10) {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    let names = |h: &Harness| h.app.panel(id).unwrap().tab().rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
    assert_eq!(names(&h)[0], "d13", "{:?}", names(&h));
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    // The row drawn highest in the listing (not the names in the path).
    let top_row = |h: &Harness| -> usize {
        let rows = names(h);
        h.shapes
            .iter()
            .filter_map(|c| match &c.shape {
                egui::Shape::Text(t) if t.pos.y >= top - 2.0 && t.pos.y >= c.clip_rect.top() - 2.0 => rows.iter().position(|n| n.as_str() == t.galley.text()),
                _ => None,
            })
            .min()
            .expect("rows drawn")
    };
    // Into the last folder and back: it is chosen again, in sight.
    let last = h.app.panel(id).unwrap().tab().rows.last().unwrap().e.path.clone();
    h.app.panel_mut(id).unwrap().tab_mut().navigate(last.clone());
    for _ in 0..20 {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.app.panel_mut(id).unwrap().tab_mut().go_back();
    h.wait_listed(id, 80);
    for _ in 0..5 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().cursor_path(), Some(last.clone()));
    let bottom = top_row(&h);
    assert!(bottom > 30, "scrolled down to it: {bottom}");
    // The wheel moves the rows up a little (the item chosen out of sight).
    h.move_to(Pos2::new(r.left() + 120.0, top + 60.0));
    for _ in 0..2 {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, 1.0), modifiers: Modifiers::NONE }]);
    }
    h.step(Vec::new());
    let scrolled = top_row(&h);
    assert!(scrolled < bottom, "the wheel scrolled: {bottom} -> {scrolled}");
    // Sorted again (the chosen folder goes to the top): left where it is.
    h.app.panel_mut(id).unwrap().tab_mut().set_sort(SortKey::Files, true);
    for _ in 0..10 {
        h.step(Vec::new());
    }
    assert_eq!(names(&h)[0], "d00");
    assert_eq!(top_row(&h), scrolled, "not pulled back to the chosen folder");
    // The same with smooth scrolling (the area scrolls itself, over frames).
    h.app.opts.smooth_scroll = true;
    h.app.panel_mut(id).unwrap().tab_mut().remember_view();
    let last = h.app.panel(id).unwrap().tab().rows.last().unwrap().e.path.clone();
    h.app.panel_mut(id).unwrap().tab_mut().navigate(last.clone());
    for _ in 0..20 {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    h.app.panel_mut(id).unwrap().tab_mut().go_back();
    h.wait_listed(id, 80);
    for _ in 0..5 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().cursor_path(), Some(last));
    let bottom = top_row(&h);
    h.move_to(Pos2::new(r.left() + 120.0, top + 60.0));
    for _ in 0..2 {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, 1.0), modifiers: Modifiers::NONE }]);
    }
    for _ in 0..30 {
        h.step(Vec::new());
    }
    let scrolled = top_row(&h);
    assert!(scrolled < bottom, "the wheel scrolled: {bottom} -> {scrolled}");
    h.app.panel_mut(id).unwrap().tab_mut().set_sort(SortKey::Files, false);
    for _ in 0..10 {
        h.step(Vec::new());
    }
    assert_eq!(names(&h)[0], "d13");
    assert_eq!(top_row(&h), scrolled, "not pulled back (smooth)");
    crate::views::clear();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_size_column_sorts_the_folders_by_their_sizes_once_sized() {
    use crate::tab::SortKey;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_size_sort_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    // Bytes below each folder ("mid" one folder down), and two files.
    for (name, bytes) in [("big", 9000usize), ("mid", 700), ("small", 20)] {
        let d = if name == "mid" { dir.join(name).join("in") } else { dir.join(name) };
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("f.bin"), vec![0u8; bytes]).unwrap();
    }
    std::fs::write(dir.join("a.txt"), vec![0u8; 300]).unwrap();
    std::fs::write(dir.join("b.txt"), vec![0u8; 30]).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 5);
    let names = |h: &Harness| h.app.panel(id).unwrap().tab().rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
    let until = |h: &mut Harness, want: &[&str]| {
        let start = std::time::Instant::now();
        while names(h) != want && start.elapsed() < std::time::Duration::from_secs(10) {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        names(h)
    };
    // Largest first: the folders as sized, the files by their sizes.
    h.app.panel_mut(id).unwrap().tab_mut().set_sort(SortKey::Size, false);
    assert_eq!(until(&mut h, &["big", "mid", "small", "a.txt", "b.txt"]), ["big", "mid", "small", "a.txt", "b.txt"]);
    h.app.panel_mut(id).unwrap().tab_mut().set_sort(SortKey::Size, true);
    assert_eq!(until(&mut h, &["small", "mid", "big", "b.txt", "a.txt"]), ["small", "mid", "big", "b.txt", "a.txt"]);
    // The folders not sized (the option off, as the options do): by name.
    h.app.opts.folder_sizes = false;
    h.app.stats.clear();
    assert_eq!(until(&mut h, &["big", "mid", "small", "b.txt", "a.txt"]), ["big", "mid", "small", "b.txt", "a.txt"]);
    for _ in 0..20 {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    assert_eq!(names(&h), ["big", "mid", "small", "b.txt", "a.txt"], "stays by name");
    h.app.opts.folder_sizes = true;
    h.app.stats.clear();
    assert_eq!(until(&mut h, &["small", "mid", "big", "b.txt", "a.txt"]), ["small", "mid", "big", "b.txt", "a.txt"]);
    crate::views::clear();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_operation_done_counts_again_only_the_folders_it_changed() {
    use crate::ops::OpKind;
    use crate::tab::SortKey;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_job_forgets_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let (list, from, other) = (dir.join("list"), dir.join("from"), dir.join("other"));
    let (a, b) = (list.join("a"), list.join("b"));
    for (d, files) in [(&a, 1), (&b, 2), (&from, 3), (&other, 1)] {
        std::fs::create_dir_all(d).unwrap();
        for n in 0..files {
            std::fs::write(d.join(format!("{}{n}.txt", d.file_name().unwrap().to_string_lossy())), b"12345").unwrap();
        }
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(list.clone());
    h.wait_listed(id, 2);
    {
        let t = h.app.panel_mut(id).unwrap().tab_mut();
        t.set_sort(SortKey::Files, false);
        t.remember_view();
    }
    let names = |h: &Harness| h.app.panel(id).unwrap().tab().rows.iter().map(|r| r.e.name.clone()).collect::<Vec<_>>();
    let sized = |h: &mut Harness, p: &std::path::Path| h.app.stats.get(p, true).filter(|s| !s.sizing).and_then(|s| s.size);
    assert!(step_for(&mut h, 10.0, |h| names(h) == ["b", "a"]), "{:?}", names(&h));
    for p in [&other, &a, &list, &from] {
        let start = std::time::Instant::now();
        while sized(&mut h, p).is_none() && start.elapsed() < std::time::Duration::from_secs(10) {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }
    assert_eq!([sized(&mut h, &other), sized(&mut h, &a), sized(&mut h, &list), sized(&mut h, &from)], [Some(5), Some(5), Some(15), Some(15)]);
    // Two files copied into "a": "a" and those above are counted again.
    let run = |h: &mut Harness, kind: OpKind, sources: Vec<PathBuf>, dest: &std::path::Path| {
        h.app.start_job(kind, sources, Some(dest.to_path_buf()));
        assert!(step_for(h, 10.0, |h| h.app.jobs.is_empty()), "the job ends");
    };
    run(&mut h, OpKind::Copy, vec![from.join("from0.txt"), from.join("from1.txt")], &a);
    assert_eq!(h.app.stats.known(&other), Some((0, 1)), "elsewhere: kept");
    assert_eq!(h.app.stats.get(&other, true).map(|s| (s.size, s.sizing)), Some((Some(5), false)), "not walked again");
    assert_eq!(h.app.stats.known(&from), Some((0, 3)), "copied from: kept");
    assert_eq!(h.app.stats.get(&from, true).map(|s| (s.size, s.sizing)), Some((Some(15), false)), "copied from: not walked again");
    assert_eq!(h.app.stats.known(&a), None, "the folder copied into: counted again");
    assert!(step_for(&mut h, 10.0, |h| names(h) == ["a", "b"]), "sorted by the counts now: {:?}", names(&h));
    assert_eq!(h.app.stats.known(&a), Some((0, 3)));
    for (p, want) in [(&a, 15), (&list, 25)] {
        let start = std::time::Instant::now();
        while sized(&mut h, p) != Some(want) && start.elapsed() < std::time::Duration::from_secs(10) {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        assert_eq!(sized(&mut h, p), Some(want), "{}", p.display());
    }
    // Moved within the drive (renamed, never busy): where it was and where
    // it went are counted again, the rest is kept.
    let start = std::time::Instant::now();
    while (sized(&mut h, &from).is_none() || h.app.stats.known(&from).is_none()) && start.elapsed() < std::time::Duration::from_secs(10) {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    assert_eq!((h.app.stats.known(&from), sized(&mut h, &from)), (Some((0, 3)), Some(15)));
    run(&mut h, OpKind::Move, vec![from.join("from2.txt")], &b);
    assert_eq!(h.app.stats.known(&other), Some((0, 1)), "elsewhere: kept");
    assert_eq!(h.app.stats.get(&other, true).map(|s| (s.size, s.sizing)), Some((Some(5), false)), "not walked again");
    assert_eq!((h.app.stats.known(&from), h.app.stats.known(&b)), (None, None), "where it was and where it went");
    assert!(step_for(&mut h, 10.0, |h| h.app.stats.known(&b) == Some((0, 3))));
    assert_eq!(names(&h), ["a", "b"]);
    let start = std::time::Instant::now();
    while (sized(&mut h, &from), sized(&mut h, &b)) != (Some(10), Some(15)) && start.elapsed() < std::time::Duration::from_secs(10) {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    assert_eq!((sized(&mut h, &from), sized(&mut h, &b)), (Some(10), Some(15)));
    assert_eq!(h.app.stats.known(&from), Some((0, 2)));
    crate::views::clear();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn rubber_band_from_a_gap_between_icons_selects_and_does_not_scroll() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_band_icons_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..120 {
        std::fs::write(dir.join(format!("f{i:03}.txt")), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    {
        let t = h.app.panel_mut(id).unwrap().tab_mut();
        t.navigate(dir.clone());
        t.view = crate::settings::ViewMode::MediumIcons;
        t.zoom = 30;
    }
    h.wait_listed(id, 120);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H;
    h.move_to(Pos2::new(r.center().x, top + 150.0));
    for _ in 0..4 {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -120.0), modifiers: Modifiers::NONE }]);
    }
    for _ in 0..90 {
        h.step(Vec::new());
    }
    // The second icon of a row: what a click there selects.
    let tile_w = 84.0;
    let left = r.left() + 8.0;
    let y = top + 6.0 + 150.0;
    h.click(Pos2::new(left + tile_w * 1.5, y));
    let under: Vec<std::path::PathBuf> = h.app.panel(id).unwrap().tab().sel.set.iter().cloned().collect();
    assert_eq!(under.len(), 1, "one icon clicked");
    // From the gap left of it, over it and the next one.
    h.drag(Pos2::new(left + tile_w - 3.0, y), Pos2::new(left + tile_w * 2.5, y + 3.0));
    let tab = h.app.panel(id).unwrap().tab();
    assert!(tab.sel.set.contains(&under[0]), "the icon under the band is selected: {:?} vs {:?}", tab.sel.set, under);
    assert_eq!(tab.sel.set.len(), 2, "the two icons under the band: {:?}", tab.sel.set);
    // And clicking the same place again still hits the same icon (no scroll).
    h.click(Pos2::new(left + tile_w * 1.5, y));
    let again: Vec<std::path::PathBuf> = h.app.panel(id).unwrap().tab().sel.set.iter().cloned().collect();
    assert_eq!(again, under, "the list did not scroll");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_outlined_item_alone_is_not_a_target() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_outline_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..3 {
        std::fs::write(dir.join(format!("f{i}.txt")), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    // A row clicked is selected and outlined; the empty part clears the
    // selection and leaves the outline.
    h.click(Pos2::new(r.left() + 120.0, top + 10.0));
    assert_eq!(h.app.tab().targets().len(), 1, "the clicked row");
    // Not so soon that the two clicks make a double click (which goes up).
    for _ in 0..60 {
        h.step(Vec::new());
    }
    h.click(Pos2::new(r.left() + 120.0, top + 300.0));
    let tab = h.app.tab();
    assert!(tab.sel.set.is_empty(), "nothing selected");
    assert!(tab.cursor().is_some(), "the outline stays");
    assert!(tab.targets().is_empty(), "the outlined item is no target");
    // Commands that work on items do nothing.
    h.app.exec(Cmd::Rename);
    h.app.exec(Cmd::Delete);
    h.app.exec(Cmd::Copy);
    assert!(h.app.tab().renaming.is_none(), "no rename");
    assert!(h.app.overlay.confirm.is_none(), "no delete");
    assert!(h.app.clipboard.is_none(), "nothing copied");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_saved_session_stays_in_the_state_while_running() {
    let _guard = crate::test_lock();
    crate::settings::forget_app_config();
    crate::i18n::init(None);
    let home = TestDir::new();
    let dir = home.0.clone();
    let tab = crate::settings::SavedTab { path: dir.clone(), view: crate::settings::ViewMode::Details, zoom: 0, locked: true };
    let saved = crate::settings::SavedNode::Panel { tabs: vec![tab], active: 0 };
    let state = State { session: Some(saved), ..Default::default() };
    let app = App::with_context(egui::Context::default(), 0, Options::default(), state, None);
    assert_eq!(app.tab().path, dir, "the session was restored");
    assert!(app.tab().locked, "the lock was restored");
    // Saved again before this one exits (bookmarks, options), the state
    // must still hold a session for FileR started meanwhile.
    assert!(app.state.session.is_some(), "the session is kept in the state");
}

#[test]
fn a_double_click_is_told_by_its_presses_as_in_windows() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_dblpress_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row = Pos2::new(r.left() + 60.0, top + h.app.row_h(16.0) * 0.5);
    let limit = crate::platform::double_click_time();
    let pause = |h: &mut Harness, secs: f64| {
        for _ in 0..(secs * 60.0).ceil() as usize {
            h.step(Vec::new());
        }
    };
    // Two quick presses far apart on the same item: no double click.
    h.move_to(row);
    h.button(true);
    h.button(false);
    h.move_to(Pos2::new(row.x + 40.0, row.y));
    h.button(true);
    h.button(false);
    h.app.panel_mut(id).unwrap().pointer.pending_rename = None;
    pause(&mut h, limit + 0.1);
    let tab = h.app.panel(id).unwrap().tab();
    assert_eq!(tab.path, dir, "presses far apart are no double click");
    assert!(tab.renaming.is_none());
    // Two quick presses, the second held: the releases are further apart
    // than the double-click time, the presses are not.
    h.move_to(row);
    h.button(true);
    h.button(false);
    h.button(true);
    pause(&mut h, (limit + 0.05).min(0.7));
    h.button(false);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir.join("a"), "a double click opens");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn quick_clicks_on_two_items_do_not_open_the_second() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_dblclick_{}", std::process::id()));
    for name in ["a", "b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let first = Pos2::new(r.left() + 120.0, top + row_h * 0.5);
    let second = Pos2::new(r.left() + 120.0, top + row_h * 1.5);
    // One click each, quickly (egui alone would call it a double click).
    h.move_to(first);
    h.button(true);
    h.button(false);
    h.move_to(second);
    h.button(true);
    h.button(false);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let tab = h.app.panel(id).unwrap().tab();
    assert_eq!(tab.path, dir, "nothing opened");
    assert_eq!(tab.sel.set.len(), 1, "the second item is selected");
    // Two clicks on the same item open it.
    h.move_to(Pos2::new(second.x, second.y + 1.0));
    h.button(true);
    h.button(false);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir.join("b"), "double click opens");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_slow_second_click_on_the_selected_item_starts_renaming() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_slowclick_{}", std::process::id()));
    for name in ["a", "b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let first = Pos2::new(r.left() + 120.0, top + row_h * 0.5);
    let second = Pos2::new(r.left() + 120.0, top + row_h * 1.5);
    let wait = |h: &mut Harness| {
        for _ in 0..60 {
            h.step(Vec::new());
        }
    };
    // Selected by a click, clicked again after a while: renaming starts
    // once the double-click time has passed.
    h.click(first);
    wait(&mut h);
    h.click(first);
    assert!(h.app.tab().renaming.is_none(), "not at once");
    wait(&mut h);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.path.clone()), Some(dir.join("a")), "renaming the clicked item");
    h.app.tab_mut().renaming = None;
    // Outside the name column (as in Explorer): no renaming, and the
    // click is one on the empty part.
    let other_column = Pos2::new(r.right() - 40.0, first.y);
    wait(&mut h);
    h.click(other_column);
    wait(&mut h);
    assert!(h.app.tab().renaming.is_none(), "a click outside the name column does not rename");
    assert!(h.app.tab().targets().is_empty(), "and clears the selection");
    // The first click on an item that was not selected only selects it.
    h.click(second);
    wait(&mut h);
    assert!(h.app.tab().renaming.is_none(), "a first click does not rename");
    // A slow click followed by a click elsewhere: no renaming.
    h.click(second);
    h.click(first);
    wait(&mut h);
    assert!(h.app.tab().renaming.is_none(), "another click cancels it");
    // A double click on the selected item opens it instead.
    wait(&mut h);
    h.move_to(first);
    h.button(true);
    h.button(false);
    h.button(true);
    h.button(false);
    wait(&mut h);
    let tab = h.app.panel(id).unwrap().tab();
    assert_eq!(tab.path, dir.join("a"), "double click opens");
    assert!(tab.renaming.is_none(), "and does not rename");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Renaming by a slow click starts on the frame asked for once the
/// double-click time has passed, not a frame's time before (egui takes
/// `predicted_dt` off the delay asked for): drawn before, it asked for the
/// next at once, again and again until then (#547).
#[test]
fn a_slow_click_asks_for_one_frame_as_its_renaming_starts() {
    use std::time::Duration;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_slowclick_frame_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let first = Pos2::new(r.left() + 120.0, top + h.app.row_h(16.0) * 0.5);
    h.click(first);
    for _ in 0..60 {
        h.step(Vec::new());
    }
    h.move_to(first);
    h.button(true);
    h.button(false);
    let clicked = h.time;
    // Frames of the windows drawn as eframe draws them: each as the one
    // before asked for it (asked for at once, a few milliseconds later,
    // once that is drawn).
    let frame = |h: &mut Harness, time: f64| {
        h.time = time;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(time), ..Default::default() };
        let app = &mut h.app;
        h.ctx.run(raw, |ctx| app.frame_with_windows(ctx)).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    let mut t = clicked + 1.0 / 60.0;
    let mut early = Vec::new();
    let mut started = None;
    for _ in 0..300 {
        let wait = frame(&mut h, t);
        if h.app.tab().renaming.is_some() {
            started = Some(t - clicked);
            break;
        }
        assert!(wait < Duration::from_secs(5), "no frame asked for the renaming to start: {wait:?}");
        // The frames the click itself asks for (at once) aside.
        if t - clicked > 0.1 && wait < Duration::from_millis(20) {
            early.push((t - clicked, wait));
        }
        t += wait.as_secs_f64().max(0.002);
    }
    let due = crate::platform::double_click_time();
    let started = started.expect("renaming started");
    // A frame asked for at once is drawn twice: one asked for by what works
    // in the background (the places of the sidebar answering late) is let
    // be, not frame after frame before it is time.
    assert!(early.len() <= 2, "frames drawn before it was time asked for the next at once: {early:?}");
    assert!(started >= due && started <= due + crate::repaint::FRAME_LATE.as_secs_f64() + 1.0 / 60.0, "renaming started {started:.3} s after the click, the double-click time being {due:.3} s");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Renaming started by a slow click, in a frame no input asked for (the
/// pointer still), after the row was drawn: the frame asks for the next at
/// once, and the field is drawn in it, not when the pointer moves (#552).
#[test]
fn the_rename_field_is_drawn_in_the_frame_after_a_slow_click_starts_renaming() {
    use std::time::Duration;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_slowclick_field_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row = Rect::from_min_size(Pos2::new(r.left(), top), Vec2::new(r.width(), h.app.row_h(16.0)));
    let first = Pos2::new(r.left() + 120.0, row.center().y);
    h.click(first);
    for _ in 0..60 {
        h.step(Vec::new());
    }
    h.move_to(first);
    h.button(true);
    h.button(false);
    let field = egui::Id::new(("rename", h.app.tab().id));
    // Frames of the windows drawn as eframe draws them, with no input: the
    // frame asked for next, and where the field was seen on the row (read
    // in the frame: after it, egui reads the one before first). The field
    // is drawn unseen, with the keys, while its item is not (see
    // `rename_field`).
    let frame = |h: &mut Harness, time: f64| {
        h.time = time;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(time), ..Default::default() };
        let app = &mut h.app;
        let mut seen = None;
        let out = h.ctx.run(raw, |ctx| {
            app.frame_with_windows(ctx);
            seen = ctx.read_response(field).map(|resp| resp.interact_rect).filter(|f| f.is_positive() && row.intersects(*f));
        });
        (out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, seen)
    };
    let mut t = h.time + 1.0 / 60.0;
    let (mut wait, mut seen) = (Duration::MAX, None);
    for _ in 0..300 {
        (wait, seen) = frame(&mut h, t);
        if h.app.tab().renaming.is_some() {
            break;
        }
        t += wait.as_secs_f64().max(0.002);
    }
    assert!(h.app.tab().renaming.is_some(), "renaming started");
    assert_eq!(seen, None, "the row was drawn before renaming started: the field is not seen in that frame");
    assert_eq!(wait, Duration::ZERO, "the frame renaming starts in asks for the next at once");
    let (_, seen) = frame(&mut h, t + 0.002);
    assert!(seen.is_some(), "the field is drawn on the row in the next frame (the row {row:?})");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "and has the keys");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn arrows_as_a_slow_click_rename_starts_do_not_move_to_another_item() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_slowclick_arrow_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let second = Pos2::new(r.left() + 120.0, top + row_h * 1.5);
    for key in [egui::Key::ArrowDown, egui::Key::ArrowUp] {
        h.click(second);
        for _ in 0..60 {
            h.step(Vec::new());
        }
        h.click(second);
        for _ in 0..120 {
            if h.app.tab().renaming.is_some() {
                break;
            }
            h.step(Vec::new());
        }
        assert!(h.app.tab().renaming.is_some(), "{key:?}: renaming started");
        // The key comes in the frame right after renaming started.
        h.key(key, Modifiers::NONE);
        let tab = h.app.panel(id).unwrap().tab();
        assert_eq!(tab.renaming.as_ref().map(|r| r.path.clone()), Some(dir.join("b")), "{key:?}: still renaming the clicked item");
        assert_eq!(tab.cursor(), Some(1), "{key:?}: the cursor stays");
        assert_eq!(tab.targets(), vec![dir.join("b")], "{key:?}: the selection stays");
        let field = egui::Id::new(("rename", tab.id));
        assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "{key:?}: the field has the keys");
        h.app.tab_mut().renaming = None;
        for _ in 0..3 {
            h.step(Vec::new());
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn only_the_checkbox_and_name_columns_choose_items() {
    let mut h = Harness::new();
    let dir = h.dir.0.join("pick");
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    assert!(h.app.opts.show_selection_boxes && h.app.opts.double_click_parent, "the defaults");
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let y = |k: f32| top + row_h * (k + 0.5);
    let check_x = r.left() + 20.0;
    let name_x = r.left() + 120.0;
    let other_x = r.right() - 40.0;
    let wait = |h: &mut Harness| {
        for _ in 0..60 {
            h.step(Vec::new());
        }
    };
    // The checkbox column adds to the selection as Ctrl does, and takes
    // away again.
    h.click(Pos2::new(name_x, y(0.0)));
    wait(&mut h);
    h.click(Pos2::new(check_x, y(1.0)));
    wait(&mut h);
    assert_eq!(h.app.tab().sel.set.len(), 2, "both chosen");
    h.click(Pos2::new(check_x, y(0.0)));
    wait(&mut h);
    assert_eq!(h.app.tab().targets(), vec![dir.join("b")], "the first taken away");
    // Another column is the empty part: a click clears the selection...
    h.click(Pos2::new(other_x, y(1.0)));
    wait(&mut h);
    assert!(h.app.tab().sel.set.is_empty(), "nothing chosen");
    // ...and a double click there goes up instead of opening the item.
    h.move_to(Pos2::new(other_x, y(0.0)));
    h.button(true);
    h.button(false);
    h.button(true);
    h.button(false);
    wait(&mut h);
    assert_eq!(h.app.panel(id).unwrap().tab().path.as_path(), dir.parent().unwrap(), "up");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_click_between_two_rows_chooses_the_nearer_one() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_row_gap_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let gap = h.ctx.style().spacing.item_spacing.y;
    assert!(gap > 1.0, "the rows are apart");
    let pitch = row_h + gap;
    let name_x = r.left() + 120.0;
    let wait = |h: &mut Harness| {
        for _ in 0..60 {
            h.step(Vec::new());
        }
    };
    // Just below the second row: still the second.
    h.click(Pos2::new(name_x, top + pitch + row_h + gap * 0.25));
    wait(&mut h);
    assert_eq!(h.app.tab().targets(), vec![dir.join("b")], "the upper row");
    // Just above the third row: the third.
    h.click(Pos2::new(name_x, top + 2.0 * pitch - gap * 0.25));
    wait(&mut h);
    assert_eq!(h.app.tab().targets(), vec![dir.join("c")], "the lower row");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_double_click_in_the_gap_below_a_folder_opens_it() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_gap_open_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let gap = h.ctx.style().spacing.item_spacing.y;
    // Both presses just below the first row, in the gap.
    h.move_to(Pos2::new(r.left() + 120.0, top + row_h + gap * 0.25));
    h.button(true);
    h.button(false);
    h.button(true);
    h.button(false);
    for _ in 0..30 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir.join("a"), "into the folder");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A folder with the folders `dest` and `other`, and `to dest.lnk` leading
/// to `dest`, listed in the first panel (removed when dropped).
struct LinkDirs {
    dir: PathBuf,
    lnk: PathBuf,
    panel: u64,
}

impl LinkDirs {
    fn new(h: &mut Harness, name: &str) -> Self {
        crate::shell::com_init();
        let dir = std::env::temp_dir().join(format!("filer_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["dest", "other"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        let lnk = dir.join("to dest.lnk");
        crate::shell::create_shortcut(&dir.join("dest"), &lnk).unwrap();
        let panel = h.app.panels[0].id;
        h.app.panel_mut(panel).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(panel, 3);
        Self { dir, lnk, panel }
    }

    /// Holds the reading of the shortcut (as a share that does not answer)
    /// until `release`.
    fn hold(&self) {
        crate::fsutil::HELD_PATHS.lock().unwrap().push(self.lnk.clone());
    }

    fn release(&self) {
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| *p != self.lnk);
    }

    fn shows(&self, h: &Harness, sub: &str) -> bool {
        let path = &h.app.panel(self.panel).unwrap().tab().path;
        std::fs::canonicalize(path).ok() == std::fs::canonicalize(self.dir.join(sub)).ok()
    }

    /// Steps the frames for `secs` seconds, as the app repaints (about 60 a
    /// second), the shortcut's reading done meanwhile.
    fn wait(h: &mut Harness, secs: f64) {
        let start = std::time::Instant::now();
        while start.elapsed().as_secs_f64() < secs {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }
}

impl Drop for LinkDirs {
    fn drop(&mut self) {
        self.release();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_shortcut_to_a_folder_is_read_off_the_ui_thread_and_then_opened() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_open");
    d.hold();
    // Let go of from another thread: read on this one, the open would
    // wait for it.
    let lnk = d.lnk.clone();
    let release = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_secs(1));
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| *p != lnk);
    });
    let start = std::time::Instant::now();
    h.app.open_file(&d.lnk);
    h.step(Vec::new());
    assert!(start.elapsed() < std::time::Duration::from_millis(500), "the window waited {:?}", start.elapsed());
    assert!(d.shows(&h, ""), "not opened before it is read");
    release.join().unwrap();
    let start = std::time::Instant::now();
    while !d.shows(&h, "dest") && start.elapsed() < std::time::Duration::from_secs(5) {
        LinkDirs::wait(&mut h, 0.02);
    }
    assert!(d.shows(&h, "dest"), "into the folder it leads to");
    assert_eq!(h.app.panel(d.panel).unwrap().tabs.len(), 1, "in the same tab");
}

#[test]
fn a_shortcut_read_after_another_open_does_not_open() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_stale_open");
    d.hold();
    h.app.open_file(&d.lnk);
    h.step(Vec::new());
    // Another item opened meanwhile: a file (the tab stays), then the
    // shortcut's answer comes.
    h.app.open_file(&d.dir.join("other"));
    h.step(Vec::new());
    d.release();
    LinkDirs::wait(&mut h, 0.5);
    assert!(d.shows(&h, ""), "the earlier shortcut does not open");
    // A folder opened meanwhile.
    d.hold();
    h.app.open_file(&d.lnk);
    h.step(Vec::new());
    h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(d.dir.join("other"));
    h.step(Vec::new());
    d.release();
    LinkDirs::wait(&mut h, 0.5);
    assert!(d.shows(&h, "other"), "the tab stays where it went");
}

#[test]
fn a_shortcut_read_after_its_tab_closed_does_not_open() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_stale_tab");
    d.hold();
    h.app.open_file(&d.lnk);
    h.step(Vec::new());
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    h.app.close_tab(d.panel, 0);
    h.step(Vec::new());
    let left: Vec<PathBuf> = h.app.panel(d.panel).unwrap().tabs.iter().map(|t| t.path.clone()).collect();
    d.release();
    LinkDirs::wait(&mut h, 0.5);
    let now: Vec<PathBuf> = h.app.panel(d.panel).unwrap().tabs.iter().map(|t| t.path.clone()).collect();
    assert_eq!(now, left, "the tab left is not moved, nor one opened");
}

#[test]
fn a_shortcut_opened_in_another_window_opens_there() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_window");
    let tab = crate::tab::Tab::new(&h.ctx, d.dir.clone(), crate::settings::ViewMode::Details);
    let vid = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let k = h.app.wins.list.iter().position(|w| w.vid == vid).unwrap();
    let panel = h.app.wins.list[k].st.active_panel;
    let shows = |h: &Harness, sub: &str| {
        let path = &h.app.panel(panel).unwrap().tab().path;
        std::fs::canonicalize(path).ok() == std::fs::canonicalize(d.dir.join(sub)).ok()
    };
    // Opened while that window is drawn, read while the main one is.
    h.app.activate(k);
    h.app.open_file(&d.lnk);
    h.app.activate(0);
    let start = std::time::Instant::now();
    while !shows(&h, "dest") && start.elapsed() < std::time::Duration::from_secs(5) {
        LinkDirs::wait(&mut h, 0.02);
    }
    assert!(shows(&h, "dest"), "into the folder, in that window");
    assert!(d.shows(&h, ""), "the main window stays");
}

#[test]
fn a_shortcut_read_after_its_window_closed_does_not_open() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_window_closed");
    let tab = crate::tab::Tab::new(&h.ctx, d.dir.clone(), crate::settings::ViewMode::Details);
    let vid = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let k = h.app.wins.list.iter().position(|w| w.vid == vid).unwrap();
    d.hold();
    h.app.activate(k);
    h.app.open_file(&d.lnk);
    h.app.activate(0);
    h.step(Vec::new());
    // Closing (removed at its next frame), the shortcut read meanwhile.
    h.app.wins.list[k].closing = true;
    let panel = h.app.wins.list[k].st.active_panel;
    let tabs = |h: &Harness| h.app.panels.iter().map(|p| (p.id, p.tabs.iter().map(|t| t.path.clone()).collect::<Vec<_>>())).collect::<Vec<_>>();
    let left = tabs(&h);
    d.release();
    LinkDirs::wait(&mut h, 0.5);
    assert_eq!(tabs(&h), left, "nothing moved, nor opened in another window");
    // Then gone.
    h.time += 1.0 / 60.0;
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
    let app = &mut h.app;
    let _ = h.ctx.run(raw, |ctx| {
        app.frame(ctx);
        app.show_windows(ctx);
    });
    assert!(h.app.wins.list.iter().all(|w| w.vid != vid) && h.app.panel(panel).is_none(), "the window is gone");
}

/// Paths asked about as on a share that does not answer (see
/// `fsutil::HELD_PATHS`) until let go of, from another thread after
/// `HELD_FOR` (asked on the UI thread, the window would wait that long), or
/// once dropped.
struct Held(Vec<PathBuf>);

const HELD_FOR: std::time::Duration = std::time::Duration::from_secs(1);

impl Held {
    fn new(paths: &[&std::path::Path]) -> Self {
        let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
        crate::fsutil::HELD_PATHS.lock().unwrap().extend(paths.iter().cloned());
        let gone = paths.clone();
        std::thread::spawn(move || {
            std::thread::sleep(HELD_FOR);
            crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| !gone.contains(p));
        });
        Self(paths)
    }

    fn released(&self) -> bool {
        !crate::fsutil::HELD_PATHS.lock().unwrap().iter().any(|p| self.0.contains(p))
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| !self.0.contains(p));
    }
}

/// Runs `f` (a frame stepped after it), failing the test if the window
/// waited for what it asked.
fn without_waiting(h: &mut Harness, what: &str, f: impl FnOnce(&mut Harness)) {
    let start = std::time::Instant::now();
    f(h);
    h.step(Vec::new());
    assert!(start.elapsed() < std::time::Duration::from_millis(500), "{what}: the window waited {:?}", start.elapsed());
}

/// A folder with the folders `dest` and `other` and the file `a.txt`,
/// listed in the first panel (removed when dropped).
struct HeldDirs {
    dir: PathBuf,
    panel: u64,
}

impl HeldDirs {
    fn new(h: &mut Harness, name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("filer_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for sub in ["dest", "other"] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
        }
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        let panel = h.app.panels[0].id;
        h.app.panel_mut(panel).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(panel, 3);
        Self { dir, panel }
    }

    fn shows(&self, h: &Harness) -> PathBuf {
        h.app.panel(self.panel).unwrap().tab().path.clone()
    }
}

impl Drop for HeldDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn a_drop_into_a_folder_on_a_share_that_does_not_answer_is_done_once_it_does() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_drop");
    let dest = d.dir.join("dest");
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "moved", |h| h.app.drop_paths(vec![d.dir.join("a.txt")], dest.clone(), Modifiers::NONE));
    assert!(d.dir.join("a.txt").exists(), "not moved before the folder answers");
    assert!(step_for(&mut h, 5.0, |_| held.released() && dest.join("a.txt").exists()), "moved once it answers");
    // A shortcut made there (Alt): made off the UI thread too.
    std::fs::write(d.dir.join("b.txt"), "b").unwrap();
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "linked", |h| h.app.drop_paths(vec![d.dir.join("b.txt")], dest.clone(), Modifiers::ALT));
    let links = |dest: &std::path::Path| std::fs::read_dir(dest).unwrap().flatten().filter(|e| e.path().extension().is_some_and(|x| x == "lnk")).count();
    assert!(step_for(&mut h, 5.0, |_| held.released() && links(&dest) == 1), "the shortcut is made once it answers");
    assert!(d.dir.join("b.txt").exists());
}

#[test]
fn a_rename_on_a_share_that_does_not_answer_is_done_once_it_does() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_rename");
    let (a, b) = (d.dir.join("a.txt"), d.dir.join("b.txt"));
    let held = Held::new(&[&a]);
    without_waiting(&mut h, "renamed", |h| h.app.acts.push(crate::app::Act::Rename(d.panel, a.clone(), "b.txt".into())));
    assert!(a.exists(), "not renamed before it answers");
    assert!(step_for(&mut h, 5.0, |_| held.released() && b.exists() && !a.exists()), "renamed once it answers");
    let cursor = |h: &Harness| h.app.panel(d.panel).unwrap().tab().cursor_path();
    assert!(step_for(&mut h, 5.0, |h| cursor(h).as_ref() == Some(&b)), "the item renamed is chosen: {:?}", cursor(&h));
    // A name taken: told, once it answers.
    std::fs::write(&a, "a").unwrap();
    let held = Held::new(&[&a]);
    without_waiting(&mut h, "a name taken", |h| h.app.acts.push(crate::app::Act::Rename(d.panel, a.clone(), "b.txt".into())));
    let told = |h: &Harness| h.app.overlay.toast.as_ref().is_some_and(|t| t.1);
    assert!(step_for(&mut h, 5.0, |h| held.released() && told(h)), "told once it answers");
    assert!(a.exists() && b.exists());
}

#[test]
fn a_closed_tab_on_a_share_that_does_not_answer_opens_again_once_it_does() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_reopen");
    let ctx = h.ctx.clone();
    let (dest, other) = (d.dir.join("dest"), d.dir.join("other"));
    let open = |p: &std::path::Path| crate::tab::Tab::new(&ctx, p.to_path_buf(), crate::settings::ViewMode::Details);
    h.app.panel_mut(d.panel).unwrap().tabs = vec![open(&d.dir), open(&dest), open(&other)];
    h.app.panel_mut(d.panel).unwrap().active = 1;
    h.step(Vec::new());
    h.app.closed_tabs.clear();
    h.app.exec(Cmd::CloseTab);
    h.app.panel_mut(d.panel).unwrap().active = 1;
    h.app.exec(Cmd::CloseTab);
    assert_eq!(tab_paths(&h, d.panel), std::slice::from_ref(&d.dir));
    // Ctrl+Shift+T: the tab closed last ("other") is asked about first;
    // gone once it answers, the one before it opens.
    let held = Held::new(&[&other]);
    std::fs::remove_dir(&other).unwrap();
    without_waiting(&mut h, "Ctrl+Shift+T", |h| h.app.exec(Cmd::ReopenClosedTab));
    assert_eq!(tab_paths(&h, d.panel), std::slice::from_ref(&d.dir), "not opened before it answers");
    assert!(step_for(&mut h, 5.0, |h| held.released() && tab_paths(h, d.panel).len() == 2));
    assert_eq!(tab_paths(&h, d.panel), [d.dir.clone(), dest.clone()], "the folder gone is passed");
    assert!(h.app.closed_tabs.is_empty());
    // From the menu of the closed tabs.
    h.app.exec(Cmd::CloseTab);
    assert_eq!(h.app.closed_tabs.len(), 1);
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "the menu", |h| h.app.reopen_closed_at(0));
    assert!(step_for(&mut h, 5.0, |h| held.released() && tab_paths(h, d.panel).len() == 2), "opened once it answers");
    assert!(h.app.closed_tabs.is_empty());
}

#[test]
fn a_closed_window_on_a_share_that_does_not_answer_opens_again_once_it_does() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_reopen_win");
    let ctx = h.ctx.clone();
    let (dest, other) = (d.dir.join("dest"), d.dir.join("other"));
    let open = |p: &std::path::Path| crate::tab::Tab::new(&ctx, p.to_path_buf(), crate::settings::ViewMode::Details);
    let vid = h.app.new_window(open(&dest), crate::wins::Place::at([40, 40]));
    let panel = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(panel).unwrap().tabs.push(open(&other));
    h.app.closed_tabs.clear();
    h.app.close_window(&ctx, vid, false);
    assert_eq!((h.app.wins.list.len(), h.app.closed_tabs.len()), (1, 1));
    let held = Held::new(&[&dest, &other]);
    std::fs::remove_dir(&other).unwrap();
    without_waiting(&mut h, "Ctrl+Shift+T", |h| h.app.exec(Cmd::ReopenClosedTab));
    assert_eq!(h.app.wins.list.len(), 1, "not opened before it answers");
    assert!(step_for(&mut h, 5.0, |h| held.released() && h.app.wins.list.len() == 2), "opened once it answers");
    let panel = h.app.wins.list[1].st.active_panel;
    assert_eq!(tab_paths(&h, panel), std::slice::from_ref(&dest), "with the tabs whose folders are there");
}

#[test]
fn a_bookmark_on_a_share_that_does_not_answer_opens_once_it_does_if_nothing_else_did() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_bookmark");
    let dest = d.dir.join("dest");
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "opened", |h| h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false)));
    assert_eq!(d.shows(&h), d.dir, "not opened before it answers");
    assert!(step_for(&mut h, 5.0, |h| held.released() && d.shows(h) == dest), "opened once it answers");
    // In a new tab.
    h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(d.dir.clone());
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "in a new tab", |h| h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), true)));
    assert!(step_for(&mut h, 5.0, |h| held.released() && tab_paths(h, d.panel).len() == 2));
    assert_eq!(tab_paths(&h, d.panel), [d.dir.clone(), dest.clone()]);
    // Gone to another folder meanwhile: it stays there.
    h.app.panel_mut(d.panel).unwrap().tabs.truncate(1);
    h.app.panel_mut(d.panel).unwrap().active = 0;
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "left", |h| h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false)));
    h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(d.dir.join("other"));
    assert!(step_for(&mut h, 5.0, |_| held.released()));
    LinkDirs::wait(&mut h, 0.3);
    assert_eq!(d.shows(&h), d.dir.join("other"), "the tab stays where it went");
    // Bookmarked: whether it is there is the background's to say (see
    // `probe`), not asked by the window.
    h.app.bm_tree_mut().clear();
    let _held = Held::new(&[&dest]);
    without_waiting(&mut h, "bookmarked", |h| h.app.bookmark_op(BmOp::AddPaths(vec![dest.clone()], None, crate::bookmarks::Place::After)));
    assert_eq!(crate::bookmarks::flatten(h.app.bm_tree()), std::slice::from_ref(&dest));
    h.app.bm_tree_mut().clear();
}

#[test]
fn a_recent_folder_or_one_gone_to_on_a_share_that_does_not_answer_opens_once_it_does() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "held_recent");
    let dest = d.dir.join("dest");
    // A recent item.
    h.app.state.recents = vec![dest.clone()];
    h.app.open_popup(Popup::Recents { pos: Pos2::new(100.0, 100.0), sel: 0 });
    h.step(Vec::new());
    let held = Held::new(&[&dest]);
    without_waiting(&mut h, "a recent item", |h| h.key(egui::Key::Enter, Modifiers::NONE));
    assert!(h.app.overlay.popup.is_none(), "the menu closes");
    assert_eq!(d.shows(&h), d.dir, "not opened before it answers");
    assert!(step_for(&mut h, 5.0, |h| held.released() && d.shows(h) == dest), "opened once it answers");
    // Gone to: Enter, and Ctrl+Enter (in a panel of its own).
    for ctrl in [false, true] {
        h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(d.dir.clone());
        h.wait_listed(d.panel, 3);
        let mut st = crate::palette::PaletteState::default();
        st.query = format!("{}\\", d.dir.display());
        h.app.overlay.popup = Some(Popup::GoTo { st, collapsed: Default::default(), nav: Default::default() });
        let listed = |h: &Harness| h.app.goto_list.as_ref().is_some_and(|g| g.slot.lock().unwrap().is_some());
        assert!(step_for(&mut h, 5.0, listed), "the palette lists the folder");
        h.step(Vec::new());
        let panels = h.app.panels.len();
        let held = Held::new(&[&dest]);
        let mods = if ctrl { Modifiers::CTRL | Modifiers::COMMAND } else { Modifiers::NONE };
        without_waiting(&mut h, "gone to", |h| h.key(egui::Key::Enter, mods));
        assert_eq!((d.shows(&h), h.app.panels.len()), (d.dir.clone(), panels), "ctrl {ctrl}: not opened before it answers");
        let opened = |h: &Harness| if ctrl { h.app.panels.len() == panels + 1 } else { d.shows(h) == dest };
        assert!(step_for(&mut h, 5.0, |h| held.released() && opened(h)), "ctrl {ctrl}: opened once it answers");
        if ctrl {
            assert_eq!(h.app.tab().path, dest, "in the panel opened");
            h.app.exec(Cmd::ClosePanel);
            h.step(Vec::new());
        }
    }
}

/// Paths asked about as on a share that does not answer (see
/// `fsutil::HELD_PATHS`) until let go of (or dropped).
struct HeldUntil(Vec<PathBuf>);

impl HeldUntil {
    fn new(paths: &[&std::path::Path]) -> Self {
        let paths: Vec<PathBuf> = paths.iter().map(|p| p.to_path_buf()).collect();
        crate::fsutil::HELD_PATHS.lock().unwrap().extend(paths.iter().cloned());
        Self(paths)
    }

    fn release(&self) {
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| !self.0.contains(p));
    }
}

impl Drop for HeldUntil {
    fn drop(&mut self) {
        self.release();
    }
}

/// What is told as being checked (the message held, see `Overlay`).
fn checking_told(h: &Harness) -> Option<String> {
    h.app.overlay.toast.as_ref().filter(|_| h.app.overlay.toast_held).map(|t| t.0.clone())
}

/// Steps the frames (about 60 a second) until `done` holds, for `secs` at
/// most, failing if what is told as being checked shows meanwhile.
fn step_untold_until(h: &mut Harness, secs: f64, done: impl Fn(&Harness) -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f64() < secs {
        h.step(Vec::new());
        assert_eq!(checking_told(h), None, "told after {:?}", start.elapsed());
        if done(h) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    false
}

/// As `step_untold_until`, for what was asked at `asked`: failing only if
/// it is told as being checked before `CHECKING_AFTER` has passed since (a
/// machine under load may take that long over what answers at once, which
/// is then told as one slow to answer is).
fn step_untold_early_until(h: &mut Harness, asked: std::time::Instant, secs: f64, done: impl Fn(&Harness) -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed().as_secs_f64() < secs {
        h.step(Vec::new());
        if checking_told(h).is_some() {
            assert!(asked.elapsed() >= crate::app::CHECKING_AFTER, "told after {:?}", asked.elapsed());
        }
        if done(h) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    false
}

#[test]
fn a_place_slow_to_answer_is_told_as_being_checked_until_it_answers() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_told");
    let dest = d.dir.join("dest");
    let held = HeldUntil::new(&[&dest]);
    let start = std::time::Instant::now();
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    // Nothing told at first (a quick answer shows nothing)…
    let early = crate::app::CHECKING_AFTER.mul_f32(0.6);
    while start.elapsed() < early {
        h.step(Vec::new());
        assert_eq!(checking_told(&h), None, "told after {:?}", start.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    // …then told, until it answers.
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()), "told while it does not answer");
    assert!(start.elapsed() >= crate::app::CHECKING_AFTER, "told after {:?}", start.elapsed());
    let place = match dest.components().next() {
        Some(std::path::Component::Prefix(p)) => p.as_os_str().to_string_lossy().into_owned(),
        _ => unreachable!(),
    };
    assert_eq!(checking_told(&h), Some(crate::i18n::trf("status.checking", &[("place", &place)])));
    // Shown for longer than a message (it stays while it does not answer).
    h.app.overlay.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(60)).unwrap();
    h.step(Vec::new());
    assert!(checking_told(&h).is_some(), "it stays");
    assert_eq!(d.shows(&h), d.dir, "not gone to before it answers");
    held.release();
    assert!(step_for(&mut h, 5.0, |h| d.shows(h) == dest), "gone to once it answers");
    assert_eq!(h.app.overlay.toast, None, "nothing told once it answers");
}

#[test]
fn a_place_quick_to_answer_is_not_told_as_being_checked() {
    let mut h = Harness::new();
    // A shortcut is read off the UI thread (slow), answering at once.
    let d = LinkDirs::new(&mut h, "checking_quick");
    let asked = std::time::Instant::now();
    h.app.open_file(&d.lnk);
    assert!(step_untold_early_until(&mut h, asked, 5.0, |h| d.shows(h, "dest")), "gone to");
    // Answered: nothing told from then on.
    assert!(!step_untold_until(&mut h, crate::app::CHECKING_AFTER.as_secs_f64() * 1.5, |_| false));
    assert_eq!(h.app.overlay.toast, None, "nothing told");
}

#[test]
fn escape_calls_off_a_place_told_as_being_checked() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_escape");
    let dest = d.dir.join("dest");
    // Filtered, an item chosen: Escape calls off what is being checked
    // first, then (next) clears the filter as it does.
    h.app.panel_mut(d.panel).unwrap().tab_mut().set_filter("e".into());
    h.app.filter_focus = false;
    let held = HeldUntil::new(&[&dest]);
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()), "told while it does not answer");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(h.app.overlay.toast, None, "what is told goes");
    assert_eq!(h.app.tab().filter, "e", "the filter stays");
    // The answer that comes then does nothing (nor is told of).
    held.release();
    assert!(!step_untold_until(&mut h, 1.0, |h| d.shows(h) != d.dir), "not gone to");
    assert_eq!(h.app.overlay.toast, None);
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(h.app.tab().filter, "", "Escape then clears the filter");
}

#[test]
fn going_elsewhere_calls_off_a_place_being_checked() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_elsewhere");
    let (dest, other) = (d.dir.join("dest"), d.dir.join("other"));
    let held = HeldUntil::new(&[&dest, &other]);
    // Another place slow too: told of at once in its place (no flicker).
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()));
    h.app.bookmark_op(BmOp::Open(Link::new(other.clone()), false));
    assert!(checking_told(&h).is_some(), "still told");
    // Gone to another folder meanwhile (not asked): called off.
    h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(dest.clone());
    h.step(Vec::new());
    assert_eq!(h.app.overlay.toast, None, "what is told goes");
    held.release();
    assert!(!step_untold_until(&mut h, 1.0, |h| d.shows(h) != dest), "the tab stays where it went");
    // A place not on the network asked for meanwhile ends it too.
    let held = HeldUntil::new(&[&other]);
    h.app.bookmark_op(BmOp::Open(Link::new(other.clone()), false));
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()));
    held.release();
    h.app.bookmark_op(BmOp::Open(Link::new(d.dir.clone()), false));
    assert_eq!(h.app.overlay.toast, None, "what is told goes");
    assert!(!step_untold_until(&mut h, 1.0, |h| d.shows(h) == other), "only the last place is gone to");
    assert_eq!(d.shows(&h), d.dir);
}

/// What is told while `path` (on the network) is asked about by a rename, a
/// drop or a tab opened again (#517): with no Escape to call it off.
fn checking_wait(path: &std::path::Path) -> String {
    let place = match path.components().next() {
        Some(std::path::Component::Prefix(p)) => p.as_os_str().to_string_lossy().into_owned(),
        _ => unreachable!(),
    };
    crate::i18n::trf("status.checking_wait", &[("place", &place)])
}

/// Steps the frames until `CHECKING_AFTER` has passed since `start` (about
/// 60 a second), failing if something is told as being checked before 0.6
/// of it; then until it is (3 seconds at most).
fn told_after_a_while(h: &mut Harness, start: std::time::Instant) -> bool {
    let early = crate::app::CHECKING_AFTER.mul_f32(0.6);
    while start.elapsed() < early {
        h.step(Vec::new());
        assert_eq!(checking_told(h), None, "told after {:?}", start.elapsed());
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    step_for(h, 3.0, |h| checking_told(h).is_some()) && start.elapsed() >= crate::app::CHECKING_AFTER
}

#[test]
fn a_rename_a_drop_or_a_tab_opened_again_slow_to_answer_is_told_until_it_answers() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_wait");
    let (a, b, dest) = (d.dir.join("a.txt"), d.dir.join("b.txt"), d.dir.join("dest"));
    // A rename: told, Escape not calling it off (it may be done already).
    let held = HeldUntil::new(&[&a]);
    let start = std::time::Instant::now();
    h.app.acts.push(crate::app::Act::Rename(d.panel, a.clone(), "b.txt".into()));
    assert!(told_after_a_while(&mut h, start), "a rename: told while it does not answer");
    assert_eq!(checking_told(&h), Some(checking_wait(&a)));
    assert!(!h.app.checking_told_in(egui::ViewportId::ROOT), "not to be called off");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(checking_told(&h).is_some(), "Escape leaves it");
    h.app.overlay.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(60)).unwrap();
    h.step(Vec::new());
    assert!(checking_told(&h).is_some(), "it stays while it does not answer");
    held.release();
    assert!(step_for(&mut h, 5.0, |h| b.exists() && !a.exists() && h.app.overlay.toast.is_none()), "renamed once it answers, nothing told");
    // A drop.
    let held = HeldUntil::new(&[&dest]);
    let start = std::time::Instant::now();
    h.app.drop_paths(vec![b.clone()], dest.clone(), Modifiers::NONE);
    assert!(told_after_a_while(&mut h, start), "a drop: told while it does not answer");
    assert_eq!(checking_told(&h), Some(checking_wait(&dest)));
    held.release();
    // The job's end seen too: its message, coming once the tab below is
    // asked to open again (a machine under load may end it that late),
    // would put off what is told for that until it goes (see `show_told`).
    assert!(step_for(&mut h, 5.0, |h| dest.join("b.txt").exists() && checking_told(h).is_none() && h.app.jobs.is_empty()), "moved once it answers, nothing told as being checked: moved {}, told {:?}, jobs {}", dest.join("b.txt").exists(), checking_told(&h), h.app.jobs.len());
    // A tab opened again.
    h.app.open_tab_in(d.panel, dest.clone());
    h.step(Vec::new());
    h.app.closed_tabs.clear();
    h.app.exec(Cmd::CloseTab);
    let held = HeldUntil::new(&[&dest]);
    let start = std::time::Instant::now();
    h.app.exec(Cmd::ReopenClosedTab);
    assert!(told_after_a_while(&mut h, start), "a tab opened again: told while it does not answer");
    assert_eq!(tab_paths(&h, d.panel), std::slice::from_ref(&d.dir), "not opened before it answers");
    held.release();
    assert!(step_for(&mut h, 5.0, |h| tab_paths(h, d.panel).len() == 2 && checking_told(h).is_none()), "opened once it answers, nothing told as being checked");
    // One quick to answer (not on the network): nothing told.
    h.app.exec(Cmd::CloseTab);
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(tab_paths(&h, d.panel).len(), 2);
    assert!(!step_untold_until(&mut h, crate::app::CHECKING_AFTER.as_secs_f64() * 1.5, |_| false));
}

#[test]
fn what_is_told_while_asked_goes_with_its_window_or_another_message() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_wait_gone");
    let ctx = h.ctx.clone();
    let (a, b, dest) = (d.dir.join("a.txt"), d.dir.join("b.txt"), d.dir.join("dest"));
    // Another message in its place: that one stays, this one not told
    // while it shows (see `a_message_told_by_one_answer_is_not_covered_by_another_still_asked`).
    let held = HeldUntil::new(&[&a]);
    h.app.acts.push(crate::app::Act::Rename(d.panel, a.clone(), "b.txt".into()));
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()));
    h.app.toast("other".into(), true);
    assert!(!step_untold_until(&mut h, 0.3, |_| false));
    held.release();
    // Answered once the item renamed is chosen (renamed on its thread
    // before that).
    let cursor = |h: &Harness| h.app.panel(d.panel).unwrap().tab().cursor_path();
    assert!(step_untold_until(&mut h, 5.0, |h| b.exists() && cursor(h).as_ref() == Some(&b)), "renamed once it answers");
    assert_eq!(h.app.overlay.toast.as_ref().map(|t| t.0.as_str()), Some("other"), "the other message stays");
    h.app.overlay.toast = None;
    assert!(!step_untold_until(&mut h, 0.3, |_| false), "answered: nothing told once the other message goes");
    // Asked in a window that closes: what is told goes with it; it is
    // still done once it answers.
    let vid = h.app.new_window(crate::tab::Tab::new(&ctx, d.dir.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let held = HeldUntil::new(&[&dest]);
    h.app.activate(1);
    h.app.drop_paths(vec![b.clone()], dest.clone(), Modifiers::NONE);
    h.app.activate(0);
    assert!(step_for(&mut h, 3.0, |h| checking_told(h).is_some()), "told while it does not answer");
    assert_eq!(h.app.overlay.toast_vid, Some(vid), "in the window asked in");
    h.app.close_window(&ctx, vid, false);
    h.step(Vec::new());
    assert_eq!(h.app.overlay.toast, None, "what is told goes with its window");
    held.release();
    assert!(step_untold_until(&mut h, 5.0, |_| dest.join("b.txt").exists()), "moved once it answers");
}

/// Left alone, a window asks for no frame: nothing changing, nothing is
/// drawn (#530; it drew every second, then every 10 seconds until #533).
/// Minimized or shown again, it asks for none either. A message shown
/// asks for one as it goes; an inspector shown for none (the item it shows
/// is looked at again off the UI thread, #533; it asked every second).
#[test]
fn a_window_left_alone_asks_for_no_frame_for_a_while() {
    let mut h = Harness::new();
    // Not the frames an icon the machine has none for (a drive with no
    // medium in it) asks for to be asked again.
    h.app.icons.ask_no_frame_to_retry();
    h.settle_sidebar();
    // One frame of the windows (minimized or not) as eframe draws it: the
    // delay it asks for the next.
    let frame = |h: &mut Harness, minimized: bool| {
        h.time += 1.0 / 60.0;
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
        raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { minimized: Some(minimized), ..Default::default() });
        let app = &mut h.app;
        h.ctx.run(raw, |ctx| app.frame_with_windows(ctx)).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    // Draws the frames asked for at once: the delay the last one asks for
    // the next.
    let settle = |h: &mut Harness, minimized: bool| {
        let start = std::time::Instant::now();
        loop {
            let wait = frame(h, minimized);
            if !wait.is_zero() || start.elapsed() > std::time::Duration::from_secs(5) {
                return wait;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let secs = std::time::Duration::from_secs;
    let never = std::time::Duration::MAX;
    let alone = settle(&mut h, false);
    assert_eq!(alone, never, "left alone, the next frame is asked for in {alone:?}");
    // Shown again with nothing else coming in (no focus, as by Win+D again).
    let minimized = settle(&mut h, true);
    let restored = frame(&mut h, false);
    assert_eq!(minimized, never, "minimized, the next frame is asked for in {minimized:?}");
    assert_eq!(restored, never, "shown again, the next frame is asked for in {restored:?}");
    h.app.toast("told".into(), false);
    let told = settle(&mut h, false);
    assert!(told > secs(1) && told <= crate::overlay::TOAST_FOR + std::time::Duration::from_millis(100), "a message shown asks for a frame in {told:?}");
    h.app.overlay.toast = None;
    h.app.exec(Cmd::ToggleInspector);
    let inspected = settle(&mut h, false);
    assert_eq!(inspected, never, "an inspector shown asks for a frame in {inspected:?}");
    h.app.exec(Cmd::ToggleInspector);
    // A folder read with nothing listed yet in a panel not active (the
    // active one's bar spins while it reads), the listing not saying so
    // (its reading taken as just started; once it says so, it asks for
    // frames itself): only the app asks.
    let dir = TestDir::new();
    h.app.exec(Cmd::SplitRight);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.panel_mut(b).unwrap().tab_mut().navigate(dir.0.clone());
    h.app.active_panel = a;
    assert!(step_for(&mut h, 5.0, |h| [a, b].iter().all(|&id| h.app.panel(id).unwrap().tab().settled())), "both listed");
    let tab = h.app.panel_mut(b).unwrap().tab_mut();
    let held = tab.read_held();
    tab.load_started = std::time::Instant::now() + secs(3600);
    let reading = settle(&mut h, false);
    assert!(reading <= crate::app::READING_FRAME_EVERY, "a folder read with nothing listed asks for a frame in {reading:?}");
    drop(held);
}

/// A message shown longer than others (the memory for thumbnails lowered
/// as FileR starts) asks for a frame as it goes, not for one after another
/// once others would have gone (#529).
#[test]
fn a_message_shown_longer_asks_for_one_frame_as_it_goes() {
    let mut h = Harness::new();
    h.settle_sidebar();
    let frame = |h: &mut Harness| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        h.ctx.run(raw, |ctx| app.frame_with_windows(ctx)).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    // Draws the frames asked for at once: the delay the last one asks for
    // the next, and the times it was drawn between (the app reads the time
    // as it draws it: the frames asked for at once before it, and a busy
    // machine, draw it later than the test set the message, #564).
    let settle = |h: &mut Harness| {
        let start = std::time::Instant::now();
        loop {
            let from = std::time::Instant::now();
            let wait = frame(h);
            if !wait.is_zero() || start.elapsed() > std::time::Duration::from_secs(5) {
                return (wait, from, std::time::Instant::now());
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let ms = std::time::Duration::from_millis;
    h.app.opts.cache_mb_lowered_from = Some(2048);
    h.app.tell_options_brought_up_to_date();
    h.app.opts.cache_mb_lowered_from = None;
    let came = h.app.overlay.toast.as_ref().map(|t| t.2).expect("told");
    let lasts = h.app.overlay.toast_ends().unwrap() - came;
    assert!(lasts > crate::overlay::TOAST_FOR, "shown longer: {lasts:?}");
    // As if shown a second longer than other messages: the next frame
    // asked for as it goes, none before.
    let shown = crate::overlay::TOAST_FOR + std::time::Duration::from_secs(1);
    h.app.overlay.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(shown).unwrap();
    let ends = h.app.overlay.toast_ends().unwrap();
    let (wait, from, to) = settle(&mut h);
    // What was left of the message as that frame was drawn: the next asked
    // for once it goes, not before, and not much later.
    let (least, most) = (ends.saturating_duration_since(to), ends.saturating_duration_since(from));
    assert!(wait >= least && wait <= most + crate::repaint::FRAME_LATE, "the next frame is asked for in {wait:?}, the message going in {least:?} to {most:?}");
    assert!(h.app.overlay.toast.is_some(), "it stays");
    // That frame drawn: gone, and nothing asked for it after.
    h.app.overlay.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(lasts + ms(60)).unwrap();
    let after = frame(&mut h);
    assert!(h.app.overlay.toast.is_none(), "gone as it was to");
    assert!(after >= std::time::Duration::from_secs(5), "left alone again, the next frame is asked for in {after:?}");
}

#[test]
fn a_message_told_by_one_answer_is_not_covered_by_another_still_asked() {
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_wait_two");
    let (a, b, c) = (d.dir.join("a.txt"), d.dir.join("b.txt"), d.dir.join("c.txt"));
    std::fs::write(&b, "b").unwrap();
    std::fs::write(&c, "c").unwrap();
    let taken = crate::i18n::trf("error.exists", &[("name", &"c.txt")]);
    let shows = |h: &Harness| h.app.overlay.toast.as_ref().map(|t| (t.0.clone(), h.app.overlay.toast_held));
    let gone_by = |h: &mut Harness| {
        h.app.overlay.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(std::time::Duration::from_secs(60)).unwrap();
    };
    for later_fails in [true, false] {
        // Two renames waiting, the second asked once the first is told;
        // the one failing ("c.txt" taken) answers while the other waits.
        let (first, second) = if later_fails { ((&a, "x.txt"), (&b, "c.txt")) } else { ((&b, "c.txt"), (&a, "x.txt")) };
        let held_first = HeldUntil::new(&[first.0]);
        let held_second = HeldUntil::new(&[second.0]);
        h.app.acts.push(crate::app::Act::Rename(d.panel, first.0.clone(), first.1.into()));
        assert!(step_for(&mut h, 3.0, |h| checking_told(h) == Some(checking_wait(first.0))), "later_fails {later_fails}: the first told");
        h.app.acts.push(crate::app::Act::Rename(d.panel, second.0.clone(), second.1.into()));
        LinkDirs::wait(&mut h, crate::app::CHECKING_AFTER.as_secs_f64() * 1.5);
        let (failing, waiting) = if later_fails { (&held_second, first.0) } else { (&held_first, second.0) };
        failing.release();
        assert!(step_for(&mut h, 3.0, |h| shows(h) == Some((taken.clone(), false))), "later_fails {later_fails}: the error told");
        // The error stays while it shows; what still waits is told again
        // once it has gone.
        LinkDirs::wait(&mut h, 0.5);
        assert_eq!(shows(&h), Some((taken.clone(), false)), "later_fails {later_fails}: the error stays");
        gone_by(&mut h);
        assert!(step_for(&mut h, 3.0, |h| checking_told(h) == Some(checking_wait(waiting))), "later_fails {later_fails}: told again once the error goes");
        drop(held_first);
        drop(held_second);
        assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_none()), "later_fails {later_fails}: nothing told once both answered");
        // Back as it was: a.txt, b.txt and c.txt.
        if d.dir.join("x.txt").exists() {
            std::fs::rename(d.dir.join("x.txt"), &a).unwrap();
        }
        h.step(Vec::new());
    }
}

#[test]
fn what_is_told_while_asked_gives_way_to_a_place_being_checked() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_wait_place");
    let (a, b, dest) = (d.dir.join("a.txt"), d.dir.join("b.txt"), d.dir.join("dest"));
    let renaming = |p: &std::path::Path| Some(checking_wait(p));
    let place_told = |h: &Harness| h.app.checking_told_in(egui::ViewportId::ROOT);
    // A rename told, then a place: the place told (Escape calling it off),
    // then the rename again while it has not answered.
    let held_a = HeldUntil::new(&[&a]);
    let held_dest = HeldUntil::new(&[&dest]);
    h.app.acts.push(crate::app::Act::Rename(d.panel, a.clone(), "b.txt".into()));
    assert!(step_for(&mut h, 3.0, |h| checking_told(h) == renaming(&a)), "the rename told");
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(step_for(&mut h, 3.0, place_told), "the place told");
    assert_ne!(checking_told(&h), renaming(&a));
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(checking_told(&h), renaming(&a), "called off: the rename told again");
    // A place told, the rename answering meanwhile: the place stays told,
    // and goes once it answers.
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(step_for(&mut h, 3.0, place_told), "the place told");
    held_a.release();
    assert!(step_for(&mut h, 5.0, |_| b.exists()), "renamed once it answers");
    h.step(Vec::new());
    assert!(place_told(&h), "the place still told");
    held_dest.release();
    assert!(step_for(&mut h, 5.0, |h| d.shows(h) == dest), "gone to once it answers");
    assert_eq!(h.app.overlay.toast, None, "nothing told once both answered");
    // The place answering first: the rename told again until it does.
    h.app.panel_mut(d.panel).unwrap().tab_mut().navigate(d.dir.clone());
    h.wait_listed(d.panel, 3);
    let held_b = HeldUntil::new(&[&b]);
    let held_dest = HeldUntil::new(&[&dest]);
    h.app.acts.push(crate::app::Act::Rename(d.panel, b.clone(), "a.txt".into()));
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(step_for(&mut h, 3.0, place_told), "the place told first");
    held_dest.release();
    assert!(step_for(&mut h, 5.0, |h| d.shows(h) == dest), "gone to once it answers");
    assert_eq!(checking_told(&h), renaming(&b), "the rename told again");
    held_b.release();
    // Renamed on its thread, then answered (a frame or so later).
    assert!(step_for(&mut h, 5.0, |h| a.exists() && h.app.overlay.toast.is_none()), "renamed once it answers, nothing told once both answered");
}

#[test]
fn a_place_asked_while_a_message_shows_longer_is_told_as_being_checked_all_the_same() {
    use crate::app::BmOp;
    use crate::bookmarks::Link;
    let mut h = Harness::new();
    let d = HeldDirs::new(&mut h, "checking_long_message");
    let dest = d.dir.join("dest");
    // A message to read through (the memory for thumbnails lowered as
    // FileR starts), shown for a while: a place asked after it came is
    // told as being checked after a while all the same, Escape calling it
    // off (#517).
    h.app.overlay.toast_for("read me".into(), egui::ViewportId::ROOT, crate::overlay::TOAST_FOR * 3);
    LinkDirs::wait(&mut h, 0.3);
    let held = HeldUntil::new(&[&dest]);
    let start = std::time::Instant::now();
    h.app.bookmark_op(BmOp::Open(Link::new(dest.clone()), false));
    assert!(told_after_a_while(&mut h, start), "told while it does not answer");
    assert!(h.app.checking_told_in(egui::ViewportId::ROOT), "to be called off");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(h.app.overlay.toast, None, "what is told goes");
    held.release();
    assert!(!step_untold_until(&mut h, 1.0, |h| d.shows(h) != d.dir), "not gone to");
}

#[test]
fn the_memory_for_thumbnails_lowered_is_told_once_as_filer_starts() {
    let _guard = crate::test_lock();
    crate::settings::forget_app_config();
    crate::i18n::init(None);
    let (dir, _home) = (TestDir::new(), TestHome::new());
    // Started with the options saved, those saved before there were
    // versions brought up to date (see `Options::load`).
    let started = || {
        let mut app = App::with_context(egui::Context::default(), 0, Options::load(), State::default(), Some(dir.0.clone()));
        app.tell_options_brought_up_to_date();
        let lasts = app.overlay.toast_ends().zip(app.overlay.toast.as_ref()).map(|(ends, t)| ends - t.2);
        app.overlay.toast.take().map(|(msg, error, _)| (msg, error, lasts))
    };
    assert!(Options { cache_mb: 2048, options_version: 0, ..Options::default() }.save());
    let (msg, error, lasts) = started().expect("told as it starts");
    assert!(msg.contains("2048") && msg.contains("256"), "{msg}");
    assert!(!error);
    assert!(lasts.is_some_and(|l| l > crate::overlay::TOAST_FOR), "shown longer than other messages: {lasts:?}");
    assert_eq!(started(), None, "started again: not told again");
    assert!(Options { cache_mb: 128, options_version: 0, ..Options::default() }.save());
    assert_eq!(started(), None, "nothing lowered: nothing told");
    crate::settings::forget_app_config();
}

/// A drop on a file through its drop handler (#429): one the file refused
/// (not dropped on) is told, and the file goes into the recents once dropped
/// on, whatever effect it told.
#[test]
fn a_drop_the_file_refuses_is_told_and_no_recent() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_drop_refused_{}", std::process::id()));
    let refused = dir.join("refuses.bat");
    let taken = dir.join("takes.bat");
    let failed = dir.join("fails.bat");
    let moved = dir.join("moved.zip");
    let toast = |h: &Harness| h.app.overlay.toast.as_ref().map(|(m, e, _)| (m.clone(), *e));
    let recent = |h: &Harness, p: &PathBuf| h.app.state.recents.contains(p);
    h.app.dropped.0.send((refused.clone(), Ok(None))).unwrap();
    h.step(Vec::new());
    assert_eq!(toast(&h), Some((crate::i18n::trf("error.drop_refused", &[("name", &"refuses.bat")]), true)), "refused: told");
    assert!(!recent(&h, &refused), "refused: no recent");
    h.app.overlay.toast = None;
    h.app.dropped.0.send((taken.clone(), Ok(Some(1)))).unwrap();
    h.step(Vec::new());
    assert_eq!(toast(&h), None, "taken: nothing told");
    assert!(recent(&h, &taken), "taken: a recent");
    // Dropped on, telling none (a move done as an optimized one).
    h.app.dropped.0.send((moved.clone(), Ok(Some(0)))).unwrap();
    h.step(Vec::new());
    assert_eq!(toast(&h), None, "dropped on, telling none: nothing told");
    assert!(recent(&h, &moved), "dropped on, telling none: a recent");
    h.app.dropped.0.send((failed.clone(), Err("E".to_string()))).unwrap();
    h.step(Vec::new());
    assert_eq!(toast(&h), Some((crate::i18n::trf("error.drop_on", &[("name", &"fails.bat"), ("error", &"E")]), true)), "failed: told");
    assert!(!recent(&h, &failed), "failed: no recent");
}

#[test]
fn the_drop_tint_covers_the_row_as_drawn() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_drop_tint_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
    let name_x = r.left() + 120.0;
    // "a.txt" (below the folder) dragged over "sub", the button held.
    let from = Pos2::new(name_x, top + pitch + row_h / 2.0);
    let over = Pos2::new(name_x + 20.0, top + row_h / 2.0);
    h.move_to(from);
    h.button(true);
    for k in 1..=12 {
        let t = k as f32 / 12.0;
        h.move_to(from + (over - from) * t);
    }
    h.step(Vec::new());
    let tint = h.app.pal.accent.gamma_multiply(0.35);
    fn rects(s: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
        match s {
            egui::Shape::Rect(r) => out.push(r.clone()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| rects(s, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    for c in &h.shapes {
        rects(&c.shape, &mut all);
    }
    let tints: Vec<Rect> = all.iter().filter(|s| s.fill == tint && s.rect.contains(over)).map(|s| s.rect).collect();
    // Back over "a.txt" itself before letting go: nothing moves.
    h.move_to(from);
    h.button(false);
    h.step(Vec::new());
    let _ = std::fs::remove_dir_all(&dir);
    assert!(!tints.is_empty(), "the folder is tinted");
    for t in tints {
        assert!((t.height() - row_h).abs() < 0.01, "as high as the row: {t:?}");
        assert!((t.top() - top).abs() < 0.01, "where the row starts: {t:?}");
    }
}

#[test]
fn the_text_of_a_panels_bars_is_not_cut_at_any_font_size() {
    use crate::app::{BOTTOM_H, HEADER_H, TITLE_H, TOOLBAR_H};
    let mut h = Harness::new();
    // Letters below the line and CJK in the crumbs.
    let dir = h.dir.0.join("Hgjpqy 国語 们话 한국");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "a").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    assert_eq!((h.app.title_h(), h.app.toolbar_h(), h.app.header_h(), h.app.bottom_h()), (TITLE_H, TOOLBAR_H, HEADER_H, BOTTOM_H), "as they were at the default size");
    // Each text drawn: (text, its line, its glyphs, where it is cut).
    fn texts(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect, Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()), t.galley.mesh_bounds.translate(t.pos.to_vec2()), clip)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, clip, out)),
            _ => {}
        }
    }
    let mut cut = Vec::new();
    for (ppp, lang) in [(1.0, "en"), (1.25, "en"), (1.25, "ja"), (1.0, "ja")] {
        h.ctx.set_pixels_per_point(ppp);
        crate::i18n::set_language(lang);
        for size in 7..=20 {
            h.app.opts.font_size = size as f32;
            for _ in 0..3 {
                h.step(Vec::new());
            }
            let r = h.app.panel_rect(id);
            let toolbar = Rect::from_min_size(Pos2::new(r.left(), r.top() + h.app.title_h()), Vec2::new(r.width(), h.app.toolbar_h()));
            let header = Rect::from_min_size(toolbar.left_bottom(), Vec2::new(r.width(), h.app.header_h()));
            let bottom = Rect::from_min_max(Pos2::new(r.left(), r.bottom() - h.app.bottom_h()), r.max);
            let bars = [("toolbar", toolbar), ("header", header), ("bottom bar", bottom)];
            let mut all = Vec::new();
            for c in &h.shapes {
                texts(&c.shape, c.clip_rect, &mut all);
            }
            let mut seen = [0; 3];
            for (text, line, ink, clip) in all {
                let Some(k) = bars.iter().position(|(_, b)| b.contains(line.center())) else { continue };
                seen[k] += 1;
                let room = bars[k].1.intersect(clip);
                let at = format!("{lang} at {ppp}, {size} pt, {} {text:?}", bars[k].0);
                if line.top() < room.top() - 0.01 || line.bottom() > room.bottom() + 0.01 {
                    cut.push(format!("{at}: its line {line:?} is cut to {room:?}"));
                }
                // The glyphs' images may reach a pixel further.
                let px = 1.0 / ppp + 0.01;
                if ink.is_positive() && (ink.top() < room.top() - px || ink.bottom() > room.bottom() + px) {
                    cut.push(format!("{at}: its glyphs {ink:?} are cut to {room:?}"));
                }
            }
            assert!(seen.iter().all(|n| *n > 0), "{lang} at {ppp}, {size} pt: texts in the toolbar, the header and the bottom bar {seen:?}");
        }
    }
    crate::i18n::set_language("en");
    assert!(cut.is_empty(), "{} cut:\n{}", cut.len(), cut.join("\n"));
}

/// The text of the tabs (in the strip and dragged), the sidebar (its filter
/// and rows), a job's list of items and the inspector's footer is cut at no
/// font size, nor out of the field, row or bar it is in (#544): these grow
/// with the font, as the panel's bars do (#538).
#[test]
fn the_text_of_the_tabs_sidebar_job_list_and_inspector_footer_is_not_cut_at_any_font_size() {
    use crate::bookmarks::{Bm, Link};
    use crate::i18n::{tr, trf};
    use crate::ui_chrome::SideKey;
    use std::sync::{atomic::AtomicBool, Arc, Mutex};
    let mut h = Harness::new();
    // Letters below the line and CJK, in the tab, a bookmark, a bookmark
    // folder and the job's items.
    let name = "Hgjpqy 国語 们话 한국";
    let dir = h.dir.0.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), "Hgjpqy").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    // The bookmarks above the places, in sight at 20 pt too.
    h.app.state.sidebar.order = ["recents", "storage", "bookmarks", "places"].map(String::from).to_vec();
    h.app.bm_tree_mut().push(Bm::Path(Link::new(dir.clone())));
    h.app.bm_tree_mut().push(Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    h.settle_sidebar();
    // The inspector below the listing (the job's bar keeps its room in the
    // bottom bar), showing the text with its filter.
    h.app.panel_mut(id).unwrap().tab_mut().set_cursor(0);
    h.app.panel_mut(id).unwrap().toggle_inspector(true);
    assert!(step_for(&mut h, 5.0, |h| h.app.panel(id).unwrap().inspector.as_ref().is_some_and(|i| i.shown() == "Hgjpqy")), "the text is shown");
    // A job's list of items: one under way, one waiting, one done.
    let item = |k: usize, done: u64, active: bool| crate::ops::Busy { path: dir.join(format!("{name} {k}.txt")), role: crate::ops::Role::CopyFrom, failed: false, total: 10, done, active, item: k, cancel: false };
    let progress = crate::ops::Progress { busy: vec![item(0, 5, true), item(1, 0, true), item(2, 10, false)], ..Default::default() };
    h.app.jobs.push(crate::ops::Job { id: 544, kind: crate::ops::OpKind::Copy, count: 3, progress: Arc::new(Mutex::new(progress)), cancel: Arc::new(AtomicBool::new(false)) });
    h.app.job_list = Some(544);
    // Each text drawn: (text, its line, its glyphs, where it is cut).
    fn texts(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect, Rect, Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()), t.galley.mesh_bounds.translate(t.pos.to_vec2()), clip)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, clip, out)),
            _ => {}
        }
    }
    // Each area filled (fields, bars, rows).
    fn fills(s: &egui::Shape, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Rect(r) if r.fill.a() > 0 => out.push(r.rect),
            egui::Shape::Vec(v) => v.iter().for_each(|s| fills(s, out)),
            _ => {}
        }
    }
    let kinds = ["tab", "sidebar filter", "bookmark", "sidebar row", "inspector footer", "job item", "dragged tab"];
    let mut cut = Vec::new();
    // Compact as well: the sidebar's rows are lower.
    for (ppp, lang, spacing) in [(1.0, "en", 0.5), (1.25, "en", 0.5), (1.25, "ja", 0.5), (1.0, "ja", 0.5), (1.0, "en", 0.0), (1.25, "ja", 0.0)] {
        h.ctx.set_pixels_per_point(ppp);
        crate::i18n::set_language(lang);
        h.app.opts.spacing = spacing;
        let (side_hint, insp_hint, insp_lines) = (tr("sidebar.filter"), trf("inspector.filter_lines", &[("count", &1)]), trf("inspector.lines", &[("count", &1)]));
        let (done, drop) = (tr("busy.done"), tr("drag.move"));
        for size in 7..=20 {
            h.app.opts.font_size = size as f32;
            for _ in 0..3 {
                h.step(Vec::new());
            }
            let r = h.app.panel_rect(id);
            let screen = h.ctx.screen_rect();
            let drawn = |h: &Harness| {
                let (mut all, mut filled) = (Vec::new(), Vec::new());
                for c in &h.shapes {
                    texts(&c.shape, c.clip_rect, &mut all);
                    fills(&c.shape, &mut filled);
                }
                (all, filled)
            };
            let (mut all, filled) = drawn(&h);
            // The tab dragged out of the strip (away from the guides in the
            // middle): its card, with its name and what the drop does.
            let (from, to) = (h.tab_center(id, 0), Pos2::new(r.left() + 120.0, r.top() + 220.0));
            h.move_to(from);
            h.button(true);
            for k in 1..=6 {
                h.move_to(from + (to - from) * (k as f32 / 6.0));
            }
            let (on_card, card_fills) = drawn(&h);
            h.app.cancel_tab_drag(&h.ctx);
            h.button(false);
            // The job's list again (the press closed it).
            h.app.job_list = Some(544);
            h.step(Vec::new());
            let near = |line: Rect| (line.center().x - to.x).abs() < 95.0 && line.center().y > to.y && line.center().y < to.y + 120.0;
            let on_card: Vec<_> = on_card.into_iter().filter(|(text, line, ..)| (text == name || *text == drop) && near(*line)).collect();
            all.extend(on_card.iter().cloned());
            // The field or bar a text is in: the smallest area filled around
            // the middle of its line (`within`: around another's too).
            let smallest = |filled: &[Rect], at: Pos2, within: Option<Pos2>| filled.iter().filter(|f| f.contains(at) && within.is_none_or(|w| f.contains(w))).min_by(|a, b| a.area().total_cmp(&b.area())).copied();
            let field = |line: Rect| smallest(&filled, line.center(), None);
            // The card's head holds its name, the rest what the drop does.
            let (title, label) = (on_card.iter().find(|t| t.0 == name).map(|t| t.1), on_card.iter().find(|t| t.0 == drop).map(|t| t.1));
            let head = title.and_then(|t| smallest(&card_fills, t.center(), None));
            let card = title.zip(label).and_then(|(t, l)| smallest(&card_fills, t.center(), Some(l.center())));
            let mut seen = [0; 7];
            for (text, line, ink, clip) in all {
                // The sidebar's rows in sight (the rows below are cut by the window).
                let row = h.app.side_rows.iter().find(|s| s.rect.contains(line.center()) && s.rect.bottom() <= screen.bottom());
                let dragged = on_card.iter().any(|t| t.1 == line && t.0 == text);
                let (k, area) = if dragged && text == name {
                    (6, head.unwrap_or(clip))
                } else if dragged {
                    (6, card.zip(head).map_or(clip, |(c, hd)| Rect::from_min_max(Pos2::new(c.left(), hd.bottom()), c.max)))
                } else if text == name && line.center().y < r.top() + crate::app::TITLE_H {
                    (0, clip)
                } else if text == side_hint {
                    (1, field(line).unwrap_or(clip))
                } else if text == insp_hint || text == insp_lines {
                    (4, field(line).unwrap_or(clip))
                } else if (text.starts_with(name) && text.ends_with(".txt")) || text == "50%" || text == done {
                    (5, field(line).unwrap_or(clip))
                } else if let Some(row) = row {
                    (if matches!(row.key, SideKey::Bm(_)) { 2 } else { 3 }, row.rect)
                } else {
                    continue;
                };
                seen[k] += 1;
                let room = area.intersect(clip);
                let at = format!("{lang} at {ppp} ({spacing} spacing), {size} pt, {} {text:?}", kinds[k]);
                if line.top() < room.top() - 0.01 || line.bottom() > room.bottom() + 0.01 {
                    cut.push(format!("{at}: its line {line:?} is cut to {room:?}"));
                }
                // The glyphs' images may reach a pixel further.
                let px = 1.0 / ppp + 0.01;
                if ink.is_positive() && (ink.top() < room.top() - px || ink.bottom() > room.bottom() + px) {
                    cut.push(format!("{at}: its glyphs {ink:?} are cut to {room:?}"));
                }
                // Nor do they reach a drive's usage bar, below its name.
                if let Some(bar) = row.filter(|_| k == 3).and_then(|s| filled.iter().find(|f| f.height() < 5.0 && s.rect.contains_rect(**f))) {
                    if ink.bottom() > bar.top() + px {
                        cut.push(format!("{at}: its glyphs {ink:?} reach the usage bar {bar:?}"));
                    }
                }
            }
            assert!(seen.iter().all(|n| *n > 0), "{lang} at {ppp} ({spacing} spacing), {size} pt: texts seen {:?}", kinds.iter().zip(seen).collect::<Vec<_>>());
            assert_eq!(seen[6], 2, "{lang} at {ppp}, {size} pt: the dragged tab's name and what the drop does");
        }
    }
    h.app.jobs.clear();
    h.step(Vec::new());
    crate::i18n::set_language("en");
    assert!(cut.is_empty(), "{} cut:\n{}", cut.len(), cut.join("\n"));
}

/// The menus of the buttons in the tab strip, the sidebar's top and the
/// toolbar open as far above the strip's or the toolbar's bottom at any
/// font size as at the default one, as do the palette below the toolbar and
/// a job's list above the bottom bar (#544): the buttons stay in the middle
/// of the taller bars (#538), the menus do not cover them.
#[test]
fn the_menus_of_the_buttons_in_the_bars_keep_their_place_at_any_font_size() {
    use crate::app::Popup;
    use std::sync::{atomic::AtomicBool, Arc, Mutex};
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    // A folder gone into: the history's button is on.
    let sub = h.dir.0.join("sub");
    std::fs::create_dir_all(&sub).unwrap();
    h.app.panel_mut(id).unwrap().tab_mut().navigate(sub.clone());
    h.wait_listed(id, 0);
    // A job's list of items, open.
    let item = |k: usize| crate::ops::Busy { path: sub.join(format!("{k}.txt")), role: crate::ops::Role::CopyFrom, failed: false, total: 10, done: 5, active: true, item: k, cancel: false };
    let progress = crate::ops::Progress { busy: vec![item(0), item(1), item(2)], ..Default::default() };
    h.app.jobs.push(crate::ops::Job { id: 544, kind: crate::ops::OpKind::Copy, count: 3, progress: Arc::new(Mutex::new(progress)), cancel: Arc::new(AtomicBool::new(false)) });
    let mut at_default = None;
    for size in [10, 7, 14, 20, 17, 10] {
        h.app.opts.font_size = size as f32;
        // The job's list open (a click elsewhere closes it).
        h.app.job_list = Some(544);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let r = h.app.panel_rect(id);
        let strip = r.top() + h.app.title_h();
        let toolbar = strip + h.app.toolbar_h();
        // The job's list ends as far above (or below) the bottom bar's top.
        let list = h.ctx.memory(|m| m.area_rect(egui::Id::new(("job_items", 544u64)))).expect("the job's list");
        let mut gaps = vec![("job list", r.bottom() - h.app.bottom_h() - list.bottom())];
        // Each button (in the middle of its bar) and the bottom of its bar.
        let buttons = [
            ("history", Pos2::new(r.left() + 6.0 + 3.0 * 30.0 + 14.0, (strip + toolbar) / 2.0), toolbar),
            ("panel menu", Pos2::new(r.right() - 20.0, (strip + toolbar) / 2.0), toolbar),
            ("tab list", Pos2::new(r.right() - 46.0 * 3.0 - 20.0, (r.top() + strip) / 2.0), strip),
            ("main menu", Pos2::new(18.0, (r.top() + strip) / 2.0), strip),
        ];
        let opened = |h: &Harness| match h.app.overlay.popup {
            Some(Popup::History { pos, .. } | Popup::PanelMenu { pos, .. } | Popup::TabList { pos, .. } | Popup::Hamburger { pos, .. } | Popup::TabMenu { pos, .. }) => Some(pos),
            _ => None,
        };
        for (name, at, bar) in buttons {
            h.click(at);
            let pos = opened(&h).unwrap_or_else(|| panic!("{size} pt: the {name} did not open"));
            gaps.push((name, bar - pos.y));
            h.app.overlay.popup = None;
            h.step(Vec::new());
        }
        // From the keys: the tab's menu (below the strip).
        h.app.exec(Cmd::TabMenu);
        h.step(Vec::new());
        gaps.push(("tab menu", strip - opened(&h).expect("the tab's menu").y));
        h.app.overlay.popup = None;
        h.step(Vec::new());
        // The palette of commands, below the toolbar.
        h.key(egui::Key::P, Modifiers::CTRL | Modifiers::SHIFT);
        assert!(matches!(h.app.overlay.popup, Some(Popup::Commands { .. })), "{size} pt: the palette opens");
        let palette = h.ctx.memory(|m| m.area_rect(egui::Id::new(("palette", "commands")))).expect("the palette");
        gaps.push(("palette", toolbar - palette.top()));
        h.app.overlay.popup = None;
        h.step(Vec::new());
        match &at_default {
            None => at_default = Some(gaps),
            Some(d) => assert_eq!(&gaps, d, "{size} pt (the menus' distances above the bars' bottoms, as at 10 pt)"),
        }
    }
    h.app.jobs.clear();
    h.step(Vec::new());
}

/// A press on the tab strip (the window's title bar: it moves the window)
/// leaves the palette open, in all of a strip taller with a larger font too
/// (#544); one below it, outside the palette, closes it.
#[test]
fn a_press_on_the_tab_strip_leaves_the_palette_open_at_any_font_size() {
    use crate::app::{Popup, TITLE_H};
    use egui::Key;
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    for size in [10, 20, 14] {
        h.app.opts.font_size = size as f32;
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let r = h.app.panel_rect(id);
        let strip = h.app.title_h();
        assert_eq!(strip > TITLE_H, size > 10, "{size} pt: the strip is {strip} high");
        // Between the new tab's button and the list of tabs: the strip's
        // empty part, away from the palette. Below the strip, the listing
        // right of the palette.
        let (x, right) = (r.right() - 250.0, r.right() - 100.0);
        for (at, open) in [(Pos2::new(x, r.top() + 4.0), true), (Pos2::new(x, r.top() + strip - 3.0), true), (Pos2::new(right, r.top() + strip + h.app.toolbar_h() + 200.0), false)] {
            h.key(Key::P, Modifiers::CTRL | Modifiers::SHIFT);
            assert!(matches!(h.app.overlay.popup, Some(Popup::Commands { .. })), "{size} pt: the palette opens");
            let palette = h.ctx.memory(|m| m.area_rect(egui::Id::new(("palette", "commands")))).expect("the palette");
            assert!(!palette.contains(at), "{size} pt: {at:?} is in the palette {palette:?}");
            h.click(at);
            assert_eq!(matches!(h.app.overlay.popup, Some(Popup::Commands { .. })), open, "{size} pt: a press at {at:?} (the strip ends at {})", r.top() + strip);
            h.app.overlay.popup = None;
            h.step(Vec::new());
        }
    }
}

/// A job's list of items stays in a low window at any font size, its first
/// item in sight: it holds no more rows than the window does (#544), where
/// a list higher than the window would run past its top, out of reach.
#[test]
fn a_jobs_list_of_items_stays_in_a_low_window_at_any_font_size() {
    use std::sync::{atomic::AtomicBool, Arc, Mutex};
    let mut h = Harness::new();
    // More items than the 12 rows the list holds.
    let dir = h.dir.0.clone();
    let item = |k: usize| crate::ops::Busy { path: dir.join(format!("item {k}.txt")), role: crate::ops::Role::CopyFrom, failed: false, total: 10, done: 5, active: true, item: k, cancel: false };
    let progress = crate::ops::Progress { busy: (0..15).map(item).collect(), ..Default::default() };
    h.app.jobs.push(crate::ops::Job { id: 544, kind: crate::ops::OpKind::Copy, count: 15, progress: Arc::new(Mutex::new(progress)), cancel: Arc::new(AtomicBool::new(false)) });
    // A frame of a window `high` high, what it drew kept.
    let step = |h: &mut Harness, high: f32| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, high))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        h.shapes = h.ctx.run(raw, |ctx| app.frame(ctx)).shapes;
    };
    fn first_item(s: &egui::Shape, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Text(t) if t.galley.text() == "item 0.txt" => out.push(t.galley.rect.translate(t.pos.to_vec2())),
            egui::Shape::Vec(v) => v.iter().for_each(|s| first_item(s, out)),
            _ => {}
        }
    }
    // Down to the lowest a window goes (320), and back.
    for size in [10, 11, 20] {
        h.app.opts.font_size = size as f32;
        for high in [680.0, 400.0, 320.0, 680.0] {
            h.app.job_list = Some(544);
            for _ in 0..3 {
                step(&mut h, high);
            }
            let screen = h.ctx.screen_rect();
            let list = h.ctx.memory(|m| m.area_rect(egui::Id::new(("job_items", 544u64)))).expect("the job's list");
            assert!(list.top() >= screen.top() - 0.01 && list.bottom() <= screen.bottom() + 0.01, "{size} pt in a window {high} high: the list {list:?}");
            let mut seen = Vec::new();
            h.shapes.iter().for_each(|c| first_item(&c.shape, &mut seen));
            assert!(seen.iter().any(|t| t.top() >= list.top() && t.bottom() <= list.bottom()), "{size} pt in a window {high} high: the first item {seen:?} in the list {list:?}");
        }
    }
    h.app.jobs.clear();
    h.step(Vec::new());
}

#[test]
fn a_click_elsewhere_then_one_on_the_listing_is_no_double_click() {
    let mut h = Harness::new();
    let dir = h.dir.0.join("dbl_area");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("a")).unwrap();
    // An empty sidebar: its every point is empty space.
    h.app.state.sidebar.hidden_sections = h.app.state.sidebar.sections().iter().map(|s| s.to_string()).collect();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let r = h.app.panel_rect(id);
    let side = Pos2::new(r.left() / 2.0, r.bottom() - 100.0);
    let empty = Pos2::new(r.center().x, r.bottom() - 100.0);
    let quick_click = |h: &mut Harness, p: Pos2| {
        h.move_to(p);
        h.button(true);
        h.button(false);
    };
    // The sidebar, then at once the empty part of the listing.
    quick_click(&mut h, side);
    quick_click(&mut h, empty);
    for _ in 0..30 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir, "not up");
    // Two clicks there: up.
    quick_click(&mut h, empty);
    quick_click(&mut h, empty);
    for _ in 0..30 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.panel(id).unwrap().tab().path.as_path(), dir.parent().unwrap(), "up");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_google_drive_submenu_opens_and_takes_clicks() {
    use crate::app::Popup;
    let mut h = Harness::new();
    h.app.overlay.popup = Some(Popup::Hamburger { pos: Pos2::new(10.0, 40.0), sel: 0, sub: None });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // Choosing Google Drive opens its menu beside the main one.
    h.app.overlay.popup = Some(Popup::Hamburger { pos: Pos2::new(10.0, 40.0), sel: 7, sub: Some(0) });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(matches!(h.app.overlay.popup, Some(Popup::Hamburger { sub: Some(_), .. })), "the submenu is open");
    // A press while it is open (this froze FileR once: a lock taken twice).
    h.move_to(Pos2::new(900.0, 600.0));
    h.button(true);
    h.button(false);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(h.app.overlay.popup.is_none(), "a click outside closes the menus");
}

#[test]
fn the_google_drive_submenu_without_room_at_the_right_opens_at_the_left() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let area = |h: &Harness, key: &str| h.ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key)))).unwrap();
    // A frame on a window `w` wide.
    let step = |h: &mut Harness, w: f32| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 680.0))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
    };
    // At the left of a wide window: at the right of the menu. Near its
    // right edge: at the left of the menu. In a window too narrow for
    // either: at the side with more room, at the window's edge.
    // Its items change while it is open, as when the status of Google Drive
    // (checked on a thread of its own) comes in: for a frame it is placed
    // for the width drawn before. The menus are read once they stay put.
    let installed = crate::gdrive_desktop::Status { exe: Some(PathBuf::from("GoogleDriveFS.exe")), running: true, drives: Vec::new() };
    for (w, x, way) in [(1100.0, 10.0, 0), (1100.0, 1000.0, 1), (480.0, 10.0, 2)] {
        *h.app.gdrive_status.lock().unwrap() = crate::gdrive_desktop::Status::default();
        h.app.overlay.popup = Some(Popup::Hamburger { pos: Pos2::new(x, 40.0), sel: 7, sub: Some(0) });
        for _ in 0..3 {
            step(&mut h, w);
        }
        *h.app.gdrive_status.lock().unwrap() = installed.clone();
        let mut last = None;
        let mut frames = 0;
        let (main, sub) = loop {
            step(&mut h, w);
            frames += 1;
            let now = (area(&h, "hamburger"), area(&h, "hamburger_gdrive"));
            if last == Some(now) {
                break now;
            }
            assert!(frames < 10, "the menus settle, in {w} at {x}: {now:?}");
            last = Some(now);
        };
        let at = format!("in {w} at {x}: {main:?} {sub:?}");
        match way {
            0 => assert!(sub.left() >= main.right() - 4.5, "at the right, {at}"),
            1 => assert!(sub.right() <= main.left() + 4.5, "at the left, {at}"),
            _ => {
                assert!(main.right() - 4.0 + sub.width() > w - 8.0 && main.left() + 4.0 - sub.width() < 4.0, "fits neither side, {at}");
                assert!((sub.right() - (w - 8.0)).abs() < 0.5, "at the right edge, {at}");
            }
        }
        assert!(sub.right() <= w - 8.0 + 0.5 && sub.left() >= 4.0 - 0.5, "in the window, {at}");
        h.app.overlay.popup = None;
        step(&mut h, w);
    }
}

/// A thread that panics holding the drives or the state of Google Drive
/// for desktop (shared with the thread that looks at them every few
/// seconds) leaves the lock poisoned: what it holds is still drawn (the
/// sidebar, the path bar, the Go palette, the Google Drive menu) and taken
/// up to date, and FileR does not fall over (#570).
#[test]
fn drives_poisoned_by_a_panic_are_still_drawn() {
    use crate::app::Popup;
    use crate::i18n::tr;
    use std::sync::{Arc, Mutex};
    fn count(s: &egui::Shape, text: &str) -> usize {
        match s {
            egui::Shape::Text(t) => usize::from(t.galley.text() == text),
            egui::Shape::Vec(v) => v.iter().map(|s| count(s, text)).sum(),
            _ => 0,
        }
    }
    let mut h = Harness::new();
    // Wide enough for the whole path in the path bar.
    let step = |h: &mut Harness| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(2400.0, 680.0))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        h.shapes = h.ctx.run(raw, |ctx| app.frame(ctx)).shapes;
    };
    let drawn = |h: &Harness, text: &str| h.shapes.iter().map(|c| count(&c.shape, text)).sum::<usize>();
    // The drive of the test's folder, by a name of the test's own; in locks
    // of their own, not those the app's thread keeps up to date.
    let letter = h.dir.0.to_string_lossy().chars().next().unwrap();
    let drive = crate::platform::DriveInfo { root: PathBuf::from(format!("{letter}:\\")), letter, label: "Poisoned".into(), kind: crate::platform::DriveKind::Fixed, total: 100 << 30, free: 40 << 30 };
    let name = format!("Poisoned ({letter}:)");
    h.app.drives = Arc::new(Mutex::new(vec![drive]));
    h.app.gdrive_status = Arc::new(Mutex::new(crate::gdrive_desktop::Status::default()));
    crate::background::poison(&h.app.drives);
    crate::background::poison(&h.app.gdrive_status);
    for _ in 0..3 {
        step(&mut h);
    }
    assert_eq!(drawn(&h, &name), 2, "in the sidebar and the path bar");
    assert!(h.text_drawn(&tr("place.gdrive")), "the sidebar offers Google Drive for desktop");
    h.app.overlay.popup = Some(Popup::GoTo { st: Default::default(), collapsed: Default::default(), nav: Default::default() });
    for _ in 0..3 {
        step(&mut h);
    }
    assert_eq!(drawn(&h, &name), 3, "in the Go palette too");
    h.app.overlay.popup = Some(Popup::Hamburger { pos: Pos2::new(10.0, 40.0), sel: 7, sub: Some(0) });
    for _ in 0..3 {
        step(&mut h);
    }
    assert!(h.text_drawn(&tr("gdrive.menu_install")), "the Google Drive menu as the state held says");
    let now = h.app.gdrive_status_now();
    assert_eq!(*h.app.gdrive_status.lock().unwrap_or_else(|e| e.into_inner()), now, "taken up to date");
}

#[test]
fn many_tabs_stay_clear_of_the_window_buttons() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    // Room for the tabs: up to the new-tab button, before the tab list and
    // the window buttons (46 each) at the right of the 1100-wide window.
    let end = 1100.0 - 46.0 * 3.0 - 34.0 - 40.0;
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    assert_eq!(h.app.strips[&id].1, 190.0, "a few tabs keep their full width");
    for _ in 0..42 {
        h.app.exec(Cmd::NewTab);
    }
    h.step(Vec::new());
    h.step(Vec::new());
    let (x, w, n) = h.app.strips[&id];
    assert_eq!(n, 44);
    assert_eq!(w, 36.0, "narrowed down to an icon");
    let active = h.app.panel(id).unwrap().active as f32;
    let right = x + active * (w + 2.0) + w;
    assert!(right <= end + 0.5, "the active tab ({right}) is shown before {end}");
    assert!(right > end - w, "scrolled to the active tab");
    // Back to the first tab: the strip scrolls to it.
    h.app.panel_mut(id).unwrap().active = 0;
    h.step(Vec::new());
    let (x0, _, _) = h.app.strips[&id];
    assert!(x0 > x, "scrolled back");
    assert!(x0 >= 0.0);
}

#[test]
fn locked_tabs_stay_open_and_open_folders_in_new_tabs() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_lock_app_{}", std::process::id()));
    let (a, b) = (dir.join("a"), dir.join("b"));
    std::fs::create_dir_all(&a).unwrap();
    std::fs::create_dir_all(&b).unwrap();
    let ctx = h.ctx.clone();
    let id = h.app.panels[0].id;
    let paths = |h: &Harness| -> Vec<PathBuf> { h.app.panel(id).unwrap().tabs.iter().map(|t| t.path.clone()).collect() };
    let set = |h: &mut Harness, list: &[&PathBuf], locked: usize, active: usize| {
        let p = h.app.panel_mut(id).unwrap();
        p.tabs = list.iter().map(|d| crate::tab::Tab::new(&ctx, (*d).clone(), crate::settings::ViewMode::Details)).collect();
        p.tabs[locked].locked = true;
        p.active = active;
    };
    // Closing every tab leaves the locked one; closing it does nothing.
    set(&mut h, &[&dir, &a, &b, &dir], 1, 2);
    h.app.exec(Cmd::CloseAllTabs);
    assert_eq!(paths(&h), vec![a.clone()]);
    h.app.exec(Cmd::CloseTab);
    h.app.exec(Cmd::ClosePanel);
    assert_eq!(paths(&h), vec![a.clone()]);
    // Closing the others keeps the active tab active.
    set(&mut h, &[&a, &b, &dir], 0, 2);
    h.app.exec(Cmd::CloseOtherTabs);
    assert_eq!(paths(&h), vec![a.clone(), dir.clone()]);
    assert_eq!(h.app.panel(id).unwrap().active, 1);
    // Closing the ones to the left of the locked one.
    set(&mut h, &[&b, &dir, &a], 2, 2);
    h.app.exec(Cmd::CloseLeftTabs);
    assert_eq!(paths(&h), vec![a.clone()]);
    // A move in the locked tab opens a new tab next to it.
    set(&mut h, &[&a, &dir], 0, 0);
    h.app.panel_mut(id).unwrap().tab_mut().navigate(b.clone());
    h.step(Vec::new());
    assert_eq!(paths(&h), vec![a.clone(), b.clone(), dir.clone()]);
    let p = h.app.panel(id).unwrap();
    assert_eq!(p.active, 1);
    assert!(!p.tabs[1].locked);
    assert_eq!(p.tabs[1].back, vec![a.clone()], "the new tab goes back to the locked one's folder");
    // Unlocked, it closes and moves again.
    h.app.panel_mut(id).unwrap().active = 0;
    h.app.exec(Cmd::ToggleTabLock);
    h.app.exec(Cmd::CloseTab);
    assert_eq!(paths(&h), vec![b.clone(), dir.clone()]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closed_tabs_open_again_in_their_place_last_closed_first() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_reopen_{}", std::process::id()));
    let (a, b, c) = (dir.join("a"), dir.join("b"), dir.join("c"));
    for d in [&a, &b, &c] {
        std::fs::create_dir_all(d).unwrap();
    }
    let ctx = h.ctx.clone();
    let id = h.app.panels[0].id;
    let p = h.app.panel_mut(id).unwrap();
    p.tabs = [&dir, &a, &b, &c].iter().map(|d| crate::tab::Tab::new(&ctx, (*d).clone(), crate::settings::ViewMode::Details)).collect();
    p.tabs[1].back = vec![dir.clone()];
    p.active = 1;
    h.step(Vec::new());
    h.app.closed_tabs.clear();
    // The tab closed last opens first, at its place, with its history.
    h.app.exec(Cmd::CloseTab);
    h.app.panel_mut(id).unwrap().active = 2;
    h.app.exec(Cmd::CloseTab);
    assert_eq!(tab_paths(&h, id), vec![dir.clone(), b.clone()]);
    h.key(egui::Key::T, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(tab_paths(&h, id), vec![dir.clone(), b.clone(), c.clone()]);
    assert_eq!(h.app.panel(id).unwrap().active, 2);
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(tab_paths(&h, id), vec![dir.clone(), a.clone(), b.clone(), c.clone()]);
    let p = h.app.panel(id).unwrap();
    assert_eq!(p.active, 1);
    assert_eq!(p.tabs[1].back, vec![dir.clone()], "the history comes back");
    // Nothing left to open: nothing happens.
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(tab_paths(&h, id).len(), 4);
    // Tabs closed together open again one by one; a folder gone is passed.
    h.app.exec(Cmd::CloseOtherTabs);
    assert_eq!(tab_paths(&h, id), vec![a.clone()]);
    std::fs::remove_dir(&c).unwrap();
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(tab_paths(&h, id), vec![a.clone(), b.clone()]);
    // The tabs of a panel closed open in the panel left.
    h.app.exec(Cmd::SplitRight);
    h.step(Vec::new());
    let right = h.app.active_panel;
    assert_ne!(right, id);
    h.app.panel_mut(right).unwrap().tab_mut().navigate(dir.clone());
    h.step(Vec::new());
    h.app.exec(Cmd::ClosePanel);
    assert_eq!(h.app.panels.len(), 1);
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(h.app.active_panel, id);
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn closing_and_opening_again_tabs_stay_in_their_window() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_reopen_win_{}", std::process::id()));
    let a = dir.join("a");
    std::fs::create_dir_all(&a).unwrap();
    let ctx = h.ctx.clone();
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![crate::tab::Tab::new(&ctx, dir.clone(), crate::settings::ViewMode::Details)];
    h.app.new_window(crate::tab::Tab::new(&ctx, a.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let other = h.app.wins.list[1].st.active_panel;
    h.app.closed_tabs.clear();
    // The last tab of the other window's only panel closes as in a window
    // alone: the home folder (this test's) shows.
    h.app.in_window(1, |s| s.exec(Cmd::CloseTab));
    assert_eq!(h.app.closed_tabs.len(), 1, "the tab closed");
    assert_eq!(tab_paths(&h, other), vec![h.home.path().to_path_buf()]);
    // Opened again in the main window, it comes there.
    h.app.exec(Cmd::ReopenClosedTab);
    assert_eq!(h.app.active_panel, main);
    assert_eq!(tab_paths(&h, main), vec![dir.clone(), a.clone()]);
    assert_eq!(tab_paths(&h, other).len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Folders for the tests of closed windows, removed when dropped.
struct ClosedDirs(PathBuf);

impl ClosedDirs {
    fn new(name: &str, subs: &[&str]) -> (Self, Vec<PathBuf>) {
        let dir = std::env::temp_dir().join(format!("filer_{name}_{}", std::process::id()));
        let list: Vec<PathBuf> = subs.iter().map(|s| dir.join(s)).collect();
        for d in &list {
            std::fs::create_dir_all(d).unwrap();
        }
        (Self(dir), list)
    }
}

impl Drop for ClosedDirs {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The tabs of the `k`-th closed item (newest first), a window.
fn closed_window_tabs(h: &Harness, k: usize) -> Vec<PathBuf> {
    let i = h.app.closed_tabs.len() - 1 - k;
    match &h.app.closed_tabs[i] {
        crate::app::Closed::Window(w) => w.tabs().map(|t| t.path.clone()).collect(),
        crate::app::Closed::Tab(_) => panic!("item {k} is a tab"),
    }
}

#[test]
fn a_closed_window_opens_again_as_it_was() {
    use crate::layout::Node;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_window", &["a", "b", "c", "gone"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    let main_tabs = tab_paths(&h, main);
    h.app.new_window(tab(&d[0]), crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    // Two panels side by side: [a, b] (b active) and [c, gone], the
    // right one active.
    h.app.in_window(1, |s| {
        let left = s.active_panel;
        let p = s.panel_mut(left).unwrap();
        p.tabs.push(tab(&d[1]));
        p.active = 1;
        p.tabs[1].back = vec![d[0].clone()];
        s.split(d[2].clone(), false);
        let right = s.active_panel;
        s.panel_mut(right).unwrap().tabs.push(tab(&d[3]));
        if let Node::Split { ratio, .. } = &mut s.root {
            *ratio = 0.3;
        }
    });
    h.app.closed_tabs.clear();
    let vid = h.app.wins.list[1].vid;
    h.app.close_window(&ctx, vid, false);
    assert_eq!(h.app.wins.list.len(), 1);
    assert_eq!(h.app.closed_tabs.len(), 1, "one item for the window");
    assert_eq!(closed_window_tabs(&h, 0), d.clone());
    // Opened again: a new window, as it was (a folder gone is left out).
    std::fs::remove_dir(&d[3]).unwrap();
    h.key(egui::Key::T, Modifiers::CTRL | Modifiers::SHIFT);
    assert!(h.app.closed_tabs.is_empty());
    assert_eq!(h.app.wins.list.len(), 2, "a new window");
    assert_eq!(tab_paths(&h, main), main_tabs, "this window is left as it was");
    let st = &h.app.wins.list[1].st;
    let Node::Split { vertical, ratio, a, b } = &st.root else { panic!("two panels") };
    assert!(!vertical);
    assert!((ratio - 0.3).abs() < 1e-6);
    let (&Node::Leaf(l), &Node::Leaf(r)) = (a.as_ref(), b.as_ref()) else { panic!("two panels") };
    assert_eq!(tab_paths(&h, l), vec![d[0].clone(), d[1].clone()]);
    assert_eq!(h.app.panel(l).unwrap().active, 1, "its active tab");
    assert_eq!(h.app.panel(l).unwrap().tabs[1].back, vec![d[0].clone()], "with its history");
    assert_eq!(tab_paths(&h, r), vec![d[2].clone()]);
    assert_eq!(st.active_panel, r, "its active panel");
}

#[test]
fn the_main_window_closing_is_kept_but_a_window_left_empty_is_not() {
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_main", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![tab(&d[0])];
    h.app.new_window(tab(&d[1]), crate::wins::Place::at([40, 40]));
    h.app.closed_tabs.clear();
    // The main window closes: the other one goes on in it, and the main
    // window's tabs are kept as a window.
    h.app.close_window(&ctx, egui::ViewportId::ROOT, false);
    assert_eq!(h.app.wins.list.len(), 1);
    assert_eq!(h.app.closed_tabs.len(), 1);
    assert_eq!(closed_window_tabs(&h, 0), vec![d[0].clone()]);
    // A window whose tabs were all dragged away leaves nothing.
    let vid = h.app.new_window(tab(&d[1]), crate::wins::Place::at([40, 40]));
    let other = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(other).unwrap().tabs.clear();
    h.app.close_window(&ctx, vid, false);
    assert_eq!(h.app.wins.list.len(), 1);
    assert_eq!(h.app.closed_tabs.len(), 1, "nothing more kept");
}

#[test]
fn the_main_window_closing_with_another_does_not_take_that_one_over() {
    use egui::ViewportId;
    // Window B (the last opened) and the main one asked to close together
    // (within the time the requests are gathered), in either order, with
    // window A staying.
    for main_first in [false, true] {
        let mut h = Harness::new();
        let (_dirs, d) = ClosedDirs::new(&format!("closing_together_{main_first}"), &["main", "a", "b"]);
        let ctx = h.ctx.clone();
        let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
        let main = h.app.panels[0].id;
        h.app.panel_mut(main).unwrap().tabs = vec![tab(&d[0])];
        h.app.new_window(tab(&d[1]), crate::wins::Place::at([40, 40]));
        let b = h.app.new_window(tab(&d[2]), crate::wins::Place::at([80, 80]));
        h.app.closed_tabs.clear();
        let asked = if main_first { [ViewportId::ROOT, b] } else { [b, ViewportId::ROOT] };
        for vid in asked {
            h.app.ask_close(vid);
        }
        std::thread::sleep(std::time::Duration::from_millis(250));
        // A frame of every window: the requests taken, the closed windows
        // removed.
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        let out = h.ctx.run(raw, |ctx| {
            app.frame(ctx);
            app.show_windows(ctx);
        });
        assert_eq!(h.app.wins.list.len(), 1, "main_first {main_first}");
        let commands = out.viewport_output.get(&ViewportId::ROOT).map(|v| v.commands.clone()).unwrap_or_default();
        assert!(!commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "FileR goes on: {commands:?}");
        let mut ids = Vec::new();
        h.app.root.leaves(&mut ids);
        let open: Vec<PathBuf> = ids.iter().flat_map(|id| tab_paths(&h, *id)).collect();
        assert_eq!(open, vec![d[1].clone()], "the main window took A over, not B (main_first {main_first})");
        assert_eq!(h.app.closed_tabs.len(), 2, "both closed windows kept (main_first {main_first})");
        let mut closed = vec![closed_window_tabs(&h, 0), closed_window_tabs(&h, 1)];
        closed.sort();
        assert_eq!(closed, vec![vec![d[2].clone()], vec![d[0].clone()]], "B's tabs and the main window's (main_first {main_first})");
    }
}

/// A real window standing for one of FileR's (a STATIC one: winit's need
/// an event loop) in the tests of where windows go: see-through, never
/// activated, with a taskbar button as FileR's (minimized, it goes off
/// the screen). Destroyed when dropped.
struct TestWindow(isize);

impl TestWindow {
    fn new(rect: (i32, i32, i32, i32)) -> Self {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let ex = WS_EX_APPWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE;
        let hwnd = unsafe { CreateWindowExW(ex, class.as_ptr(), std::ptr::null(), WS_OVERLAPPEDWINDOW, rect.0, rect.1, rect.2 - rect.0, rect.3 - rect.1, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) } as isize;
        assert_ne!(hwnd, 0);
        crate::platform::set_window_alpha(hwnd, 0);
        Self(hwnd)
    }

    fn show(&self, cmd: windows_sys::Win32::UI::WindowsAndMessaging::SHOW_WINDOW_CMD) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(self.0 as _, cmd);
        }
    }

    fn zoomed(&self) -> bool {
        unsafe { windows_sys::Win32::UI::WindowsAndMessaging::IsZoomed(self.0 as _) != 0 }
    }
}

impl Drop for TestWindow {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0 as _);
        }
    }
}

#[test]
fn a_window_opened_from_a_minimized_one_goes_by_where_that_one_goes_back_to() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let vid = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    // The window last in the foreground, minimized (off the screen).
    let other = TestWindow::new((300, 200, 940, 600));
    other.show(SW_SHOWMINNOACTIVE);
    assert!(crate::platform::window_rect(other.0).is_some_and(|(l, ..)| l < -10000));
    h.app.wins.list[1].st.hwnd = other.0;
    h.app.wins.last_focused = vid;
    h.app.open_window(h.dir.0.clone());
    let place = h.app.wins.list[2].place.expect("a place to go");
    assert_eq!(place.anchor, [300, 200], "below and right of where it goes back to");
    assert_eq!(place.offset, Vec2::splat(32.0));
    h.app.wins.list[1].st.hwnd = 0;
}

#[test]
fn the_main_window_takes_over_where_another_goes_back_to_maximized_and_full_screen_as_it_is() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SW_SHOWMINNOACTIVE, SW_SHOWNOACTIVATE};
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let home = h.dir.0.clone();
    let tab = || crate::tab::Tab::new(&ctx, home.clone(), crate::settings::ViewMode::Details);
    let main = TestWindow::new((100, 100, 740, 500));
    main.show(SW_SHOWNOACTIVATE);
    let rect = (300, 200, 940, 600);
    // How the other window is, what the main one is before, and how the
    // other one is set up.
    type SetUp = fn(&TestWindow);
    let cases: [(&str, bool, SetUp); 4] = [
        ("minimized", false, |w| w.show(SW_SHOWMINNOACTIVE)),
        ("maximized", false, |w| crate::platform::maximize_hidden(w.0)),
        ("full screen", false, |w| w.show(SW_SHOWNOACTIVATE)),
        ("normal, the main one full screen", true, |w| w.show(SW_SHOWNOACTIVATE)),
    ];
    for (case, main_full, set_up) in cases {
        let vid = h.app.new_window(tab(), crate::wins::Place::at([40, 40]));
        let other = TestWindow::new(rect);
        set_up(&other);
        h.app.hwnd = main.0;
        h.app.fullscreen = main_full;
        h.app.wins.list[1].st.hwnd = other.0;
        h.step(Vec::new());
        let full = case == "full screen";
        if full {
            // Full screen over its monitor: where it goes back to is known
            // from before.
            h.app.wins.list[1].st.fullscreen = true;
            unsafe {
                windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(other.0 as _, std::ptr::null_mut(), 0, 0, 1280, 800, 0x0010 | 0x0004);
            }
        }
        h.commands.clear();
        h.app.close_window(&ctx, egui::ViewportId::ROOT, false);
        assert_eq!(h.app.wins.list.len(), 1, "{case}");
        assert!(!h.app.wins.list.iter().any(|w| w.vid == vid));
        // Out of full screen first (winit does it once the frame is over),
        // then put there.
        h.step(Vec::new());
        let maximized = case == "maximized";
        assert_eq!(crate::platform::normal_place(main.0), Some((rect, maximized)), "{case}");
        assert_eq!(main.zoomed(), maximized, "{case}");
        assert_eq!(unsafe { IsIconic(main.0 as _) }, 0, "{case}");
        assert_eq!(h.app.fullscreen, full, "{case}");
        let sent: Vec<bool> = h.commands.iter().filter_map(|c| if let egui::ViewportCommand::Fullscreen(f) = c { Some(*f) } else { None }).collect();
        assert_eq!(sent, if full { vec![true] } else if main_full { vec![false] } else { vec![] }, "{case}");
        h.app.hwnd = 0;
        h.app.fullscreen = false;
        crate::platform::let_show(other.0);
    }
}

#[test]
fn a_window_restored_where_no_monitor_is_goes_where_a_new_one_would() {
    use crate::settings::{SavedNode, SavedTab, SavedWindow, ViewMode};
    let h = Harness::new();
    let tab = SavedTab { path: h.dir.0.clone(), view: ViewMode::Details, zoom: 0, locked: false };
    let saved = |pos_px: Option<[i32; 2]>, pos: Option<[f32; 2]>| SavedWindow { session: SavedNode::Panel { tabs: vec![tab.clone()], active: 0 }, pos, size: Some([900.0, 500.0]), pos_px, maximized: false };
    let far = [-100_000, -100_000];
    let state = State { windows: vec![saved(Some([200, 150]), None), saved(Some(far), None), saved(None, Some([-90_000.0, 5.0]))], ..Default::default() };
    let mut app = App::with_context(h.ctx.clone(), 0, Options::default(), state, None);
    assert_eq!(app.tab().path, h.home.path(), "the home folder (this test's)");
    assert_eq!(app.wins.list.len(), 4);
    assert_eq!(app.wins.list[1].place, Some(crate::wins::Place::at([200, 150])), "on a monitor: where it was");
    for i in [2, 3] {
        let place = app.wins.list[i].place.expect("a place");
        assert!(crate::platform::on_a_monitor(place.px(1.0), [900.0, 500.0]), "window {i} on a monitor: {place:?}");
    }
    assert!(!app.wins.list[1].focus_on_show, "restored behind the main window");
    // A closed window opened again, its monitor gone.
    let id = app.panels[0].id;
    app.add_window(crate::layout::Node::Leaf(id), id, Some(crate::wins::Place::at(far)), crate::wins::WINDOW_SIZE, false);
    let place = app.wins.list[4].place.expect("a place");
    assert!(crate::platform::on_a_monitor(place.px(1.0), [1100.0, 680.0]), "{place:?}");
}

#[test]
fn every_window_is_saved_where_it_goes_back_to() {
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWMINNOACTIVE;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let (a, b) = ((100, 100, 740, 500), (300, 200, 1000, 700));
    let main = TestWindow::new(a);
    let other = TestWindow::new(b);
    h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.app.hwnd = main.0;
    h.app.wins.list[1].st.hwnd = other.0;
    let ppp = h.ctx.pixels_per_point();
    let size = |r: (i32, i32, i32, i32)| [(r.2 - r.0) as f32 / ppp, (r.3 - r.1) as f32 / ppp];
    // The main window maximized, the other minimized.
    crate::platform::maximize_hidden(main.0);
    other.show(SW_SHOWMINNOACTIVE);
    h.app.save_all();
    let g = h.app.state.window.expect("the main window saved");
    assert_eq!((g.pos_px, g.size, g.maximized), (Some([a.0, a.1]), size(a), true));
    let w = &h.app.state.windows[0];
    assert_eq!((w.pos_px, w.size, w.maximized), (Some([b.0, b.1]), Some(size(b)), false));
    // Full screen, both: where each was before.
    crate::platform::let_show(main.0);
    crate::platform::put_window(main.0, a, false);
    crate::platform::put_window(other.0, b, false);
    h.step(Vec::new());
    h.app.fullscreen = true;
    h.app.wins.list[1].st.fullscreen = true;
    for w in [&main, &other] {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::SetWindowPos(w.0 as _, std::ptr::null_mut(), 0, 0, 1280, 800, 0x0010 | 0x0004);
        }
    }
    h.step(Vec::new());
    h.app.save_all();
    let g = h.app.state.window.expect("the main window saved");
    assert_eq!((g.pos_px, g.size, g.maximized), (Some([a.0, a.1]), size(a), false));
    let w = &h.app.state.windows[0];
    assert_eq!((w.pos_px, w.size, w.maximized), (Some([b.0, b.1]), Some(size(b)), false));
    // Closed, the other one is kept so too.
    let vid = h.app.wins.list[1].vid;
    h.app.close_window(&ctx, vid, false);
    match h.app.closed_tabs.last() {
        Some(crate::app::Closed::Window(w)) => assert_eq!((w.pos_px, w.size, w.maximized), (Some([b.0, b.1]), Some(Vec2::from(size(b))), false)),
        _ => panic!("the window kept"),
    }
    h.app.hwnd = 0;
    h.app.fullscreen = false;
}

#[test]
fn the_main_window_emptied_does_not_take_over_a_window_asked_to_close() {
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("emptied_heir", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    h.app.new_window(tab(&d[0]), crate::wins::Place::at([40, 40]));
    let b = h.app.new_window(tab(&d[1]), crate::wins::Place::at([80, 80]));
    // B asked to close, and before that is decided, the main window's last
    // tab goes.
    h.app.ask_close(b);
    h.app.panels[0].tabs.clear();
    h.app.wins.main_empty = true;
    h.step(Vec::new());
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.step(Vec::new());
    assert_eq!(h.app.wins.list.iter().filter(|w| !w.closing).count(), 1, "B closing");
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let open: Vec<PathBuf> = ids.iter().flat_map(|id| tab_paths(&h, *id)).collect();
    assert_eq!(open, vec![d[0].clone()], "the main window took A over");
}

#[test]
fn the_main_window_closing_does_not_take_over_a_window_asked_about() {
    use egui::ViewportId;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("asked_heir", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let b = h.app.new_window(tab(&d[1]), crate::wins::Place::at([80, 80]));
    let mut locked = tab(&d[0]);
    locked.locked = true;
    let a = h.app.new_window(locked, crate::wins::Place::at([40, 40]));
    let wait = |h: &mut Harness| {
        std::thread::sleep(std::time::Duration::from_millis(250));
        h.step(Vec::new());
    };
    // A (the last opened) asked about, as it closes with locked tabs.
    h.app.ask_close(a);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(a));
    // Meanwhile the main window closes alone: it takes B over, not A (the
    // question would go).
    h.app.ask_close(ViewportId::ROOT);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(a), "still asked about A");
    assert_eq!(h.app.wins.list.iter().map(|w| w.vid).collect::<Vec<_>>(), vec![ViewportId::ROOT, a]);
    assert!(!h.app.wins.list.iter().any(|w| w.vid == b));
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    assert_eq!(ids.iter().flat_map(|id| tab_paths(&h, *id)).collect::<Vec<_>>(), vec![d[1].clone()], "the main window took B over");
    // With no other window, it takes A over (and the question goes).
    h.app.ask_close(ViewportId::ROOT);
    wait(&mut h);
    assert_eq!(h.app.wins.list.len(), 1);
    assert!(h.app.overlay.close_prompt.is_none());
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    assert_eq!(ids.iter().flat_map(|id| tab_paths(&h, *id)).collect::<Vec<_>>(), vec![d[0].clone()]);
}

#[test]
fn a_window_waiting_to_be_asked_about_does_not_make_the_main_one_quit() {
    use egui::ViewportId;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("waiting_close", &["main", "b"]);
    let ctx = h.ctx.clone();
    let locked = |p: &PathBuf| {
        let mut t = crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
        t.locked = true;
        t
    };
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![locked(&d[0])];
    let b = h.app.new_window(locked(&d[1]), crate::wins::Place::at([40, 40]));
    let wait = |h: &mut Harness| {
        std::thread::sleep(std::time::Duration::from_millis(250));
        h.step(Vec::new());
    };
    h.commands.clear();
    // Alt+F4 in the main window: asked. Then in B: waits for that answer.
    h.app.ask_close(ViewportId::ROOT);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(ViewportId::ROOT));
    h.app.ask_close(b);
    wait(&mut h);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(ViewportId::ROOT));
    // Alt+F4 in the main window again, while asked: nothing more.
    h.app.ask_close(ViewportId::ROOT);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(ViewportId::ROOT));
    assert_eq!(h.app.wins.list.len(), 2);
    // Answered "move them and close": the answer is used (the main window
    // takes B over, with its locked tab), and FileR goes on.
    h.app.overlay.close_prompt = None;
    h.app.close_request = Some((ViewportId::ROOT, true));
    h.step(Vec::new());
    let mut prompts = 0;
    for _ in 0..4 {
        wait(&mut h);
        if h.app.overlay.close_prompt.is_some() {
            prompts += 1;
            h.app.overlay.close_prompt = None;
        }
    }
    assert_eq!(prompts, 0, "B taken over, not asked about");
    assert!(!h.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "FileR goes on: {:?}", h.commands);
    assert_eq!(h.app.wins.list.len(), 1);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let open: Vec<PathBuf> = ids.iter().flat_map(|id| tab_paths(&h, *id)).collect();
    assert_eq!(open, vec![d[1].clone(), d[0].clone()], "B's tab, and the main window's locked one moved there");
}

#[test]
fn a_window_asked_to_close_while_another_is_asked_about_is_asked_about_next() {
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("asked_next", &["a", "b"]);
    let ctx = h.ctx.clone();
    let locked = |p: &PathBuf| {
        let mut t = crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
        t.locked = true;
        t
    };
    let a = h.app.new_window(locked(&d[0]), crate::wins::Place::at([40, 40]));
    let b = h.app.new_window(locked(&d[1]), crate::wins::Place::at([80, 80]));
    h.app.ask_close(a);
    h.app.ask_close(b);
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.step(Vec::new());
    assert_eq!(h.app.overlay.close_prompt, Some(a));
    // A closed as answered: then asked about B.
    h.app.overlay.close_prompt = None;
    h.app.close_request = Some((a, false));
    h.step(Vec::new());
    std::thread::sleep(std::time::Duration::from_millis(250));
    h.step(Vec::new());
    assert_eq!(h.app.overlay.close_prompt, Some(b), "B's request kept");
    assert_eq!(h.app.wins.list.len(), 2);
}

#[test]
fn the_windows_waiting_to_be_asked_about_are_asked_about_one_by_one() {
    use egui::ViewportId;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("waiting_one_by_one", &["main", "a", "b"]);
    let ctx = h.ctx.clone();
    let locked = |p: &PathBuf| {
        let mut t = crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
        t.locked = true;
        t
    };
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![locked(&d[0])];
    let a = h.app.new_window(locked(&d[1]), crate::wins::Place::at([40, 40]));
    let b = h.app.new_window(locked(&d[2]), crate::wins::Place::at([80, 80]));
    let wait = |h: &mut Harness| {
        std::thread::sleep(std::time::Duration::from_millis(250));
        h.step(Vec::new());
    };
    h.commands.clear();
    h.app.ask_close(a);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(a));
    // Alt+F4 in the main window and in B while A is asked about: both wait.
    h.app.ask_close(ViewportId::ROOT);
    h.app.ask_close(b);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(a));
    // A closed as answered: the main window and B are asked about one by
    // one, not gathered together as all the windows closing.
    h.app.overlay.close_prompt = None;
    h.app.close_request = Some((a, false));
    h.step(Vec::new());
    for _ in 0..8 {
        h.step(Vec::new());
    }
    wait(&mut h);
    wait(&mut h);
    assert!(!h.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "FileR goes on: {:?}", h.commands);
    assert_eq!(h.app.overlay.close_prompt, Some(ViewportId::ROOT), "the main window asked about first");
    assert_eq!(h.app.wins.list.iter().filter(|w| !w.closing).map(|w| w.vid).collect::<Vec<_>>(), vec![ViewportId::ROOT, b]);
    // That answered (kept open): then B.
    h.app.overlay.close_prompt = None;
    wait(&mut h);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(b));
    assert!(!h.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)));
}

#[test]
fn the_main_window_taking_another_over_forgets_its_waiting_request() {
    use egui::ViewportId;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("waiting_adopted", &["main", "a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let locked = |p: &PathBuf| {
        let mut t = tab(p);
        t.locked = true;
        t
    };
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![locked(&d[0])];
    h.app.new_window(tab(&d[1]), crate::wins::Place::at([40, 40]));
    let b = h.app.new_window(locked(&d[2]), crate::wins::Place::at([80, 80]));
    let wait = |h: &mut Harness| {
        std::thread::sleep(std::time::Duration::from_millis(250));
        h.step(Vec::new());
    };
    h.commands.clear();
    h.app.ask_close(b);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(b));
    // Alt+F4 in the main window: it waits. Then its tabs go, and it takes A
    // over.
    h.app.ask_close(ViewportId::ROOT);
    wait(&mut h);
    assert_eq!(h.app.overlay.close_prompt, Some(b));
    h.app.panels[0].tabs.clear();
    h.app.wins.main_empty = true;
    h.step(Vec::new());
    assert_eq!(h.app.wins.list.len(), 2, "the main window took A over");
    // B answered "keep it open": the waiting request does not close what
    // the main window took over.
    h.app.overlay.close_prompt = None;
    for _ in 0..3 {
        wait(&mut h);
    }
    assert!(h.app.overlay.close_prompt.is_none());
    assert!(!h.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "FileR goes on: {:?}", h.commands);
    assert_eq!(h.app.wins.list.len(), 2);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    assert_eq!(ids.iter().flat_map(|id| tab_paths(&h, *id)).collect::<Vec<_>>(), vec![d[1].clone()]);
}

/// The item of the menu of the empty tab strip opening the closed tabs: after
/// "New tab", a separator and the tab menu's 15.
const STRIP_CLOSED: usize = 17;

#[test]
fn the_closed_tabs_menu_works_with_the_keys() {
    use crate::app::Popup;
    use egui::Key;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_menu_keys", &["x", "a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    let home = h.app.panel(main).unwrap().tab().path.clone();
    h.app.panel_mut(main).unwrap().tabs.push(tab(&d[0]));
    h.app.closed_tabs.clear();
    // A tab closed (x), then a window ([a, b]): the window is the newest.
    h.app.panel_mut(main).unwrap().active = 1;
    h.app.exec(Cmd::CloseTab);
    let vid = h.app.new_window(tab(&d[1]), crate::wins::Place::at([40, 40]));
    let other = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(other).unwrap().tabs.push(tab(&d[2]));
    h.app.close_window(&ctx, vid, false);
    assert_eq!(h.app.closed_tabs.len(), 2);
    let open = |h: &mut Harness| {
        h.app.overlay.popup = Some(Popup::StripMenu { panel: main, pos: Pos2::new(200.0, 80.0), sel: 0, subs: Vec::new() });
        h.step(Vec::new());
        h.step(Vec::new());
        // Down from "New tab" to the last item: the closed tabs.
        for _ in 0..STRIP_CLOSED {
            h.key(Key::ArrowDown, Modifiers::NONE);
        }
        h.key(Key::ArrowRight, Modifiers::NONE);
    };
    let subs = |h: &Harness| match &h.app.overlay.popup {
        Some(Popup::StripMenu { subs, .. }) => Some(subs.iter().map(|s| (s.sel, s.from)).collect::<Vec<_>>()),
        _ => None,
    };
    let c = STRIP_CLOSED;
    open(&mut h);
    assert_eq!(subs(&h), Some(vec![(0, c)]), "the list opens beside the menu");
    // Right on the window opens its tabs; Left closes them, then the list.
    h.key(Key::ArrowRight, Modifiers::NONE);
    assert_eq!(subs(&h), Some(vec![(0, c), (0, 0)]), "the window's menu");
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(subs(&h), Some(vec![(0, c)]));
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(subs(&h), Some(vec![]));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.popup.is_none());
    // One tab of the window (after "Restore window" and a separator): it
    // opens in this window and leaves the window's item.
    open(&mut h);
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(subs(&h), Some(vec![(0, c), (3, 0)]));
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.app.overlay.popup.is_none(), "the menus close");
    assert_eq!(tab_paths(&h, main), vec![home.clone(), d[2].clone()], "b opens after the active tab");
    assert_eq!(h.app.wins.list.len(), 1);
    assert_eq!(closed_window_tabs(&h, 0), vec![d[1].clone()]);
    // A tab closed alone: opens in this window.
    open(&mut h);
    h.key(Key::ArrowDown, Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(tab_paths(&h, main), vec![home.clone(), d[2].clone(), d[0].clone()]);
    assert_eq!(h.app.closed_tabs.len(), 1);
    // "Restore window": what is left of the window opens in a new one.
    open(&mut h);
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.app.closed_tabs.is_empty());
    assert_eq!(h.app.wins.list.len(), 2);
    let restored = h.app.wins.list[1].st.active_panel;
    assert_eq!(tab_paths(&h, restored), vec![d[1].clone()]);
    assert_eq!(tab_paths(&h, main).len(), 3, "this window is left as it was");
}

#[test]
fn the_closed_tabs_menu_takes_clicks() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_menu_clicks", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    h.app.closed_tabs.clear();
    let vid = h.app.new_window(tab(&d[0]), crate::wins::Place::at([40, 40]));
    let other = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(other).unwrap().tabs.push(tab(&d[1]));
    h.app.close_window(&ctx, vid, false);
    let rows = |h: &Harness, key: &str| -> Vec<Rect> { h.ctx.data(|m| m.get_temp(egui::Id::new(("dropdown_rows", key)))).unwrap() };
    let menu = |h: &mut Harness| {
        h.app.overlay.popup = Some(Popup::TabMenu { panel: main, tab: 0, pos: Pos2::new(100.0, 60.0), sel: 0, subs: Vec::new() });
        h.step(Vec::new());
        h.step(Vec::new());
        // The last item of the tab menu, then the window.
        let last = *rows(h, "tabmenu").last().unwrap();
        h.click(last.center());
        let window = rows(h, "closed_list")[0];
        h.click(window.center());
    };
    menu(&mut h);
    assert!(matches!(&h.app.overlay.popup, Some(Popup::TabMenu { subs, .. }) if subs.len() == 2), "the window's menu is open");
    // Its tab a.
    let before = tab_paths(&h, main).len();
    let a = rows(&h, "closed_window")[2];
    h.click(a.center());
    assert!(h.app.overlay.popup.is_none());
    assert_eq!(tab_paths(&h, main).len(), before + 1);
    assert_eq!(h.app.panel(main).unwrap().tab().path, d[0]);
    assert_eq!(closed_window_tabs(&h, 0), vec![d[1].clone()]);
    // A click outside closes every menu.
    menu(&mut h);
    h.click(Pos2::new(1000.0, 600.0));
    assert!(h.app.overlay.popup.is_none());
    assert_eq!(h.app.closed_tabs.len(), 1);
}

#[test]
fn a_closed_tabs_menu_without_room_at_the_right_opens_at_the_left() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_menu_left", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    h.app.closed_tabs.clear();
    let vid = h.app.new_window(tab(&d[0]), crate::wins::Place::at([40, 40]));
    let other = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(other).unwrap().tabs.push(tab(&d[1]));
    h.app.close_window(&ctx, vid, false);
    let area = |h: &Harness, key: &str| h.ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key)))).unwrap();
    // Near the right edge of the 1100-wide window.
    h.app.overlay.popup = Some(Popup::StripMenu { panel: main, pos: Pos2::new(1000.0, 80.0), sel: STRIP_CLOSED, subs: Vec::new() });
    h.step(Vec::new());
    h.step(Vec::new());
    h.key(egui::Key::ArrowRight, Modifiers::NONE);
    h.key(egui::Key::ArrowRight, Modifiers::NONE);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let (menu, list, window) = (area(&h, "stripmenu"), area(&h, "closed_list"), area(&h, "closed_window"));
    assert!(list.right() <= menu.left() + 4.5, "the list at the menu's left: {list:?} {menu:?}");
    assert!(window.right() <= list.left() + 4.5, "the window's tabs at the list's left: {window:?} {list:?}");
}

#[test]
fn a_menu_at_the_right_edge_keeps_its_frame_in_the_window() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let main = h.app.panels[0].id;
    let area = |h: &Harness, key: &str| h.ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key)))).unwrap();
    // The frame (margins and stroke) counts: 8 points from the right edge
    // of the 1100-wide window, as the bottom is.
    h.app.overlay.popup = Some(Popup::StripMenu { panel: main, pos: Pos2::new(1090.0, 80.0), sel: 0, subs: Vec::new() });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let menu = area(&h, "stripmenu");
    assert!((menu.right() - (1100.0 - 8.0)).abs() < 0.5, "8 points from the right edge: {menu:?}");
}

#[test]
fn a_closed_window_menu_wider_than_the_last_does_not_cover_the_list() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let long = "a_medium_folder_name_x";
    let (_dirs, d) = ClosedDirs::new("closed_menu_wider", &["a", "b", long]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    h.app.closed_tabs.clear();
    // Two closed windows: the newest with a tab of a long name.
    for (first, second) in [(&d[0], &d[1]), (&d[0], &d[2])] {
        let vid = h.app.new_window(tab(first), crate::wins::Place::at([40, 40]));
        let other = h.app.wins.list[1].st.active_panel;
        h.app.panel_mut(other).unwrap().tabs.push(tab(second));
        h.app.close_window(&ctx, vid, false);
    }
    let area = |h: &Harness, key: &str| h.ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key)))).unwrap();
    let step = |h: &mut Harness, w: f32, events: Vec<Event>| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 680.0))), time: Some(h.time), events, ..Default::default() };
        let app = &mut h.app;
        let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
    };
    let key = |h: &mut Harness, w: f32, k: egui::Key| {
        for pressed in [true, false] {
            step(h, w, vec![Event::Key { key: k, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }]);
        }
        step(h, w, Vec::new());
    };
    let (mut lefts, mut rights) = (0, 0);
    for w in (520..=1100).step_by(10) {
        let w = w as f32;
        // At the right edge: the list goes left, and so do the windows' tabs
        // when they fit there.
        h.app.overlay.popup = Some(Popup::StripMenu { panel: main, pos: Pos2::new(w - 20.0, 80.0), sel: STRIP_CLOSED, subs: Vec::new() });
        step(&mut h, w, Vec::new());
        step(&mut h, w, Vec::new());
        key(&mut h, w, egui::Key::ArrowRight);
        // The older window's tabs (short names) first, then the newer's.
        key(&mut h, w, egui::Key::ArrowDown);
        key(&mut h, w, egui::Key::ArrowRight);
        key(&mut h, w, egui::Key::ArrowLeft);
        key(&mut h, w, egui::Key::ArrowUp);
        key(&mut h, w, egui::Key::ArrowRight);
        for _ in 0..3 {
            step(&mut h, w, Vec::new());
        }
        assert!(matches!(&h.app.overlay.popup, Some(Popup::StripMenu { subs, .. }) if subs.len() == 2 && subs[1].from == 0), "the newer window's menu is open at {w}");
        let (list, window) = (area(&h, "closed_list"), area(&h, "closed_window"));
        let at = format!("at {w}: {list:?} {window:?}");
        // At the left when it fits there; else at the right when it fits
        // there (the left chosen for the older one's width is out of date).
        if list.left() + 4.0 - window.width() >= 4.0 - 0.5 {
            lefts += 1;
            assert!(window.right() <= list.left() + 4.5, "the window's tabs at the list's left {at}");
        } else if list.right() - 4.0 + window.width() <= w - 8.0 + 0.5 {
            rights += 1;
            assert!(window.left() >= list.right() - 4.5, "the window's tabs at the list's right {at}");
        }
        h.app.overlay.popup = None;
        step(&mut h, w, Vec::new());
    }
    assert!(lefts > 0 && rights > 0, "both ways were tried: {lefts} {rights}");
}

#[test]
fn a_closed_window_menu_opens_the_way_the_closed_tabs_menu_did() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("closed_menu_way", &["a", "b"]);
    let ctx = h.ctx.clone();
    let tab = |p: &PathBuf| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
    let main = h.app.panels[0].id;
    h.app.closed_tabs.clear();
    let vid = h.app.new_window(tab(&d[0]), crate::wins::Place::at([40, 40]));
    let other = h.app.wins.list[1].st.active_panel;
    h.app.panel_mut(other).unwrap().tabs.push(tab(&d[1]));
    h.app.close_window(&ctx, vid, false);
    let area = |h: &Harness, key: &str| h.ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key)))).unwrap();
    // A frame on a window `w` wide (the harness's is 1100).
    let step = |h: &mut Harness, w: f32, events: Vec<Event>| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w, 680.0))), time: Some(h.time), events, ..Default::default() };
        let app = &mut h.app;
        let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
    };
    let right = |h: &mut Harness, w: f32| {
        for pressed in [true, false] {
            step(h, w, vec![Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE }]);
        }
        step(h, w, Vec::new());
    };
    // The dropdown moves a menu left when it (with its frame) passes 8
    // points from the right edge.
    let fits_right = |x: f32, r: Rect, w: f32| x + r.width() <= w - 8.0 + 0.5;
    let fits_left = |x: f32, r: Rect| x - r.width() >= 4.0 - 0.5;
    let (mut lefts, mut rights, mut window_lefts, mut window_rights) = (0, 0, 0, 0);
    for (w, key) in [(1100.0, "stripmenu"), (1100.0, "tabmenu"), (520.0, "stripmenu"), (520.0, "tabmenu")] {
        for x in (0..=(w as i32 - 40)).step_by(20) {
            let pos = Pos2::new(x as f32, 80.0);
            h.app.overlay.popup = Some(if key == "tabmenu" {
                Popup::TabMenu { panel: main, tab: 0, pos, sel: 0, subs: Vec::new() }
            } else {
                Popup::StripMenu { panel: main, pos, sel: 0, subs: Vec::new() }
            });
            step(&mut h, w, Vec::new());
            step(&mut h, w, Vec::new());
            // The last item opens the closed tabs.
            let rows: Vec<Rect> = h.ctx.data(|m| m.get_temp(egui::Id::new(("dropdown_rows", key)))).unwrap();
            match &mut h.app.overlay.popup {
                Some(Popup::TabMenu { sel, .. } | Popup::StripMenu { sel, .. }) => *sel = rows.len() - 1,
                _ => panic!("the menu is open"),
            }
            step(&mut h, w, Vec::new());
            right(&mut h, w);
            right(&mut h, w);
            for _ in 0..3 {
                step(&mut h, w, Vec::new());
            }
            let subs = match &h.app.overlay.popup {
                Some(Popup::TabMenu { subs, .. } | Popup::StripMenu { subs, .. }) => subs.len(),
                _ => 0,
            };
            assert_eq!(subs, 2, "the window's menu is open in {key} at {x} of {w}");
            let (menu, list, window) = (area(&h, key), area(&h, "closed_list"), area(&h, "closed_window"));
            let at = format!("{key} at {x} of {w}: {menu:?} {list:?} {window:?}");
            // The list at the right when it fits there (also the first time
            // it shows); else at the left.
            if fits_right(menu.right() - 4.0, list, w) {
                rights += 1;
                assert!(list.left() >= menu.right() - 4.5, "the list at the menu's right, {at}");
                if fits_right(list.right() - 4.0, window, w) {
                    window_rights += 1;
                    assert!(window.left() >= list.right() - 4.5, "the window's tabs at the list's right, {at}");
                } else {
                    window_lefts += 1;
                    assert!(window.right() <= list.left() + 4.5, "the window's tabs at the list's left, {at}");
                }
            } else {
                lefts += 1;
                if fits_left(menu.left() + 4.0, list) {
                    assert!(list.right() <= menu.left() + 4.5, "the list at the menu's left, {at}");
                } else if menu.left() + 4.0 - list.width() - 4.0 > (w - 8.0 + 0.5) - (menu.right() - 4.0 + list.width()) {
                    assert!(list.left() <= 4.5, "the list at the window's left edge (more room there), {at}");
                } else {
                    assert!(list.right() >= w - 8.5, "the list at the window's right edge (more room there), {at}");
                }
                // The way the list went, when the window's tabs fit there;
                // else at its right (over the menu only, not over the list).
                if fits_left(list.left() + 4.0, window) {
                    window_lefts += 1;
                    assert!(window.right() <= list.left() + 4.5, "the window's tabs at the list's left, {at}");
                } else {
                    window_rights += 1;
                    assert!(window.left() >= list.right() - 4.5, "the window's tabs at the list's right, {at}");
                }
            }
            h.app.overlay.popup = None;
            step(&mut h, w, Vec::new());
        }
    }
    assert!(lefts > 0 && rights > 0 && window_lefts > 0 && window_rights > 0, "every way was tried: {lefts} {rights} {window_lefts} {window_rights}");
}

#[test]
fn a_right_click_on_the_empty_tab_strip_opens_its_menu() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    h.move_to(Pos2::new(r.center().x, r.top() + 20.0));
    for pressed in [true, false] {
        h.step(vec![Event::PointerButton { pos: h.pointer, button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
    }
    h.step(Vec::new());
    assert!(matches!(h.app.overlay.popup, Some(crate::app::Popup::StripMenu { panel, .. }) if panel == id));
}

#[test]
fn the_empty_tab_strip_menu_acts_on_the_active_tab() {
    use crate::app::Popup;
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("strip_menu_tab", &["a", "b", "c"]);
    let ctx = h.ctx.clone();
    let main = h.app.panels[0].id;
    {
        let p = h.app.panel_mut(main).unwrap();
        p.tabs = d.iter().map(|p| crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details)).collect();
        p.active = 1;
    }
    let rows = |h: &Harness| -> Vec<Rect> { h.ctx.data(|m| m.get_temp(egui::Id::new(("dropdown_rows", "stripmenu")))).unwrap() };
    // Item `i` of the menu clicked: as the tab menu's, after "New tab" and
    // a separator.
    let choose = |h: &mut Harness, i: usize| {
        h.app.overlay.popup = Some(Popup::StripMenu { panel: main, pos: Pos2::new(600.0, 40.0), sel: 0, subs: Vec::new() });
        h.step(Vec::new());
        h.step(Vec::new());
        let r = rows(h);
        assert_eq!(r.len(), STRIP_CLOSED + 1, "the tab menu's items, then the closed tabs");
        h.click(r[i].center());
    };
    let (left, right, duplicate, lock, close, others, all) = (2, 3, 5, 8, 10, 11, 14);
    let active = |h: &Harness| h.app.panel(main).unwrap().active;
    choose(&mut h, right);
    assert!(h.app.overlay.popup.is_none());
    assert_eq!(tab_paths(&h, main), vec![d[0].clone(), d[2].clone(), d[1].clone()], "b, the active tab, moved right");
    assert_eq!(active(&h), 2);
    // At the right end, as in the tab menu, "Move right" is off.
    choose(&mut h, right);
    assert!(h.app.overlay.popup.is_some(), "an item off takes no click");
    assert_eq!(tab_paths(&h, main), vec![d[0].clone(), d[2].clone(), d[1].clone()]);
    choose(&mut h, left);
    assert_eq!(tab_paths(&h, main), vec![d[0].clone(), d[1].clone(), d[2].clone()]);
    assert_eq!(active(&h), 1);
    choose(&mut h, lock);
    assert!(h.app.panel(main).unwrap().tabs[1].locked, "b locked");
    // A locked tab is not closed.
    choose(&mut h, close);
    assert!(h.app.overlay.popup.is_some());
    assert_eq!(tab_paths(&h, main).len(), 3);
    choose(&mut h, others);
    assert_eq!(tab_paths(&h, main), vec![d[1].clone()], "all but b closed");
    choose(&mut h, duplicate);
    assert_eq!(tab_paths(&h, main), vec![d[1].clone(), d[1].clone()]);
    assert_eq!(active(&h), 1);
    // The locked tab stays.
    choose(&mut h, all);
    assert_eq!(tab_paths(&h, main), vec![d[1].clone()]);
}

#[test]
fn only_the_tab_menu_tells_the_double_click_of_the_lock() {
    use crate::app::Popup;
    fn texts(s: &egui::Shape, at: Rect, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) if at.contains(t.visual_bounding_rect().center()) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, at, out)),
            _ => {}
        }
    }
    let mut h = Harness::new();
    let main = h.app.panels[0].id;
    let double = crate::i18n::tr("key.double_click");
    // The texts of the lock's row: after the moves, the copies and their
    // separators, at 6 in the tab menu and 8 in the strip's.
    let lock_row = |h: &mut Harness, popup: Popup, key: &str, i: usize| {
        h.app.overlay.popup = Some(popup);
        h.step(Vec::new());
        h.step(Vec::new());
        let rows: Vec<Rect> = h.ctx.data(|m| m.get_temp(egui::Id::new(("dropdown_rows", key)))).unwrap();
        let mut out = Vec::new();
        for c in &h.shapes {
            texts(&c.shape, rows[i], &mut out);
        }
        h.app.overlay.popup = None;
        h.step(Vec::new());
        out
    };
    let pos = Pos2::new(300.0, 60.0);
    let tab = lock_row(&mut h, Popup::TabMenu { panel: main, tab: 0, pos, sel: 0, subs: Vec::new() }, "tabmenu", 6);
    assert!(tab.contains(&crate::i18n::tr("cmd.toggle_tab_lock")), "the lock's row: {tab:?}");
    assert!(tab.contains(&double), "the tab menu tells the double click: {tab:?}");
    let strip = lock_row(&mut h, Popup::StripMenu { panel: main, pos, sel: 0, subs: Vec::new() }, "stripmenu", 8);
    assert_eq!(strip, vec![crate::i18n::tr("cmd.toggle_tab_lock")], "the strip's menu tells no key for the lock");
}

/// Where Work Folders' extension is kept out without being listed (#3), the
/// options count it and say so, and its row among the ignored extensions
/// switches between keeping it out and loading it.
#[test]
fn work_folders_kept_out_automatically_is_told_and_switched_in_the_options() {
    use crate::app::Popup;
    use crate::i18n::{tr, trf};
    use crate::shell_block::WORK_FOLDERS;
    fn find(s: &egui::Shape, wanted: &dyn Fn(&str) -> bool) -> Option<Rect> {
        match s {
            egui::Shape::Text(t) if wanted(t.galley.text()) => Some(t.visual_bounding_rect()),
            egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, wanted)),
            _ => None,
        }
    }
    fn shown(h: &Harness, text: &str) -> Option<Rect> {
        h.shapes.iter().find_map(|c| find(&c.shape, &|t| t == text))
    }
    let mut h = Harness::new();
    let title = tr("opt.ignored_extensions");
    // The DLL's name is only in the description of the options' row: the row
    // is found by it when the description tells the DLL kept out.
    let mut st = crate::palette::PaletteState::default();
    st.query = WORK_FOLDERS.to_lowercase();
    h.app.overlay.popup = Some(Popup::Options { st, choice: None });
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(shown(&h, &title).is_none(), "nothing kept out: not told");
    // As where the extension is installed and Work Folders is not set up.
    h.app.work_folders_unused = true;
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(shown(&h, &title).is_some(), "the row tells the DLL kept out");
    assert!(shown(&h, &trf("ignored.count", &[("count", &1)])).is_some(), "the row counts it");
    assert!(shown(&h, &tr("ignored.none")).is_none(), "the row counts it");
    // First in the description, which is cut to one line.
    let note = trf("ignored.automatic_note", &[("name", &WORK_FOLDERS)]);
    assert!(h.shapes.iter().any(|c| find(&c.shape, &|t| t.starts_with(&note)).is_some()), "the description tells it first");

    // No lookup of the registered extensions, nor of their menu items.
    h.app.ext_scan = Some(Default::default());
    h.app.overlay.popup = Some(Popup::IgnoredExtensions { st: Default::default(), probed: true });
    h.step(Vec::new());
    h.step(Vec::new());
    let automatic = trf("ignored.automatic", &[("name", &WORK_FOLDERS)]);
    let loaded = trf("ignored.loaded", &[("name", &WORK_FOLDERS)]);
    assert_eq!(h.app.ignored_dlls(), [WORK_FOLDERS.to_lowercase()]);
    assert!(shown(&h, &loaded).is_none());
    let at = shown(&h, &automatic).expect("the row of the DLL kept out automatically");
    h.click(at.center());
    assert!(h.app.opts.load_work_folders_extension, "selecting it loads it");
    assert!(h.app.ignored_dlls().is_empty());
    assert!(shown(&h, &automatic).is_none());
    let at = shown(&h, &loaded).expect("a row to keep it out automatically again");
    h.click(at.center());
    assert!(!h.app.opts.load_work_folders_extension, "selecting that keeps it out again");
    assert!(shown(&h, &automatic).is_some());
    // Listed by the user: listed as any other DLL, with no row of its own.
    h.app.opts.ignored_shell_extensions = vec![WORK_FOLDERS.to_string()];
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(shown(&h, &automatic).is_none() && shown(&h, &loaded).is_none());
    assert!(shown(&h, WORK_FOLDERS).is_some());
    assert_eq!(h.app.ignored_dlls(), [WORK_FOLDERS.to_lowercase()]);

    // Loaded by choice: something to reset only where it would be kept out.
    let reset = crate::theme::glyph::RESET.to_string();
    h.app.opts.ignored_shell_extensions.clear();
    h.app.opts.load_work_folders_extension = true;
    let mut st = crate::palette::PaletteState::default();
    st.query = title.to_lowercase();
    h.app.overlay.popup = Some(Popup::Options { st, choice: None });
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(shown(&h, &title).is_some() && shown(&h, &reset).is_some(), "loaded where it would be kept out: reset to keep it out");
    h.app.work_folders_unused = false;
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(shown(&h, &title).is_some() && shown(&h, &tr("ignored.none")).is_some());
    assert!(shown(&h, &reset).is_none(), "nothing kept out either way: nothing to reset");
}

#[test]
fn up_in_the_goto_palette_chooses_the_folder_it_came_from() {
    let mut h = Harness::new();
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("filer_goto_up_{}", std::process::id()));
    let _remove = Remove(dir.clone());
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let mut st = crate::palette::PaletteState::default();
    st.query = format!("{}\\", dir.join("c").display());
    h.app.overlay.popup = Some(crate::app::Popup::GoTo { st, collapsed: Default::default(), nav: Default::default() });
    h.step(Vec::new());
    h.key(egui::Key::ArrowUp, Modifiers::ALT);
    let goto = |h: &Harness| match &h.app.overlay.popup {
        Some(crate::app::Popup::GoTo { st, nav, .. }) => (st.query.clone(), st.sel, nav.select.clone()),
        _ => panic!("the palette is open"),
    };
    assert_eq!(goto(&h).0, format!("{}\\", dir.display()));
    let start = std::time::Instant::now();
    while goto(&h).2.is_some() && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step(Vec::new());
    }
    h.step(Vec::new());
    assert_eq!(goto(&h).1, 2, "\"c\" is chosen once the listing is read");
    // A folder the listing does not have is forgotten.
    if let Some(crate::app::Popup::GoTo { nav, .. }) = &mut h.app.overlay.popup {
        nav.select = Some(dir.join("gone"));
    }
    h.step(Vec::new());
    assert_eq!(goto(&h).2, None);
    assert_eq!(goto(&h).1, 2);
    // Names are compared regardless of case, as Windows has them.
    if let Some(crate::app::Popup::GoTo { nav, .. }) = &mut h.app.overlay.popup {
        nav.select = Some(dir.join("B"));
    }
    h.step(Vec::new());
    assert_eq!(goto(&h).1, 1);
}

#[test]
fn tab_and_ctrl_enter_in_the_goto_palette_take_folders_only() {
    let mut h = Harness::new();
    struct Remove(PathBuf);
    impl Drop for Remove {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let dir = std::env::temp_dir().join(format!("filer_goto_file_{}", std::process::id()));
    let _remove = Remove(dir.clone());
    std::fs::create_dir_all(dir.join("a")).unwrap();
    std::fs::write(dir.join("b.txt"), "b").unwrap();
    let query = format!("{}\\", dir.display());
    let mut st = crate::palette::PaletteState::default();
    st.query = query.clone();
    h.app.overlay.popup = Some(crate::app::Popup::GoTo { st, collapsed: Default::default(), nav: Default::default() });
    let start = std::time::Instant::now();
    while h.app.goto_list.as_ref().is_none_or(|g| g.slot.lock().unwrap().is_none()) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step(Vec::new());
    }
    h.step(Vec::new());
    let choose = |h: &mut Harness, i: usize| {
        if let Some(crate::app::Popup::GoTo { st, .. }) = &mut h.app.overlay.popup {
            st.select(i);
        }
        h.step(Vec::new());
    };
    let query_now = |h: &Harness| match &h.app.overlay.popup {
        Some(crate::app::Popup::GoTo { st, .. }) => st.query.clone(),
        _ => panic!("the palette is open"),
    };
    // The file (folders first): neither browses into it nor opens a panel.
    let panels = h.app.panels.len();
    choose(&mut h, 1);
    h.key(egui::Key::Tab, Modifiers::NONE);
    assert_eq!(query_now(&h), query, "Tab on a file");
    h.key(egui::Key::Enter, Modifiers::COMMAND);
    assert_eq!(query_now(&h), query, "Ctrl+Enter on a file");
    assert_eq!(h.app.panels.len(), panels, "no panel for a file");
    // The folder: Tab browses into it.
    choose(&mut h, 0);
    h.key(egui::Key::Tab, Modifiers::NONE);
    assert_eq!(query_now(&h), format!("{}\\", dir.join("a").display()));
}

#[test]
fn double_clicking_a_tab_toggles_its_lock() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    let (x, _, _) = h.app.strips[&id];
    let at = Pos2::new(x + 60.0, 20.0);
    h.move_to(at);
    for _ in 0..2 {
        h.button(true);
        h.button(false);
    }
    h.step(Vec::new());
    assert!(h.app.panel(id).unwrap().tab().locked, "locked by a double click");
    // Right after it (egui counts these clicks as triple ones).
    for _ in 0..2 {
        h.button(true);
        h.button(false);
    }
    h.step(Vec::new());
    assert!(!h.app.panel(id).unwrap().tab().locked, "unlocked by another");
}

#[test]
fn quit_saves_the_session_as_closing_all_windows_does() {
    let mut h = Harness::new();
    h.step(Vec::new());
    h.app.state.session = None;
    h.app.exec(crate::commands::Cmd::Quit);
    assert!(h.app.state.session.is_some(), "the windows are saved for the next start");
}

/// A job that runs until told it is done (`finished`), as a copy: its
/// progress, and whether it was cancelled.
fn job_running(h: &mut Harness) -> (std::sync::Arc<std::sync::Mutex<crate::ops::Progress>>, std::sync::Arc<std::sync::atomic::AtomicBool>) {
    let progress = std::sync::Arc::new(std::sync::Mutex::new(crate::ops::Progress::default()));
    let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    h.app.jobs.push(crate::ops::Job { id: u64::MAX, kind: crate::ops::OpKind::Copy, count: 1, progress: progress.clone(), cancel: cancel.clone() });
    (progress, cancel)
}

impl Harness {
    /// FileR was told to end (its main window to close) in the frames
    /// stepped.
    fn quit_sent(&self) -> bool {
        self.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close))
    }

    /// Steps once the requests to close sent with one another are taken
    /// (`CLOSE_GATHER` after the first).
    fn after_gather(&mut self) {
        std::thread::sleep(std::time::Duration::from_millis(250));
        self.step(Vec::new());
        self.step(Vec::new());
    }

    /// The dialog `id` was drawn (in the main window) in the last frame.
    fn dialog_shown(&self, id: &str) -> bool {
        use egui::{Id, LayerId, Order};
        self.ctx.memory(|m| m.areas().visible_last_frame(&LayerId::new(Order::Foreground, Id::new(id))))
    }

    /// Steps a moment: a dialog just come up unasked (or in place of
    /// another) takes clicks then, and Enter (#575).
    fn settle_dialog(&mut self) {
        for _ in 0..40 {
            self.step(Vec::new());
        }
    }

    /// The last frame stepped drew `text` (as one piece).
    fn text_drawn(&self, text: &str) -> bool {
        self.text_rect(text).is_some()
    }

    /// Where the last frame stepped drew `text` (as one piece).
    fn text_rect(&self, text: &str) -> Option<egui::Rect> {
        fn find(s: &egui::Shape, text: &str) -> Option<egui::Rect> {
            match s {
                egui::Shape::Text(t) if t.galley.text() == text => Some(t.galley.rect.translate(t.pos.to_vec2())),
                egui::Shape::Vec(v) => v.iter().find_map(|s| find(s, text)),
                _ => None,
            }
        }
        self.shapes.iter().find_map(|c| find(&c.shape, text))
    }

    /// Where the last frame stepped drew `text` (as one piece), each time.
    fn text_rects(&self, text: &str) -> Vec<egui::Rect> {
        fn find(s: &egui::Shape, text: &str, out: &mut Vec<egui::Rect>) {
            match s {
                egui::Shape::Text(t) if t.galley.text() == text => out.push(t.galley.rect.translate(t.pos.to_vec2())),
                egui::Shape::Vec(v) => v.iter().for_each(|s| find(s, text, out)),
                _ => {}
            }
        }
        let mut out = Vec::new();
        self.shapes.iter().for_each(|c| find(&c.shape, text, &mut out));
        out
    }
}

/// FileR asked to close while a job runs asks first (the job, ended with
/// FileR, would leave its target half written), whichever way it is asked:
/// the close button, Alt+F4 or WM_CLOSE of its only window, the quit
/// command, every window at once (the taskbar), or the last window once
/// the other closed alone (the job going on). Asked again meanwhile, it
/// still asks. Not closed, the job goes on, and FileR once it is done; with
/// no job, it closes as ever (#553).
#[test]
fn closing_while_a_job_runs_asks_first_whichever_way_it_closes() {
    use egui::{Key, ViewportId};
    use std::sync::atomic::Ordering::Relaxed;
    for way in ["only window", "quit command", "every window", "last window"] {
        let mut h = Harness::new();
        let ctx = h.ctx.clone();
        let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
        let (progress, cancel) = job_running(&mut h);
        let b = matches!(way, "every window" | "last window").then(|| h.app.new_window(tab, crate::wins::Place::at([40, 40])));
        h.step(Vec::new());
        if let (Some(b), "last window") = (b, way) {
            h.app.ask_close(b);
            h.after_gather();
            assert!(!h.dialog_shown("jobs_close"), "{way}: another window closing alone is not asked about");
            assert_eq!(h.app.wins.list.iter().filter(|w| !w.closing).count(), 1, "{way}: it closes");
            assert!(!h.quit_sent() && !cancel.load(Relaxed), "{way}: FileR and the job go on");
        }
        h.app.state.session = None;
        h.commands.clear();
        let ask = |h: &mut Harness| {
            match (way, b) {
                ("quit command", _) => h.app.exec(Cmd::Quit),
                ("every window", Some(b)) => {
                    h.app.ask_close(b);
                    h.app.ask_close(ViewportId::ROOT);
                }
                _ => h.app.ask_close(ViewportId::ROOT),
            }
            h.after_gather();
        };
        ask(&mut h);
        assert!(h.dialog_shown("jobs_close"), "{way}: asked");
        assert!(!h.quit_sent(), "{way}: FileR goes on: {:?}", h.commands);
        assert!(h.app.state.session.is_none(), "{way}: not saved as at exit");
        assert!(!cancel.load(Relaxed), "{way}: the job goes on");
        if way == "every window" {
            assert_eq!(h.app.wins.list.iter().filter(|w| !w.closing).count(), 2, "{way}: every window stays");
        }
        ask(&mut h);
        assert!(h.dialog_shown("jobs_close") && !h.quit_sent(), "{way}: asked again, still asking");
        // Not closed: the job goes on, and FileR once it is done.
        h.key(Key::Escape, Modifiers::NONE);
        assert!(!h.dialog_shown("jobs_close"), "{way}: answered");
        progress.lock().unwrap().finished = true;
        assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()), "{way}: the job done");
        h.step(Vec::new());
        assert!(!h.quit_sent() && !cancel.load(Relaxed), "{way}: not closed, nor the job cancelled");
        // No job: closed at once, saved.
        ask(&mut h);
        assert!(h.quit_sent() && h.app.state.session.is_some(), "{way}: no job: closed, saved");
        assert!(!h.dialog_shown("jobs_close"), "{way}: not asked");
    }
}

/// Asked as FileR closes while a job runs: closed once it is done (told
/// meanwhile that FileR waits), the job cancelled and closed once it has
/// cleaned up (its `finished` comes only then), or not closed, then or as
/// it waits (Escape: not the last button there, which cancels). Waiting,
/// every window is saved at once (should FileR be ended meanwhile), and
/// again as it closes (#553).
#[test]
fn closing_while_a_job_runs_waits_for_it_cancels_it_or_stays_as_answered() {
    use egui::{Key, ViewportId};
    use std::sync::atomic::Ordering::Relaxed;
    for answer in ["wait", "cancel", "keep", "wait, then keep"] {
        let mut h = Harness::new();
        let (progress, cancel) = job_running(&mut h);
        h.step(Vec::new());
        h.app.state.session = None;
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        assert!(h.dialog_shown("jobs_close"), "{answer}: asked");
        match answer {
            "cancel" => {
                h.key(Key::ArrowRight, Modifiers::NONE);
                h.key(Key::Enter, Modifiers::NONE);
            }
            "keep" => h.key(Key::Escape, Modifiers::NONE),
            _ => h.key(Key::Enter, Modifiers::NONE),
        }
        assert_eq!(h.app.state.session.is_some(), answer != "keep", "{answer}: saved as answered");
        h.app.state.session = None;
        if answer == "wait, then keep" {
            h.key(Key::Escape, Modifiers::NONE);
        }
        let kept = answer.ends_with("keep");
        // A while later, the job still running (or cleaning up).
        for _ in 0..5 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent(), "{answer}: not while the job runs: {:?}", h.commands);
        assert_eq!(cancel.load(Relaxed), answer == "cancel", "{answer}: the job cancelled");
        assert_eq!(h.dialog_shown("jobs_close"), !kept, "{answer}: told FileR waits for it");
        assert!(h.app.state.session.is_none(), "{answer}: not saved as at exit yet");
        progress.lock().unwrap().finished = true;
        assert_eq!(step_for(&mut h, 2.0, |h| h.quit_sent()), !kept, "{answer}: closed once the job is done");
        assert_eq!(h.app.state.session.is_some(), !kept, "{answer}: saved as at exit");
        assert!(h.app.jobs.is_empty(), "{answer}");
        assert!(!h.dialog_shown("jobs_close"), "{answer}");
    }
}

/// "Close When Done" clicked twice: the second click answers nothing,
/// whatever came under it as FileR tells it waits ("Cancel and Close" with
/// a larger font, "Don't Close" with a smaller one); a moment later, a
/// click answers (#553).
#[test]
fn close_when_done_clicked_twice_does_not_cancel_the_jobs() {
    use crate::i18n::tr;
    use crate::overlay::CloseStage;
    use egui::ViewportId;
    use std::sync::atomic::Ordering::Relaxed;
    let stage = |h: &Harness| h.app.overlay.jobs_close.as_ref().map(|c| c.stage);
    for size in [7, 10, 14, 20] {
        let mut h = Harness::new();
        h.app.opts.font_size = size as f32;
        let (_progress, cancel) = job_running(&mut h);
        h.step(Vec::new());
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        for _ in 0..40 {
            h.step(Vec::new());
        }
        let wait = h.text_rect(&tr("close_jobs.wait")).expect("asked");
        // At its end: where "Cancel and Close" comes with a larger font.
        let at = egui::pos2(wait.right() - 4.0, wait.center().y);
        h.click(at);
        assert_eq!(stage(&h), Some(CloseStage::Waiting), "{size}pt: told it waits");
        h.click(at);
        assert_eq!(stage(&h), Some(CloseStage::Waiting), "{size}pt: the second click answers nothing");
        assert!(!cancel.load(Relaxed), "{size}pt: not cancelled");
        for _ in 0..40 {
            h.step(Vec::new());
        }
        let c = h.text_rect(&tr("close_jobs.cancel")).expect("told it waits");
        h.click(c.center());
        assert_eq!(stage(&h), Some(CloseStage::Cancelling), "{size}pt: a moment later, a click answers");
        assert!(cancel.load(Relaxed), "{size}pt");
        h.app.jobs.clear();
    }
}

/// Waiting for a job as FileR closes, or for its cleaning up once
/// cancelled, "Close Now" asks first, saying what may be left; "Keep
/// Waiting" (the focus) or Escape goes back to waiting, FileR still
/// closing. "Close" ends FileR at once, saved, the job told to stop but not
/// waited for: one that never ends (stuck on a drive, say) does not keep
/// FileR open (#560).
#[test]
fn closing_now_ends_filer_without_waiting_for_the_jobs() {
    use crate::i18n::tr;
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    use std::sync::atomic::Ordering::Relaxed;
    let dialog = |h: &Harness| h.app.overlay.jobs_close.as_ref().map(|c| c.dialog());
    for waiting_for in ["the job", "its cleaning up"] {
        let mut h = Harness::new();
        let (_progress, cancel) = job_running(&mut h);
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        // "Close Now" is the last button, the focus on the first.
        let (stage, to_now) = if waiting_for == "the job" {
            h.key(Key::Enter, Modifiers::NONE);
            (CloseStage::Waiting, Key::ArrowLeft)
        } else {
            h.key(Key::ArrowRight, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
            (CloseStage::Cancelling, Key::ArrowRight)
        };
        assert_eq!(dialog(&h), Some((stage, false)), "{waiting_for}");
        assert!(h.text_drawn(&tr("close_jobs.now")), "{waiting_for}: offered");
        let ask_now = |h: &mut Harness| {
            h.key(to_now, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
        };
        for back in [Key::Enter, Key::Escape] {
            ask_now(&mut h);
            assert_eq!(dialog(&h), Some((stage, true)), "{waiting_for}: asked first");
            assert!(h.dialog_shown("jobs_close") && h.text_drawn(&tr("close_jobs.now_asked")), "{waiting_for}: told what may be left");
            assert!(h.text_drawn(&tr("close_jobs.back")), "{waiting_for}");
            h.key(back, Modifiers::NONE);
            assert_eq!(dialog(&h), Some((stage, false)), "{waiting_for}, {back:?}: back to waiting");
            for _ in 0..5 {
                h.step(Vec::new());
            }
            assert!(h.dialog_shown("jobs_close") && h.text_drawn(&tr("close_jobs.now")), "{waiting_for}, {back:?}: told FileR waits");
            assert!(!h.quit_sent(), "{waiting_for}, {back:?}: not closed: {:?}", h.commands);
            assert_eq!(cancel.load(Relaxed), stage == CloseStage::Cancelling, "{waiting_for}, {back:?}: the job as it was");
        }
        // Closed now.
        h.app.state.session = None;
        ask_now(&mut h);
        h.key(Key::ArrowLeft, Modifiers::NONE);
        h.key(Key::Enter, Modifiers::NONE);
        assert!(step_for(&mut h, 1.0, |h| h.quit_sent()), "{waiting_for}: closed at once");
        assert!(h.app.state.session.is_some(), "{waiting_for}: saved");
        assert!(cancel.load(Relaxed), "{waiting_for}: the job told to stop");
        assert_eq!(h.app.jobs.len(), 1, "{waiting_for}: not waited for");
        assert!(h.app.overlay.jobs_close.is_none() && !h.app.may_restart_for_update(), "{waiting_for}: ending");
        h.step(Vec::new());
        assert!(!h.dialog_shown("jobs_close"), "{waiting_for}");
        h.app.jobs.clear();
    }
}

/// Asked whether to close now, the jobs done meanwhile: FileR closes as it
/// would waiting for them (or for their cleaning up); done with errors, it
/// tells them and asks again whether to close, as it would. Only deleting,
/// it asks without speaking of files half written (#560).
#[test]
fn the_jobs_done_while_asked_whether_to_close_now_close_filer_as_waiting_would() {
    use crate::i18n::{tr, trf};
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    for how in ["done", "with errors", "cleaned up", "deleting"] {
        let mut h = Harness::new();
        let (progress, _) = job_running(&mut h);
        if how == "deleting" {
            h.app.jobs[0].kind = crate::ops::OpKind::Delete;
        }
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        if how == "cleaned up" {
            h.key(Key::ArrowRight, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
            h.key(Key::ArrowRight, Modifiers::NONE);
        } else {
            h.key(Key::Enter, Modifiers::NONE);
            h.key(Key::ArrowLeft, Modifiers::NONE);
        }
        h.key(Key::Enter, Modifiers::NONE);
        assert!(h.app.overlay.jobs_close.as_ref().is_some_and(|c| c.now_asked), "{how}: asked");
        let asked = tr(if how == "deleting" { "close_jobs.now_asked_delete" } else { "close_jobs.now_asked" });
        assert!(h.text_drawn(&asked), "{how}: told what may be left");
        h.app.state.session = None;
        {
            let mut p = progress.lock().unwrap();
            if how == "with errors" {
                p.errors.push("x.txt: denied".into());
            }
            p.finished = true;
        }
        if how == "with errors" {
            assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()), "{how}");
            for _ in 0..3 {
                h.step(Vec::new());
            }
            assert_eq!(h.app.overlay.jobs_close.as_ref().map(|c| c.dialog()), Some((CloseStage::Failed, false)), "{how}: told");
            let failed = trf("close_jobs.failed", &[("count", &1), ("first", &"x.txt: denied")]);
            assert!(h.dialog_shown("jobs_close") && h.text_drawn(&failed), "{how}: told, and asked again");
            assert!(!h.quit_sent(), "{how}: not closed unasked");
            h.key(Key::Enter, Modifiers::NONE);
        }
        assert!(step_for(&mut h, 2.0, |h| h.quit_sent()), "{how}: closed");
        assert!(h.app.state.session.is_some(), "{how}: saved");
        assert!(h.app.jobs.is_empty(), "{how}");
    }
}

/// What the Recycle Bin refused, asked about as FileR closes once the jobs
/// are done (#553), comes up in place of the dialog about closing, the keys
/// meant for that: the focus on Cancel, Enter pressed again does not delete
/// for good, and FileR closes. Asked whether to close now with only that
/// job running, it says deleting stops as it was asked, the job done
/// meanwhile; the question waits behind, and comes up the same once FileR
/// goes back to waiting (#560).
#[test]
fn the_recycle_bin_asking_as_filer_closes_is_not_answered_by_enter_again() {
    use crate::i18n::tr;
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    for asked_now in [false, true] {
        let mut h = Harness::new();
        let refused = h.dir.0.join("big.bin");
        std::fs::write(&refused, b"x").unwrap();
        let (progress, _) = job_running(&mut h);
        h.app.jobs[0].kind = crate::ops::OpKind::Trash;
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(Key::Enter, Modifiers::NONE);
        let deleting_stops = tr("close_jobs.now_asked_delete");
        if asked_now {
            h.key(Key::ArrowLeft, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
            assert!(h.text_drawn(&deleting_stops), "told that deleting stops");
        }
        {
            let mut p = progress.lock().unwrap();
            p.not_trashed.push((refused.clone(), "0x80270000".into()));
            p.finished = true;
        }
        assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()), "asked now {asked_now}");
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent(), "asked now {asked_now}: not closed while it asks");
        if asked_now {
            assert_eq!(h.app.overlay.jobs_close.as_ref().map(|c| c.dialog()), Some((CloseStage::Waiting, true)), "still asked whether to close now");
            assert!(h.dialog_shown("jobs_close") && !h.dialog_shown("confirm"), "the Recycle Bin's question behind");
            assert!(h.text_drawn(&deleting_stops) && !h.text_drawn(&tr("close_jobs.now_asked")), "said as it was asked, the job done");
            // Keep Waiting (the focus).
            h.key(Key::Enter, Modifiers::NONE);
        }
        assert!(step_for(&mut h, 1.0, |h| h.dialog_shown("confirm")), "asked now {asked_now}: asked about what the Recycle Bin refused");
        // Enter pressed again: just as it comes up, not taken (#575); a
        // moment later, on Cancel.
        h.key(Key::Enter, Modifiers::NONE);
        assert!(h.dialog_shown("confirm") && !h.quit_sent(), "asked now {asked_now}: still asked");
        h.settle_dialog();
        h.key(Key::Enter, Modifiers::NONE);
        assert!(step_for(&mut h, 5.0, |h| h.quit_sent()), "asked now {asked_now}: closed");
        assert!(refused.exists(), "asked now {asked_now}: not deleted for good");
        assert!(h.app.jobs.is_empty(), "asked now {asked_now}: no deletion begun");
    }
}

/// What the Recycle Bin refused, asked about once FileR goes back to
/// waiting to close ("Keep Waiting" clicked, the question waiting behind):
/// a click on its "OK" just as it comes up (the button clicked twice)
/// answers nothing, whatever the font size; a moment later, a click
/// answers (#575).
#[test]
fn the_recycle_bin_asking_as_filer_closes_is_not_answered_by_a_click_meant_for_before() {
    use crate::i18n::tr;
    use egui::{Key, ViewportId};
    for size in [7, 10, 14, 20] {
        let mut h = Harness::new();
        h.app.opts.font_size = size as f32;
        let refused = h.dir.0.join("big.bin");
        std::fs::write(&refused, b"x").unwrap();
        let (progress, _) = job_running(&mut h);
        h.app.jobs[0].kind = crate::ops::OpKind::Trash;
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        // Close When Done, then Close Now: asked whether to.
        h.key(Key::Enter, Modifiers::NONE);
        h.key(Key::ArrowLeft, Modifiers::NONE);
        h.key(Key::Enter, Modifiers::NONE);
        {
            let mut p = progress.lock().unwrap();
            p.not_trashed.push((refused.clone(), "0x80270000".into()));
            p.finished = true;
        }
        assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()), "{size}pt");
        h.settle_dialog();
        assert!(h.dialog_shown("jobs_close") && !h.dialog_shown("confirm"), "{size}pt: the Recycle Bin's question behind");
        let back = h.text_rect(&tr("close_jobs.back")).expect("asked whether to close now");
        h.click(back.center());
        assert!(h.dialog_shown("confirm"), "{size}pt: the Recycle Bin's question comes up");
        let ok = h.text_rect(&tr("common.ok")).expect("asked");
        h.click(ok.center());
        assert!(h.dialog_shown("confirm"), "{size}pt: the second click answers nothing");
        assert!(refused.exists() && h.app.jobs.is_empty(), "{size}pt: not deleted for good");
        h.settle_dialog();
        h.click(ok.center());
        assert!(step_for(&mut h, 5.0, |h| h.quit_sent()), "{size}pt: a moment later, a click answers, and FileR closes");
        assert!(!refused.exists(), "{size}pt: deleted for good, as answered");
    }
}

/// What the Recycle Bin refused is asked about as its job ends, at a moment
/// not chosen: a click on "OK" or Enter (meant for a row, say) just as the
/// question comes up answers nothing; nor as it comes up in place of the
/// question about the same files (answered, the Recycle Bin refusing them
/// at once). A moment later, they answer (#575).
#[test]
fn what_the_recycle_bin_refused_is_not_answered_by_a_click_or_key_meant_for_before() {
    use crate::app::Confirm;
    use crate::i18n::tr;
    use egui::Key;
    for how in ["click", "Enter"] {
        for after in ["the job", "the question"] {
            let mut h = Harness::new();
            let refused = h.dir.0.join("big.bin");
            std::fs::write(&refused, b"x").unwrap();
            let refusal = Confirm { paths: vec![refused.clone()], permanent: true, bookmark: None, not_trashed: Some("0x80270000".into()) };
            if after == "the job" {
                let (progress, _) = job_running(&mut h);
                h.app.jobs[0].kind = crate::ops::OpKind::Trash;
                h.step(Vec::new());
                {
                    let mut p = progress.lock().unwrap();
                    p.not_trashed.push((refused.clone(), "0x80270000".into()));
                    p.finished = true;
                }
                assert!(step_for(&mut h, 2.0, |h| h.dialog_shown("confirm")), "{how} after {after}: asked");
                h.step(Vec::new());
            } else {
                // Asked a while ago whether to move it to the Recycle Bin:
                // the next frame asks whether to delete it for good.
                h.app.open_confirm(Confirm { paths: vec![refused.clone()], permanent: false, bookmark: None, not_trashed: None });
                h.settle_dialog();
                h.app.overlay.confirm = Some(refusal);
                // Placed to fit what it asks on the frame after.
                h.step(Vec::new());
                h.step(Vec::new());
            }
            let ok = h.text_rect(&tr("common.ok")).expect("asked");
            let answer = |h: &mut Harness| match how {
                "click" => h.click(ok.center()),
                _ => h.key(Key::Enter, Modifiers::NONE),
            };
            answer(&mut h);
            h.step(Vec::new());
            assert!(h.dialog_shown("confirm"), "{how} after {after}: answers nothing");
            assert!(refused.exists() && h.app.jobs.is_empty(), "{how} after {after}: not deleted for good");
            h.settle_dialog();
            answer(&mut h);
            assert!(step_for(&mut h, 5.0, |_| !refused.exists()), "{how} after {after}: a moment later, it answers");
        }
    }
}

/// Asked whether to delete for good what FileR did not hand to the Recycle
/// Bin for its name, a device's (`nul`, in `CON`) or one ending in a dot
/// (`x.`): told why in words, not by the code alone (#608). What the
/// Recycle Bin refused itself is told by its code, as before.
#[test]
fn why_an_item_was_not_handed_to_the_recycle_bin_is_told_in_words() {
    use crate::app::Confirm;
    use crate::i18n::trf;
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    let device = |name: &str| trf("confirm.not_trashed_device", &[("name", &name)]);
    let trailing = |name: &str| trf("confirm.not_trashed_trailing", &[("name", &name)]);
    let code = |code: &str| trf("confirm.not_trashed_code", &[("code", &code)]);
    for (path, refused, told) in [
        ("nul", "0x8007007B", device("nul")),
        ("CON\\in.txt", "0x8007007B", device("CON")),
        ("x.", "0x8007007B", trailing("x.")),
        ("big.bin", "0x80270000", code("0x80270000")),
    ] {
        h.app.overlay.confirm = Some(Confirm { paths: vec![dir.join(path)], permanent: true, bookmark: None, not_trashed: Some(refused.into()) });
        h.step(Vec::new());
        h.step(Vec::new());
        assert!(h.dialog_shown("confirm"), "{path}: asked");
        assert!(h.text_drawn(&told), "{path}: {told:?} not told");
        if told != code(refused) {
            assert!(!h.text_drawn(&code(refused)), "{path}: told by the code");
        }
        h.app.overlay.confirm = None;
        h.step(Vec::new());
    }
}

/// Asked whether to delete for good (Shift+Delete, the menu): a click on
/// "OK" or Enter just as the question comes up answers it at once, as ever
/// (#575).
#[test]
fn a_question_asked_takes_a_click_or_enter_at_once() {
    use crate::app::Confirm;
    use crate::i18n::tr;
    use egui::Key;
    for how in ["click", "Enter"] {
        let mut h = Harness::new();
        let file = h.dir.0.join("a.txt");
        std::fs::write(&file, b"x").unwrap();
        h.app.open_confirm(Confirm { paths: vec![file.clone()], permanent: true, bookmark: None, not_trashed: None });
        h.step(Vec::new());
        h.step(Vec::new());
        assert!(h.dialog_shown("confirm"), "{how}: asked");
        match how {
            "click" => h.click(h.text_rect(&tr("common.ok")).expect("asked").center()),
            _ => h.key(Key::Enter, Modifiers::NONE),
        }
        assert!(!h.dialog_shown("confirm"), "{how}: answered at once");
        assert!(step_for(&mut h, 5.0, |_| !file.exists()), "{how}: deleted, as answered");
    }
}

/// A deletion called off while a folder is being deleted is told as a copy
/// called off is (#581): the whole job, as called off; that item alone, as
/// what was done of the rest, with how many were called off. Neither is an
/// error. The deletion stops there, what is left of the folder staying (a
/// copy takes away what it copied of it).
#[test]
fn a_deletion_called_off_is_told_as_a_copy_called_off_is() {
    use crate::i18n::{tr, trf};
    use crate::ops::OpKind;
    let names = |p: &std::path::Path| {
        let mut n: Vec<String> = std::fs::read_dir(p).map(|r| r.flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect()).unwrap_or_default();
        n.sort();
        n
    };
    for (kind, done) in [(OpKind::Copy, "job.copied"), (OpKind::Delete, "job.deleted")] {
        for whole in [true, false] {
            let mut h = Harness::new();
            let (d, dst, next) = (h.dir.0.join("d"), h.dir.0.join("dst"), h.dir.0.join("x.txt"));
            std::fs::create_dir_all(&d).unwrap();
            std::fs::create_dir_all(&dst).unwrap();
            for n in ["a.bin", "b.bin", "c.bin"] {
                std::fs::write(d.join(n), vec![1u8; 1 << 20]).unwrap();
            }
            std::fs::write(&next, b"x").unwrap();
            // Copied or removed: the second file of the folder waits.
            let at = d.join("b.bin");
            crate::ops::pause_in(&at, true);
            h.app.start_job(kind, vec![d.clone(), next.clone()], (kind == OpKind::Copy).then(|| dst.clone()));
            let under_way = step_for(&mut h, 5.0, |_| crate::ops::paused_in(&at));
            if whole {
                h.app.jobs[0].cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            } else {
                assert!(h.app.jobs[0].cancel_item(&d), "{kind:?}");
            }
            crate::ops::pause_in(&at, false);
            let ended = step_for(&mut h, 5.0, |h| h.app.jobs.is_empty());
            assert!(under_way && ended, "{kind:?}, whole {whole}: under way {under_way}, ended {ended}");
            let told = if whole { tr("job.cancelled") } else { trf(done, &[("count", &1)]) + &trf("job.and_cancelled", &[("count", &1)]) };
            assert_eq!(h.app.overlay.toast.as_ref().map(|t| (t.0.clone(), t.1)), Some((told, false)), "{kind:?}, whole {whole}");
            if kind == OpKind::Copy {
                assert_eq!(names(&d), ["a.bin", "b.bin", "c.bin"], "whole {whole}: copied from");
                assert_eq!(names(&dst), if whole { Vec::new() } else { vec!["x.txt".to_string()] }, "whole {whole}: what was copied of it taken away");
            } else {
                assert_eq!(names(&d), ["c.bin"], "whole {whole}: stopped after the file under way");
                assert_eq!(next.exists(), whole, "whole {whole}: the next one deleted, but for the whole job called off");
            }
        }
    }
}

/// The copies cut short, told as their records are read after FileR
/// starts, at a moment not chosen: a click (on "Close", forgetting them) or
/// Enter just as it comes up answers nothing; a moment later, a click
/// answers. Shown again once a job's question in front of it is answered:
/// a click just then (the answer clicked twice) answers nothing; a moment
/// later, a click answers (#575).
#[test]
fn a_dialog_shown_again_is_not_answered_by_a_click_meant_for_the_one_in_front() {
    use crate::i18n::tr;
    use crate::ops::unfinished::{self, Record};
    use crate::ops::{Clash, Job, OpKind, Progress};
    use egui::Key;
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    let (records, kept, other) = (h.dir.0.join("records"), h.dir.0.join("kept"), h.dir.0.join("other"));
    for d in [&records, &kept, &other] {
        std::fs::create_dir_all(d).unwrap();
    }
    let jobs = vec![
        Record { dest: kept.clone(), moving: false, names: vec!["a.txt".into()], count: 1, from: Vec::new() },
        Record { dest: other.clone(), moving: false, names: vec!["b.txt".into()], count: 1, from: Vec::new() },
    ];
    std::fs::write(records.join("1-2.json"), serde_json::json!({ "pid": 1, "started": 2, "jobs": jobs }).to_string()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(unfinished::find_in(&records, |_, _| false)).unwrap();
    h.app.overlay.unfinished_look = Some(rx);
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.dialog_shown("unfinished"), "told");
    let tabs = h.app.active().tabs.len();
    h.click(h.text_rect(&tr("unfinished.close")).expect("told").center());
    assert!(h.app.overlay.unfinished.is_some() && h.dialog_shown("unfinished"), "a click just as it comes up does not forget them");
    assert!(records.join("1-2.json").exists(), "the records kept");
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(h.app.active().tabs.len(), tabs, "nor does Enter answer");
    h.settle_dialog();
    h.click(h.text_rect(&tr("unfinished.open")).expect("told").center());
    assert_eq!(h.app.active().tabs.len(), tabs + 1, "a moment later, a click answers");
    // A job asks about a name: in front of it.
    let target = h.dir.0.join("a.txt");
    let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress, cancel: Default::default() });
    h.settle_dialog();
    assert!(h.dialog_shown("clash") && !h.dialog_shown("unfinished"), "the job asks in front");
    h.click(h.text_rect(&tr("clash.keep_both")).expect("asked").center());
    assert!(h.dialog_shown("unfinished"), "told again");
    let open = h.text_rect(&tr("unfinished.open")).expect("told again").center();
    h.click(open);
    assert_eq!(h.app.active().tabs.len(), tabs + 1, "the second click answers nothing");
    h.settle_dialog();
    h.click(open);
    assert_eq!(h.app.active().tabs.len(), tabs + 2, "a moment later, a click answers");
    h.app.jobs.clear();
    h.key(Key::Escape, Modifiers::NONE);
}

/// A job asking about a name already in the target folder, at a moment not
/// chosen: a click on "Overwrite" or on "The same for the rest", or Enter
/// (meant for a row, say), just as the question comes up answers nothing;
/// nor as the next question comes up in its place (answered with a click
/// twice). A moment later, they answer (#575).
#[test]
fn a_name_already_there_is_not_answered_by_a_click_or_key_meant_for_before() {
    use crate::i18n::tr;
    use crate::ops::{Choice, Clash, Job, OpKind, Progress};
    use egui::Key;
    use std::sync::{Arc, Mutex};
    for how in ["click", "Enter"] {
        let mut h = Harness::new();
        let dir = h.dir.0.clone();
        let clash = |name: &str| Clash { target: dir.join(name), src_dir: false, target_dir: false, more: true, alone: false, src_file: None, target_file: None, chosen: None };
        let progress = Arc::new(Mutex::new(Progress { clash: Some(clash("a.txt")), ..Default::default() }));
        h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 3, progress: progress.clone(), cancel: Default::default() });
        h.step(Vec::new());
        h.step(Vec::new());
        assert!(h.dialog_shown("clash"), "{how}: asked");
        let (overwrite, all) = (h.text_rect(&tr("clash.overwrite")).expect("asked"), h.text_rect(&tr("clash.all")).expect("asked"));
        let answered = |progress: &Arc<Mutex<Progress>>| progress.lock().unwrap().answer.take();
        let answer = |h: &mut Harness| match how {
            "click" => h.click(overwrite.center()),
            _ => h.key(Key::Enter, Modifiers::NONE),
        };
        answer(&mut h);
        if how == "click" {
            h.click(all.center());
            assert!(!h.app.overlay.clash_all, "{how}: not ticked");
        }
        assert!(h.dialog_shown("clash") && answered(&progress).is_none(), "{how}: answers nothing as it comes up");
        h.settle_dialog();
        // Answered; the next question comes up on the next frame.
        match how {
            "click" => {
                h.move_to(overwrite.center());
                h.button(true);
                h.button(false);
            }
            _ => {
                h.step(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: true, repeat: false, modifiers: Modifiers::NONE }]);
                h.step(vec![Event::Key { key: Key::Enter, physical_key: None, pressed: false, repeat: false, modifiers: Modifiers::NONE }]);
            }
        }
        assert_eq!(answered(&progress), Some((Choice::Overwrite, false)), "{how}: a moment later, it answers");
        progress.lock().unwrap().clash = Some(clash("b.txt"));
        h.step(Vec::new());
        assert!(h.dialog_shown("clash"), "{how}: asked about the next");
        answer(&mut h);
        assert!(h.dialog_shown("clash") && answered(&progress).is_none(), "{how}: the next answers nothing as it comes up");
        h.settle_dialog();
        answer(&mut h);
        assert_eq!(answered(&progress), Some((Choice::Overwrite, false)), "{how}: the next, a moment later");
        h.app.jobs.clear();
    }
}

/// Escape just as a name already there is asked (meant for the filter,
/// say) does not cancel the job, nor reach the listing behind; a moment
/// later, it cancels the job, the listing still not taking it (#575).
#[test]
fn a_name_already_there_is_not_cancelled_by_escape_meant_for_before() {
    use crate::ops::{Clash, Job, OpKind, Progress};
    use egui::Key;
    use std::sync::atomic::Ordering::Relaxed;
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    h.app.tab_mut().set_filter("a".into());
    h.app.filter_focus = false;
    let clash = Clash { target: h.dir.0.join("a.txt"), src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    let job = Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress, cancel: Default::default() };
    let cancel = job.cancel.clone();
    h.app.jobs.push(job);
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.dialog_shown("clash"), "asked");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.dialog_shown("clash") && !cancel.load(Relaxed), "Escape just as it comes up does not cancel the job");
    assert_eq!(h.app.tab().filter, "a", "nor does it reach the listing");
    h.settle_dialog();
    assert_eq!(h.app.tab().filter, "a");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(cancel.load(Relaxed), "a moment later, it cancels the job");
    assert_eq!(h.app.tab().filter, "a", "the dialog takes it");
    h.app.jobs.clear();
    h.step(Vec::new());
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(h.app.tab().filter, "", "the dialog gone, Escape clears the filter");
}

/// Waiting to close once the jobs are done, the dialog saying so comes up
/// again once what a job asked is answered (a name already there): a click
/// just then (the answer clicked twice) does not cancel the jobs; a moment
/// later, a click answers (#575).
#[test]
fn filer_waiting_to_close_is_not_answered_by_a_click_meant_for_what_a_job_asked() {
    use crate::i18n::tr;
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    use std::sync::atomic::Ordering::Relaxed;
    let stage = |h: &Harness| h.app.overlay.jobs_close.as_ref().map(|c| c.stage);
    let mut h = Harness::new();
    let (progress, cancel) = job_running(&mut h);
    h.step(Vec::new());
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    h.key(Key::Enter, Modifiers::NONE);
    h.settle_dialog();
    let cancel_at = h.text_rect(&tr("close_jobs.cancel")).expect("told it waits").center();
    let target = h.dir.0.join("a.txt");
    progress.lock().unwrap().clash = Some(crate::ops::Clash { target, src_dir: false, target_dir: false, more: false, alone: true, src_file: None, target_file: None, chosen: None });
    h.settle_dialog();
    assert!(h.dialog_shown("clash") && !h.dialog_shown("jobs_close"), "the job asks");
    let keep = h.text_rect(&tr("clash.keep_both")).expect("asked");
    h.click(keep.center());
    assert!(h.dialog_shown("jobs_close"), "told it waits again");
    h.click(cancel_at);
    assert_eq!(stage(&h), Some(CloseStage::Waiting), "the second click answers nothing");
    assert!(!cancel.load(Relaxed), "not cancelled");
    h.settle_dialog();
    h.click(cancel_at);
    assert_eq!(stage(&h), Some(CloseStage::Cancelling), "a moment later, a click answers");
    assert!(cancel.load(Relaxed));
    h.app.jobs.clear();
}

/// "Close Now" clicked twice:the second click answers nothing, whatever
/// came under it as FileR asks whether to (the focus on going back); a
/// moment later, a click answers. Asked, it stays in front of what a job
/// asks meanwhile (a name already there): a click meant for it would
/// answer that (#560).
#[test]
fn close_now_clicked_twice_does_not_close() {
    use crate::i18n::tr;
    use crate::overlay::CloseStage;
    use egui::ViewportId;
    use std::sync::atomic::Ordering::Relaxed;
    let dialog = |h: &Harness| h.app.overlay.jobs_close.as_ref().map(|c| c.dialog());
    for size in [7, 10, 14, 20] {
        let mut h = Harness::new();
        h.app.opts.font_size = size as f32;
        let (progress, cancel) = job_running(&mut h);
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(egui::Key::Enter, Modifiers::NONE);
        for _ in 0..40 {
            h.step(Vec::new());
        }
        let now = h.text_rect(&tr("close_jobs.now")).expect("offered");
        // Where the dialog asking has its buttons.
        h.click(now.center());
        for _ in 0..40 {
            h.step(Vec::new());
        }
        let (close, back) = (h.text_rect(&tr("close_jobs.close")).expect("asked"), h.text_rect(&tr("close_jobs.back")).expect("asked"));
        h.click(back.center());
        assert_eq!(dialog(&h), Some((CloseStage::Waiting, false)), "{size}pt: a moment later, a click answers");
        for at in [now.center(), close.center(), back.center()] {
            for _ in 0..40 {
                h.step(Vec::new());
            }
            h.click(now.center());
            assert_eq!(dialog(&h), Some((CloseStage::Waiting, true)), "{size}pt: asked");
            h.click(at);
            assert_eq!(dialog(&h), Some((CloseStage::Waiting, true)), "{size}pt, {at:?}: the second click answers nothing");
            assert!(!h.quit_sent() && !cancel.load(Relaxed), "{size}pt, {at:?}: not closed");
            for _ in 0..40 {
                h.step(Vec::new());
            }
            h.click(back.center());
            assert_eq!(dialog(&h), Some((CloseStage::Waiting, false)), "{size}pt: a moment later, a click answers");
        }
        for _ in 0..40 {
            h.step(Vec::new());
        }
        // Asked again, a job asks about a name meanwhile: it waits behind.
        h.click(now.center());
        let target = h.dir.0.join("a.txt");
        progress.lock().unwrap().clash = Some(crate::ops::Clash { target, src_dir: false, target_dir: false, more: false, alone: true, src_file: None, target_file: None, chosen: None });
        for _ in 0..40 {
            h.step(Vec::new());
        }
        assert!(h.dialog_shown("jobs_close") && !h.dialog_shown("clash"), "{size}pt: still in front");
        let close = h.text_rect(&tr("close_jobs.close")).expect("asked");
        h.click(close.center());
        assert!(step_for(&mut h, 1.0, |h| h.quit_sent()), "{size}pt: closed");
        assert!(cancel.load(Relaxed), "{size}pt");
        h.app.jobs.clear();
    }
}

/// A copy asking about a name already there as FileR closes: FileR asks
/// first; closing once the copy is done, the copy's question shows then,
/// and FileR closes once it is answered and the copy done. Cancelled, the
/// copy stops asking, and FileR closes once it is done, nothing copied
/// (#553).
#[test]
fn closing_while_a_copy_asks_about_a_name_waits_for_the_answer_or_cancels_it() {
    use crate::ops::OpKind;
    use egui::{Key, ViewportId};
    for answer in ["wait", "cancel"] {
        let mut h = Harness::new();
        let (src, dst) = (h.dir.0.join("src"), h.dir.0.join("dst"));
        std::fs::create_dir_all(&src).unwrap();
        std::fs::create_dir_all(&dst).unwrap();
        std::fs::write(src.join("a.txt"), b"new").unwrap();
        std::fs::write(dst.join("a.txt"), b"old").unwrap();
        h.app.start_job(OpKind::Copy, vec![src.join("a.txt")], Some(dst.clone()));
        assert!(step_for(&mut h, 5.0, |h| h.dialog_shown("clash")), "{answer}: the copy asks");
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        assert!(h.dialog_shown("jobs_close") && !h.dialog_shown("clash"), "{answer}: FileR asks first");
        if answer == "wait" {
            h.key(Key::Enter, Modifiers::NONE);
            assert!(h.dialog_shown("clash") && !h.dialog_shown("jobs_close"), "the copy's question shows again");
            for _ in 0..5 {
                h.step(Vec::new());
            }
            assert!(!h.quit_sent(), "not while the copy asks");
            // Both kept, a moment later.
            h.settle_dialog();
            h.key(Key::ArrowRight, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
        } else {
            h.key(Key::ArrowRight, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
        }
        assert!(step_for(&mut h, 5.0, |h| h.quit_sent()), "{answer}: closed once the copy is done");
        assert!(h.app.jobs.is_empty(), "{answer}");
        let mut names: Vec<String> = std::fs::read_dir(&dst).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        let want: &[&str] = if answer == "wait" { &["a (2).txt", "a.txt"] } else { &["a.txt"] };
        assert_eq!(names, want, "{answer}");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old", "{answer}: what was there stays");
    }
}

/// Closing once the jobs are done, those done with errors are told first,
/// and FileR asks again (closed or kept open as answered); one asking
/// whether to delete for good what the Recycle Bin refused is answered
/// first, and the deletion so begun (the rest of that job) waited for.
/// What is told or asked comes to the front (#553).
#[test]
fn closing_once_the_jobs_are_done_tells_their_errors_and_waits_for_their_questions() {
    use crate::i18n::trf;
    use egui::{Key, ViewportId};
    for answer in ["close", "keep"] {
        let mut h = Harness::new();
        let failed = trf("close_jobs.failed", &[("count", &1), ("first", &"x.txt: denied")]);
        let (progress, _) = job_running(&mut h);
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(Key::Enter, Modifiers::NONE);
        h.app.brought_forward.clear();
        {
            let mut p = progress.lock().unwrap();
            p.errors.push("x.txt: denied".into());
            p.finished = true;
        }
        assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()), "{answer}");
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent(), "{answer}: not closed at once");
        assert!(h.dialog_shown("jobs_close") && h.text_drawn(&failed), "{answer}: told, and asked again");
        assert_eq!(h.app.brought_forward, [ViewportId::ROOT], "{answer}: brought to the front, once");
        h.key(if answer == "close" { Key::Enter } else { Key::Escape }, Modifiers::NONE);
        assert_eq!(step_for(&mut h, 1.0, |h| h.quit_sent()), answer == "close", "{answer}");
        assert!(!h.dialog_shown("jobs_close"), "{answer}");
    }
    // Moved to the Recycle Bin, some refused: asked whether to delete them
    // for good, answered before FileR closes; deleted, once that is done.
    for answer in ["ok", "cancel"] {
        let mut h = Harness::new();
        let refused = h.dir.0.join("big.bin");
        std::fs::write(&refused, b"x").unwrap();
        let (progress, _) = job_running(&mut h);
        h.app.jobs[0].kind = crate::ops::OpKind::Trash;
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(Key::Enter, Modifiers::NONE);
        h.app.brought_forward.clear();
        {
            let mut p = progress.lock().unwrap();
            p.not_trashed.push((refused.clone(), "0x80270000".into()));
            p.finished = true;
        }
        assert!(step_for(&mut h, 2.0, |h| h.dialog_shown("confirm")), "{answer}: asked about what the Recycle Bin refused");
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent(), "{answer}: not closed while it asks");
        assert_eq!(h.app.brought_forward, [ViewportId::ROOT], "{answer}: brought to the front, once");
        // The focus on Cancel, as FileR closes (#560); answered a moment
        // later (#575).
        h.settle_dialog();
        if answer == "ok" {
            h.key(Key::ArrowLeft, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
        } else {
            h.key(Key::Escape, Modifiers::NONE);
        }
        assert!(step_for(&mut h, 5.0, |h| h.quit_sent()), "{answer}: closed once answered (and deleted)");
        assert_eq!(refused.exists(), answer == "cancel", "{answer}: deleted as answered");
        assert!(h.app.jobs.is_empty(), "{answer}");
    }
    // A job asking about a name already there while FileR waits for it.
    let mut h = Harness::new();
    let (progress, _) = job_running(&mut h);
    h.step(Vec::new());
    h.commands.clear();
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    h.key(Key::Enter, Modifiers::NONE);
    h.app.brought_forward.clear();
    let target = h.dir.0.join("a.txt");
    progress.lock().unwrap().clash = Some(crate::ops::Clash { target, src_dir: false, target_dir: false, more: false, alone: true, src_file: None, target_file: None, chosen: None });
    assert!(step_for(&mut h, 2.0, |h| h.dialog_shown("clash")), "asked about a name");
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(!h.quit_sent(), "not closed while it asks");
    assert_eq!(h.app.brought_forward, [ViewportId::ROOT], "asked about a name: brought to the front, once");
}

/// A job whose thread panics (a bug) as FileR waits to close once the jobs
/// are done ends all the same, told as an error: FileR asks again whether
/// to close, rather than waiting for good. Whether the job held its
/// progress then (poisoned) or not, FileR goes on: kept open, another copy
/// is done, and it may restart for an update again (#560).
#[test]
fn a_job_whose_thread_panics_ends_as_filer_waits_to_close() {
    use crate::i18n::{tr, trf};
    use crate::ops::OpKind;
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    for held in [false, true] {
        let mut h = Harness::new();
        let (src, dst, other) = (h.dir.0.join("src"), h.dir.0.join("dst"), h.dir.0.join("other"));
        for d in [&src, &dst, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        let file = src.join("a.txt");
        std::fs::write(&file, b"new").unwrap();
        std::fs::write(dst.join("a.txt"), b"old").unwrap();
        crate::ops::panic_in(&file, Some(held));
        // The copy asks about the name there, and FileR waits for it.
        h.app.start_job(OpKind::Copy, vec![file.clone()], Some(dst.clone()));
        assert!(step_for(&mut h, 5.0, |h| h.dialog_shown("clash")), "held {held}: the copy asks");
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(Key::Enter, Modifiers::NONE);
        assert!(h.dialog_shown("clash"), "held {held}: the copy asks again");
        // Both kept, a moment later: the copy goes on, and panics.
        h.settle_dialog();
        h.key(Key::ArrowRight, Modifiers::NONE);
        h.key(Key::Enter, Modifiers::NONE);
        let ended = step_for(&mut h, 5.0, |h| h.app.jobs.is_empty());
        crate::ops::panic_in(&file, None);
        assert!(ended, "held {held}: the job ends");
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let first = format!("a.txt: {}", tr("job.panicked"));
        assert_eq!(h.app.overlay.jobs_close.as_ref().map(|c| c.stage), Some(CloseStage::Failed), "held {held}: told");
        assert!(h.dialog_shown("jobs_close") && h.text_drawn(&trf("close_jobs.failed", &[("count", &1), ("first", &first)])), "held {held}: told, and asked again");
        assert!(!h.quit_sent(), "held {held}: not closed unasked");
        // Kept open: FileR goes on.
        h.key(Key::Escape, Modifiers::NONE);
        assert!(h.app.overlay.jobs_close.is_none() && h.app.may_restart_for_update(), "held {held}: no job left");
        h.app.start_job(OpKind::Copy, vec![file.clone()], Some(other.clone()));
        assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty()), "held {held}: another copy is done");
        assert_eq!(std::fs::read(other.join("a.txt")).unwrap(), b"new", "held {held}");
        assert_eq!(std::fs::read(dst.join("a.txt")).unwrap(), b"old", "held {held}");
        assert!(!h.quit_sent(), "held {held}");
    }
}

/// While a job runs, the main window closing as another stays (taking it
/// over) asks nothing, nor does that one closing alone: the job, FileR's,
/// goes on (#553).
#[test]
fn a_window_closing_while_others_stay_is_not_asked_about_the_jobs() {
    use egui::ViewportId;
    use std::sync::atomic::Ordering::Relaxed;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let (_progress, cancel) = job_running(&mut h);
    h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.commands.clear();
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    assert_eq!(h.app.wins.list.len(), 1, "the main window took the other over");
    assert!(!h.dialog_shown("jobs_close"), "not asked");
    assert!(!h.quit_sent() && !cancel.load(Relaxed), "FileR and the job go on");
    assert_eq!(h.app.jobs.len(), 1);
    h.app.jobs.clear();
}

/// The question about a window's locked tabs and the one about the jobs
/// running as FileR closes show one at a time: the main window, closing
/// while another's locked tabs are asked about, waits for that answer, and
/// once the other closed, closing the last window asks about the jobs.
/// Asked about the jobs (by the quit command), another window with locked
/// tabs closing is asked about first, the jobs then (#553).
#[test]
fn the_questions_about_locked_tabs_and_about_jobs_show_one_at_a_time() {
    use egui::{Key, ViewportId};
    let mut h = Harness::new();
    let (_dirs, d) = ClosedDirs::new("jobs_locked", &["main", "a"]);
    let ctx = h.ctx.clone();
    let locked = |p: &PathBuf| {
        let mut t = crate::tab::Tab::new(&ctx, p.clone(), crate::settings::ViewMode::Details);
        t.locked = true;
        t
    };
    let main = h.app.panels[0].id;
    h.app.panel_mut(main).unwrap().tabs = vec![locked(&d[0])];
    let a = h.app.new_window(locked(&d[1]), crate::wins::Place::at([40, 40]));
    let _job = job_running(&mut h);
    h.commands.clear();
    h.app.ask_close(a);
    h.after_gather();
    assert_eq!(h.app.overlay.close_prompt, Some(a), "A's locked tabs asked about");
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    assert_eq!(h.app.overlay.close_prompt, Some(a), "still A's");
    assert!(!h.dialog_shown("jobs_close") && !h.quit_sent(), "the main window waits");
    // A closed without its tabs: the main window, the last, asks about the job.
    h.app.overlay.close_prompt = None;
    h.app.close_request = Some((a, false));
    h.step(Vec::new());
    h.after_gather();
    assert_eq!(h.app.wins.list.len(), 1);
    assert!(h.dialog_shown("jobs_close"), "asked about the job");
    assert!(!h.quit_sent(), "{:?}", h.commands);
    h.key(Key::Escape, Modifiers::NONE);
    // Quitting asks about the job; another window with locked tabs closing
    // meanwhile is asked about first.
    let a = h.app.new_window(locked(&d[1]), crate::wins::Place::at([40, 40]));
    h.app.exec(Cmd::Quit);
    h.step(Vec::new());
    assert!(h.dialog_shown("jobs_close"));
    h.app.ask_close(a);
    h.after_gather();
    assert_eq!(h.app.overlay.close_prompt, Some(a));
    assert!(!h.dialog_shown("jobs_close"), "one at a time");
    // Moved and closed: then the job.
    h.app.overlay.close_prompt = None;
    h.app.close_request = Some((a, true));
    h.step(Vec::new());
    h.step(Vec::new());
    assert_eq!(h.app.wins.list.len(), 1);
    assert!(h.dialog_shown("jobs_close"), "asked about the job again");
    assert!(!h.quit_sent(), "{:?}", h.commands);
    h.app.jobs.clear();
}

/// Something new begun as FileR closes keeps it open: a window another
/// FileR asked for (FileR started again, "Open in FileR"), or a job (a
/// drop, taken with the dialog shown), whether FileR waits for the jobs or
/// cancels them. It says so (in the window opened, or where the drop
/// went), the jobs go on (the new one not cancelled), and it does not
/// close once they are done (#553).
#[test]
fn something_begun_as_filer_closes_keeps_it_open() {
    use crate::i18n::tr;
    use egui::{Key, ViewportId};
    use std::sync::atomic::Ordering::Relaxed;
    for (begun, answer) in [("window", "wait"), ("window", "cancel"), ("drop", "wait"), ("drop", "cancel")] {
        let mut h = Harness::new();
        let (progress, cancel) = job_running(&mut h);
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        if answer == "cancel" {
            h.key(Key::ArrowRight, Modifiers::NONE);
        }
        h.key(Key::Enter, Modifiers::NONE);
        assert!(h.dialog_shown("jobs_close"), "{begun}, {answer}: told FileR waits");
        let (src, dst) = (h.dir.0.join("a.txt"), h.dir.0.join("dst"));
        let told_in = if begun == "window" {
            let opened = h.app.wins.list.len();
            h.app.open_as_asked(&crate::instance::Request::NewWindow);
            h.step(Vec::new());
            assert_eq!(h.app.wins.list.len(), opened + 1, "{begun}, {answer}: opened");
            h.app.wins.list.last().unwrap().vid
        } else {
            // A name already there: the copy asks, and waits.
            std::fs::write(&src, b"new").unwrap();
            std::fs::create_dir_all(&dst).unwrap();
            std::fs::write(dst.join("a.txt"), b"old").unwrap();
            h.app.drop_paths(vec![src.clone()], dst.clone(), Modifiers::CTRL);
            assert!(step_for(&mut h, 5.0, |h| h.app.jobs.len() == 2), "{begun}, {answer}: the job started");
            ViewportId::ROOT
        };
        assert!(h.app.overlay.jobs_close.is_none(), "{begun}, {answer}: no longer closing");
        assert_eq!(h.app.overlay.toast.as_ref().map(|t| t.0.clone()), Some(tr("close_jobs.called_off")), "{begun}, {answer}: told");
        assert_eq!(h.app.overlay.toast_vid, Some(told_in), "{begun}, {answer}: told there");
        h.step(Vec::new());
        assert!(!h.dialog_shown("jobs_close"), "{begun}, {answer}");
        assert_eq!(cancel.load(Relaxed), answer == "cancel", "{begun}, {answer}: the job as answered");
        assert!(h.app.jobs.iter().filter(|j| j.id != u64::MAX).all(|j| !j.cancel.load(Relaxed)), "{begun}, {answer}: the new one not cancelled");
        if begun == "drop" {
            assert!(step_for(&mut h, 5.0, |h| h.dialog_shown("clash")), "{begun}, {answer}: the new copy asks");
            // Both kept, a moment later.
            h.settle_dialog();
            h.key(Key::ArrowRight, Modifiers::NONE);
            h.key(Key::Enter, Modifiers::NONE);
            assert!(step_for(&mut h, 5.0, |_| dst.join("a (2).txt").exists()), "{begun}, {answer}: copied");
        }
        progress.lock().unwrap().finished = true;
        assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty()), "{begun}, {answer}: done");
        for _ in 0..5 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent(), "{begun}, {answer}: FileR stays open: {:?}", h.commands);
    }
}

/// Another FileR asks this one for a window on `path` (FileR started
/// again, "Open in FileR"), as the pipe hands it over: what the other is
/// told comes back (taken, or refused: the answer dropped).
fn ask_for(tx: &std::sync::mpsc::Sender<crate::instance::Asked>, path: &std::path::Path) -> std::sync::mpsc::Receiver<()> {
    let (asked, told) = crate::instance::Asked::sent(crate::instance::Request::Open(path.to_path_buf()));
    tx.send(asked).unwrap();
    told
}

/// A window another FileR asks for on the very frame FileR decides to
/// close (its last window's close button, the jobs it waited for done,
/// "Close now" confirmed) keeps it open, as one asked for a moment before
/// does: opened (the main window, closing, takes it over), the closing
/// called off, and the other FileR told once FileR stays open (#569).
#[test]
fn a_window_asked_for_as_filer_decides_to_close_keeps_it_open() {
    use crate::i18n::tr;
    use crate::overlay::CloseAnswer;
    use egui::{Key, ViewportId};
    use std::sync::mpsc::TryRecvError;
    for decided in ["close button", "jobs done", "close now"] {
        let mut h = Harness::new();
        let (tx, rx) = std::sync::mpsc::channel();
        h.app.take_requests_from(rx);
        let asked = h.dir.0.join("asked");
        std::fs::create_dir_all(&asked).unwrap();
        let shown = |h: &Harness| h.app.panels.iter().any(|p| p.tabs.iter().any(|t| t.path == asked));
        let job = (decided != "close button").then(|| job_running(&mut h));
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        match &job {
            // The requests to close gathered: decided on the next frame.
            None => std::thread::sleep(std::time::Duration::from_millis(250)),
            Some((progress, _)) => {
                h.after_gather();
                h.key(Key::Enter, Modifiers::NONE);
                assert!(h.dialog_shown("jobs_close"), "{decided}: FileR waits for the job");
                if decided == "jobs done" {
                    progress.lock().unwrap().finished = true;
                } else {
                    h.app.answer_jobs_close(CloseAnswer::Now);
                    h.app.answer_jobs_close(CloseAnswer::NowConfirmed);
                }
            }
        }
        let told = ask_for(&tx, &asked);
        h.step(Vec::new());
        assert!(!h.quit_sent(), "{decided}: FileR stays open: {:?}", h.commands);
        assert!(shown(&h), "{decided}: opened");
        assert!(h.app.overlay.jobs_close.is_none(), "{decided}: no longer closing");
        if decided == "close now" {
            assert_eq!(h.app.overlay.toast.as_ref().map(|t| t.0.clone()), Some(tr("close_jobs.called_off")), "{decided}: told");
        }
        assert_eq!(told.try_recv(), Err(TryRecvError::Empty), "{decided}: told once FileR stays open");
        h.step(Vec::new());
        assert_eq!(told.try_recv(), Ok(()), "{decided}: taken");
        for _ in 0..5 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent() && shown(&h), "{decided}: {:?}", h.commands);
        h.app.jobs.clear();
    }
}

/// A window another FileR asks for as FileR ends is not opened only to
/// close with it: the other FileR is refused, and opens it itself once
/// this one is gone (#569). So it is once FileR was told to end (on the
/// frame after, its last), and when FileR comes to end after the window
/// opened, on that frame (the quit command, from a menu or another
/// window): the other FileR is told on the next frame only. Refused on
/// the last frame once every window is drawn, not before: something begun
/// on it may still keep FileR open (see the test after).
#[test]
fn a_window_asked_for_as_filer_ends_is_refused() {
    use std::sync::mpsc::TryRecvError;
    for when in ["ending", "quit as it opened"] {
        let mut h = Harness::new();
        let (tx, rx) = std::sync::mpsc::channel();
        h.app.take_requests_from(rx);
        let asked = h.dir.0.join("asked");
        std::fs::create_dir_all(&asked).unwrap();
        h.step(Vec::new());
        h.commands.clear();
        let opened = h.app.wins.list.len();
        let told = if when == "ending" {
            h.app.exec(Cmd::Quit);
            h.step(Vec::new());
            assert!(h.quit_sent(), "{when}");
            ask_for(&tx, &asked)
        } else {
            let told = ask_for(&tx, &asked);
            h.step(Vec::new());
            assert_eq!(h.app.wins.list.len(), opened + 1, "{when}: opened");
            assert_eq!(told.try_recv(), Err(TryRecvError::Empty), "{when}: not told yet");
            h.app.exec(Cmd::Quit);
            h.step(Vec::new());
            assert!(h.quit_sent(), "{when}");
            told
        };
        assert_eq!(told.try_recv(), Err(TryRecvError::Empty), "{when}: not before the last frame");
        h.commands.clear();
        h.step_closing();
        assert!(!h.commands.contains(&egui::ViewportCommand::CancelClose), "{when}: FileR ends: {:?}", h.commands);
        let now = if when == "ending" { opened } else { opened + 1 };
        assert_eq!(h.app.wins.list.len(), now, "{when}: not opened");
        assert_eq!(told.try_recv(), Err(TryRecvError::Disconnected), "{when}: refused");
    }
}

/// A window another FileR asks for as FileR ends, its closing called off
/// on its last frame (files dropped on it start a job, #553), is opened
/// and its sender told so, not refused: refused, it would open the window
/// in a FileR of its own as this one stays (two FileRs), which takes no
/// more requests once it refused one (#569). So it is for one asked for
/// once FileR was told to end, and for one opened as it came to end, its
/// sender not told yet.
#[test]
fn a_window_asked_for_as_filer_ends_is_opened_if_its_closing_is_called_off() {
    use crate::i18n::tr;
    use std::sync::mpsc::TryRecvError;
    use windows::Win32::System::SystemServices::MK_CONTROL;
    for when in ["ending", "quit as it opened"] {
        let mut h = Harness::new();
        let (tx, rx) = std::sync::mpsc::channel();
        h.app.take_requests_from(rx);
        let asked = h.dir.0.join("asked");
        std::fs::create_dir_all(&asked).unwrap();
        let from = h.dir.0.join("from");
        std::fs::create_dir_all(&from).unwrap();
        let src = from.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        let shown = |h: &Harness| h.app.panels.iter().any(|p| p.tabs.iter().any(|t| t.path == asked));
        h.step(Vec::new());
        h.commands.clear();
        let told = if when == "ending" {
            h.app.exec(Cmd::Quit);
            h.step(Vec::new());
            assert!(h.quit_sent(), "{when}");
            ask_for(&tx, &asked)
        } else {
            let told = ask_for(&tx, &asked);
            h.step(Vec::new());
            assert!(shown(&h), "{when}: opened");
            h.app.exec(Cmd::Quit);
            h.step(Vec::new());
            assert!(h.quit_sent(), "{when}");
            told
        };
        h.commands.clear();
        drop_from_another_program(&h, vec![src.clone()], MK_CONTROL.0);
        h.step_closing();
        assert!(!h.app.jobs.is_empty(), "{when}: the copy begun");
        assert!(h.commands.contains(&egui::ViewportCommand::CancelClose), "{when}: FileR stays open: {:?}", h.commands);
        assert_eq!(h.app.overlay.toast.as_ref().map(|t| t.0.clone()), Some(tr("close_jobs.called_off")), "{when}: told");
        assert!(shown(&h), "{when}: opened");
        assert_eq!(told.try_recv(), Err(TryRecvError::Empty), "{when}: told once FileR stays open");
        h.step(Vec::new());
        assert_eq!(told.try_recv(), Ok(()), "{when}: taken");
        assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty()), "{when}: the copy is done");
        assert_eq!(std::fs::read(h.dir.0.join("a.txt")).unwrap(), b"new", "{when}");
        h.commands.clear();
        for _ in 0..5 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent() && shown(&h) && h.app.may_restart_for_update(), "{when}: not closing: {:?}", h.commands);
    }
}

/// As the session ends (#540), a window another FileR asks for does not
/// keep FileR open as Windows closes its windows (Restart Manager does,
/// once it said the session ends): it waits for FileR to decide, and is
/// refused as FileR ends. One asked for before that is opened and saved
/// with the windows, to open again at the next start, and the other FileR
/// told so at once: Windows may end FileR before the next frame (#569).
#[test]
fn as_the_session_ends_a_window_asked_for_does_not_keep_filer_open() {
    use egui::ViewportId;
    use std::sync::mpsc::TryRecvError;
    let mut h = Harness::new();
    let (tx, rx) = std::sync::mpsc::channel();
    h.app.take_requests_from(rx);
    let (first, then, during) = (h.dir.0.join("asked_first_569"), h.dir.0.join("asked_then_569"), h.dir.0.join("asked_during_569"));
    for d in [&first, &then, &during] {
        std::fs::create_dir_all(d).unwrap();
    }
    let shown = |h: &Harness, path: &PathBuf| h.app.panels.iter().any(|p| p.tabs.iter().any(|t| &t.path == path));
    h.step(Vec::new());
    // On the frame drawn for the end, then after.
    for (path, name) in [(&first, "asked_first_569"), (&then, "asked_then_569")] {
        let told = ask_for(&tx, path);
        if name == "asked_first_569" {
            crate::event_target::end_session();
        }
        h.step(Vec::new());
        assert!(shown(&h, path), "{name}: opened");
        let saved = serde_json::to_string(&h.app.state.windows).unwrap();
        assert!(saved.contains(name), "{name}: saved for the next start: {saved}");
        assert_eq!(told.try_recv(), Ok(()), "{name}: told at once");
    }
    // Windows closes each window.
    h.commands.clear();
    h.app.ask_close(ViewportId::ROOT);
    for k in 1..h.app.wins.list.len() {
        let vid = h.app.wins.list[k].vid;
        h.app.ask_close(vid);
    }
    let told = ask_for(&tx, &during);
    h.step(Vec::new());
    assert!(!shown(&h, &during), "not opened as FileR closes");
    h.after_gather();
    assert!(h.quit_sent(), "FileR ends: {:?}", h.commands);
    h.commands.clear();
    h.step_closing();
    assert!(!h.commands.contains(&egui::ViewportCommand::CancelClose), "FileR ends: {:?}", h.commands);
    assert!(!shown(&h, &during), "not opened");
    assert_eq!(told.try_recv(), Err(TryRecvError::Disconnected), "refused");
}

/// Files dropped on the window by another program (Explorer), with `keys`
/// held, over the active panel, as Windows hands them to FileR's drop
/// target (`shell::accept_drops`): taken by the next frame.
fn drop_from_another_program(h: &Harness, paths: Vec<PathBuf>, keys: u32) {
    let (data, _) = crate::shell::fake::Data::of(paths, None);
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let at = h.app.panel_rect(h.app.active_panel).center();
    crate::shell::test_drop(&target, &data, keys, (at.x as i32, at.y as i32), 7);
}

impl Harness {
    /// Steps a frame of the input `edit` makes of the usual one (the main
    /// window asked to close).
    fn step_input(&mut self, edit: impl FnOnce(&mut RawInput)) {
        self.time += 1.0 / 60.0;
        let mut raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(self.time), modifiers: self.mods, ..Default::default() };
        edit(&mut raw);
        let app = &mut self.app;
        if self.hook {
            eframe::App::raw_input_hook(app, &self.ctx, &mut raw);
        }
        // As `App::frame_with_windows` (the other windows not drawn here).
        let out = self.ctx.run(raw, |ctx| {
            app.frame(ctx);
            app.settle_ending(ctx);
        });
        if let Some(v) = out.viewport_output.get(&egui::ViewportId::ROOT) {
            self.commands.extend(v.commands.iter().cloned());
        }
        self.shapes = out.shapes;
    }

    /// Steps the frame eframe draws once FileR told its main window to
    /// close: the window asked to close (as by its close button), which
    /// closes after it unless the frame cancels it.
    fn step_closing(&mut self) {
        self.step_input(|raw| {
            raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { events: vec![egui::ViewportEvent::Close], ..Default::default() });
        });
    }
}

/// Files dropped on FileR as it decides to close (the frame its close
/// button's request is taken, or the jobs it waited for are done) start a
/// job FileR would end halfway, ending on the next frame: FileR stays open
/// instead (as for one begun a moment before, #553), its closing cancelled
/// on that frame, and the job is done (#569).
#[test]
fn a_job_begun_as_filer_decides_to_close_keeps_it_open() {
    use crate::i18n::tr;
    use egui::{Key, ViewportId};
    use windows::Win32::System::SystemServices::MK_CONTROL;
    for decided in ["close button", "jobs done"] {
        let mut h = Harness::new();
        let from = h.dir.0.join("from");
        std::fs::create_dir_all(&from).unwrap();
        let src = from.join("a.txt");
        std::fs::write(&src, b"new").unwrap();
        let copied = h.dir.0.join("a.txt");
        let job = (decided == "jobs done").then(|| job_running(&mut h));
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        match &job {
            None => std::thread::sleep(std::time::Duration::from_millis(250)),
            Some((progress, _)) => {
                h.after_gather();
                h.key(Key::Enter, Modifiers::NONE);
                assert!(h.dialog_shown("jobs_close"), "{decided}: FileR waits for the job");
                progress.lock().unwrap().finished = true;
            }
        }
        drop_from_another_program(&h, vec![src.clone()], MK_CONTROL.0);
        h.step(Vec::new());
        assert!(h.quit_sent(), "{decided}: decided on this frame");
        assert!(!h.app.jobs.is_empty(), "{decided}: the copy begun");
        h.commands.clear();
        h.step_closing();
        assert!(h.commands.contains(&egui::ViewportCommand::CancelClose), "{decided}: FileR stays open: {:?}", h.commands);
        assert_eq!(h.app.overlay.toast.as_ref().map(|t| t.0.clone()), Some(tr("close_jobs.called_off")), "{decided}: told");
        assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty()), "{decided}: the copy is done");
        assert_eq!(std::fs::read(&copied).unwrap(), b"new", "{decided}");
        for _ in 0..5 {
            h.step(Vec::new());
        }
        assert!(!h.quit_sent() && h.app.may_restart_for_update(), "{decided}: not closing: {:?}", h.commands);
    }
}

/// FileR does not restart for an update put in place while a window
/// another FileR asked for waits to be told open (the next frame): it
/// would end before telling, the other FileR refused then, which would
/// open the window itself as the new version starts (#569). Told, it may
/// (the window, saved, opens again in the new version).
#[test]
fn an_update_does_not_restart_before_a_window_asked_for_is_told_open() {
    use std::sync::mpsc::TryRecvError;
    let mut h = Harness::new();
    let (tx, rx) = std::sync::mpsc::channel();
    h.app.take_requests_from(rx);
    h.step(Vec::new());
    assert!(h.app.may_restart_for_update(), "nothing asked");
    let told = ask_for(&tx, &h.dir.0.clone());
    h.step(Vec::new());
    assert_eq!(told.try_recv(), Err(TryRecvError::Empty), "not told yet");
    assert!(!h.app.may_restart_for_update(), "the other FileR not told yet");
    h.step(Vec::new());
    assert_eq!(told.try_recv(), Ok(()), "taken");
    assert!(h.app.may_restart_for_update(), "told");
}

/// FileR does not restart for an update put in place while a shortcut
/// opened is read off the UI thread (always, at least until the next
/// frame): it would end before opening what it leads to (#578). Opened, it
/// may.
#[test]
fn an_update_does_not_restart_before_a_shortcut_opened_is_read() {
    let mut h = Harness::new();
    let d = LinkDirs::new(&mut h, "lnk_restart");
    h.step(Vec::new());
    assert!(h.app.may_restart_for_update(), "nothing asked");
    d.hold();
    h.app.open_file(&d.lnk);
    h.step(Vec::new());
    assert!(!h.app.may_restart_for_update(), "the shortcut not read yet");
    d.release();
    let start = std::time::Instant::now();
    while !d.shows(&h, "dest") && start.elapsed() < std::time::Duration::from_secs(5) {
        LinkDirs::wait(&mut h, 0.02);
    }
    assert!(d.shows(&h, "dest"), "into the folder it leads to");
    assert!(h.app.may_restart_for_update(), "opened");
}

/// As FileR restarts for an update, the new version started, the windows
/// other FileRs asked for meanwhile (the UI held up saving and starting it,
/// their senders maybe told they were taken) are opened, saved for the new
/// version to open, and their senders told so. FileR takes no more: one
/// asking then is refused at once, and asks the new version (#578).
#[test]
fn as_an_update_restarts_filer_the_windows_asked_for_meanwhile_are_opened_and_saved() {
    use std::sync::mpsc::TryRecvError;
    let mut h = Harness::new();
    let (tx, rx) = std::sync::mpsc::channel();
    h.app.take_requests_from(rx);
    let asked = h.dir.0.join("asked_restart_578");
    std::fs::create_dir_all(&asked).unwrap();
    h.step(Vec::new());
    let told = ask_for(&tx, &asked);
    h.app.take_last_requests();
    assert!(h.app.panels.iter().any(|p| p.tabs.iter().any(|t| t.path == asked)), "opened");
    let saved = serde_json::to_string(&h.app.state.windows).unwrap();
    assert!(saved.contains("asked_restart_578"), "saved for the new version: {saved}");
    assert_eq!(told.try_recv(), Ok(()), "told");
    let (later, refused) = crate::instance::Asked::sent(crate::instance::Request::NewWindow);
    assert!(tx.send(later).is_err(), "taken after the new version started");
    assert_eq!(refused.try_recv(), Err(TryRecvError::Disconnected), "refused at once");
}

/// Asked to close again with no job running, FileR closes at once though
/// it waits (Restart Manager asking, say): the jobs done with errors told,
/// or the Recycle Bin's refusals asked about (left as they were: nothing
/// begun yet) (#553).
#[test]
fn closing_asked_again_with_no_job_running_closes_at_once() {
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    for waits_for in ["errors told", "the Recycle Bin asking"] {
        let mut h = Harness::new();
        let refused = h.dir.0.join("big.bin");
        std::fs::write(&refused, b"x").unwrap();
        let (progress, _) = job_running(&mut h);
        h.app.jobs[0].kind = crate::ops::OpKind::Trash;
        h.step(Vec::new());
        h.commands.clear();
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        h.key(Key::Enter, Modifiers::NONE);
        {
            let mut p = progress.lock().unwrap();
            if waits_for == "errors told" {
                p.errors.push("x.txt: denied".into());
            } else {
                p.not_trashed.push((refused.clone(), "0x80270000".into()));
            }
            p.finished = true;
        }
        let waiting = |h: &Harness| match waits_for {
            "errors told" => h.app.overlay.jobs_close.as_ref().is_some_and(|c| c.stage == CloseStage::Failed),
            _ => h.dialog_shown("confirm"),
        };
        assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty() && waiting(h)), "{waits_for}");
        assert!(!h.quit_sent(), "{waits_for}: not closed yet");
        h.app.state.session = None;
        h.app.ask_close(ViewportId::ROOT);
        h.after_gather();
        assert!(h.quit_sent(), "{waits_for}: closed at once: {:?}", h.commands);
        assert!(h.app.state.session.is_some(), "{waits_for}: saved");
        assert!(refused.exists(), "{waits_for}: nothing deleted");
    }
}

/// FileR closing does not restart for an update put in place (it would
/// open again, closed as asked): not while it asks about the jobs, waits
/// for them or for what they ask, nor tells their errors, nor as it ends;
/// once closing is called off with no job running, it may (#553).
#[test]
fn filer_closing_does_not_restart_for_an_update() {
    use crate::overlay::CloseStage;
    use egui::{Key, ViewportId};
    let mut h = Harness::new();
    assert!(h.app.may_restart_for_update(), "no job, not closing");
    let (progress, _) = job_running(&mut h);
    h.step(Vec::new());
    assert!(!h.app.may_restart_for_update(), "a job running");
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    h.key(Key::Enter, Modifiers::NONE);
    {
        let mut p = progress.lock().unwrap();
        p.errors.push("x.txt: denied".into());
        p.finished = true;
    }
    assert!(step_for(&mut h, 2.0, |h| h.app.jobs.is_empty()));
    assert_eq!(h.app.overlay.jobs_close.as_ref().map(|c| c.stage), Some(CloseStage::Failed));
    assert!(!h.app.may_restart_for_update(), "telling the errors, no job running");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.jobs_close.is_none());
    assert!(h.app.may_restart_for_update(), "not closing, no job");
    // Waiting for what a job asked: the Recycle Bin's refusals.
    let (progress, _) = job_running(&mut h);
    h.app.jobs[0].kind = crate::ops::OpKind::Trash;
    h.step(Vec::new());
    h.app.ask_close(ViewportId::ROOT);
    h.after_gather();
    h.key(Key::Enter, Modifiers::NONE);
    {
        let mut p = progress.lock().unwrap();
        p.not_trashed.push((h.dir.0.join("big.bin"), "0x80270000".into()));
        p.finished = true;
    }
    assert!(step_for(&mut h, 2.0, |h| h.dialog_shown("confirm")));
    assert!(h.app.jobs.is_empty() && !h.app.may_restart_for_update(), "waiting for the answer, no job running");
    // Answered: FileR ends.
    h.settle_dialog();
    h.commands.clear();
    h.key(Key::Escape, Modifiers::NONE);
    assert!(step_for(&mut h, 1.0, |h| h.quit_sent()));
    assert!(h.app.overlay.jobs_close.is_none() && !h.app.may_restart_for_update(), "ending");
}

/// Windows shutting down or signing out: the frame drawn as a window is
/// told saves every window, as at exit, once for the end, and asks nothing
/// to close (Windows ends FileR itself) (#540).
#[test]
fn the_session_ending_saves_the_session_on_the_frame_drawn_for_it() {
    let mut h = Harness::new();
    h.step(Vec::new());
    h.app.state.session = None;
    h.commands.clear();
    crate::event_target::end_session();
    h.step(Vec::new());
    assert!(h.app.state.session.is_some(), "the windows are saved for the next start");
    let saved = crate::settings::State::load();
    assert!(saved.session.is_some(), "the state file holds the windows");
    h.app.state.session = None;
    h.step(Vec::new());
    assert!(h.app.state.session.is_none(), "saved again for the same end");
    assert!(!h.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Close)), "asked to close: {:?}", h.commands);
}

/// While a job runs, Windows is kept from shutting down or signing out,
/// told what FileR does (one kind of job, or several), from the moment the
/// job starts, by the main window whichever window started it; the jobs
/// done, it may end again (#543).
#[test]
fn a_job_running_keeps_the_session_from_ending_and_says_why() {
    use crate::event_target::end_held;
    use crate::i18n::tr;
    use crate::ops::{Job, OpKind, Progress};
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    h.step(Vec::new());
    assert_eq!(end_held(), None, "no job");
    let push = |h: &mut Harness, kind: OpKind| {
        let progress = Arc::new(Mutex::new(Progress::default()));
        h.app.jobs.push(Job { id: u64::MAX, kind, count: 1, progress: progress.clone(), cancel: Default::default() });
        progress
    };
    let finish = |h: &mut Harness, progress: &Arc<Mutex<Progress>>| {
        progress.lock().unwrap().finished = true;
        h.step(Vec::new());
    };
    for (kind, key) in [(OpKind::Copy, "job.shutdown.copy"), (OpKind::Move, "job.shutdown.move"), (OpKind::Trash, "job.shutdown.trash"), (OpKind::Delete, "job.shutdown.delete")] {
        let job = push(&mut h, kind);
        h.step(Vec::new());
        assert_eq!(end_held(), Some(tr(key)), "{kind:?}");
        finish(&mut h, &job);
        assert_eq!(end_held(), None, "{kind:?} done");
    }
    let (copy, delete) = (push(&mut h, OpKind::Copy), push(&mut h, OpKind::Delete));
    h.step(Vec::new());
    assert_eq!(end_held(), Some(tr("job.shutdown.several")), "two kinds");
    finish(&mut h, &copy);
    assert_eq!(end_held(), Some(tr("job.shutdown.delete")), "one kind left");
    finish(&mut h, &delete);
    assert_eq!(end_held(), None, "both done");
    // Held as the job starts, before any frame (nothing there to copy).
    let dest = h.app.tab().path.clone();
    h.app.start_job(OpKind::Copy, vec![dest.join("missing").join("none.txt")], Some(dest.clone()));
    assert_eq!(end_held(), Some(tr("job.shutdown.copy")), "as it starts");
    assert!(step_for(&mut h, 10.0, |h| h.app.jobs.is_empty()), "the job ends");
    assert_eq!(end_held(), None, "done");
    // Started in another window, the job has the main one keep the session
    // from ending: it refuses, with the reason set on it, as the job starts
    // and on the frames after; the other one lets it end.
    use windows_sys::Win32::System::Shutdown::ShutdownBlockReasonQuery;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SendMessageW, WM_QUERYENDSESSION};
    let (main, other) = (TestWindow::new((100, 100, 740, 500)), TestWindow::new((300, 200, 940, 600)));
    let tab = crate::tab::Tab::new(&h.ctx.clone(), dest.clone(), crate::settings::ViewMode::Details);
    h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.app.hwnd = main.0;
    h.app.wins.list[1].st.hwnd = other.0;
    let told = |hwnd: isize| {
        let may_end = unsafe { SendMessageW(hwnd as _, WM_QUERYENDSESSION, 0, 0) };
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let set = unsafe { ShutdownBlockReasonQuery(hwnd as _, buf.as_mut_ptr(), &mut n) } != 0;
        (may_end, set.then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)])))
    };
    h.app.activate(1);
    h.app.start_job(OpKind::Copy, vec![dest.join("missing").join("none.txt")], Some(dest));
    let copying = Some(tr("job.shutdown.copy"));
    assert_eq!([told(main.0), told(other.0)], [(0, copying.clone()), (1, None)], "(main, other) as it starts in the other");
    assert!(step_for(&mut h, 10.0, |h| h.app.jobs.is_empty()), "the job ends");
    assert_eq!([told(main.0), told(other.0)], [(1, None), (1, None)], "(main, other) done");
    // A job going on in the other window (one that ends only when told),
    // over the frames.
    h.app.activate(1);
    let job = push(&mut h, OpKind::Copy);
    h.step(Vec::new());
    assert_eq!([told(main.0), told(other.0)], [(0, copying), (1, None)], "(main, other) on the frame after");
    finish(&mut h, &job);
    assert_eq!([told(main.0), told(other.0)], [(1, None), (1, None)], "(main, other) that one done");
    h.app.activate(0);
    h.app.hwnd = 0;
    h.app.wins.list[1].st.hwnd = 0;
}

#[test]
fn drag_inspector_edge_resizes_and_double_click_resets() {
    use crate::app::{inspector_extent, INSPECTOR_H, INSPECTOR_MIN_H, INSPECTOR_MIN_W, INSPECTOR_W, TITLE_H};
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.exec(Cmd::ToggleInspector);
    h.step(Vec::new());
    let r = h.app.panel_rect(id);
    let area = Rect::from_min_max(Pos2::new(r.left(), r.top() + TITLE_H), r.max);
    let edge = |w: f32| area.right() - inspector_extent(area.width(), w, INSPECTOR_MIN_W);
    let y = area.center().y;

    // Drag the edge to the middle: the inspector takes half the panel.
    let x = edge(h.app.inspector_w);
    h.drag(Pos2::new(x, y), Pos2::new(area.center().x, y));
    assert!((h.app.inspector_w - 0.5).abs() < 0.01, "{}", h.app.inspector_w);

    // Dragged past the left end, the listing keeps its least width.
    let x = edge(h.app.inspector_w);
    h.drag(Pos2::new(x, y), Pos2::new(area.left() - 50.0, y));
    let w = inspector_extent(area.width(), h.app.inspector_w, INSPECTOR_MIN_W);
    assert!((area.width() - w - INSPECTOR_MIN_W).abs() < 1.0, "{w}");

    // A double click on the edge puts back the default.
    let x = edge(h.app.inspector_w);
    h.click(Pos2::new(x, y));
    h.click(Pos2::new(x, y));
    assert_eq!(h.app.inspector_w, INSPECTOR_W);

    // Below the list: drag the top edge up; the width stays as it was.
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step(Vec::new());
    let top = area.bottom() - inspector_extent(area.height(), h.app.inspector_h, INSPECTOR_MIN_H);
    let x = area.center().x;
    h.drag(Pos2::new(x, top), Pos2::new(x, area.bottom() - area.height() * 0.6));
    assert!((h.app.inspector_h - 0.6).abs() < 0.01, "{}", h.app.inspector_h);
    assert_eq!(h.app.inspector_w, INSPECTOR_W);
    assert_ne!(h.app.inspector_h, INSPECTOR_H);
}

/// A window kept in memory for the inspector's fitting (#415): at `rect`
/// on a work area of 1920 x 1040 pixels (a monitor of 1920 x 1080), its
/// least size 520 x 320.
fn fake_window(rect: (i32, i32, i32, i32), free: bool) {
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect, normal: rect, work: (0, 0, 1920, 1040), monitor: (0, 0, 1920, 1080), free, maximized: false, min: (520, 320) }));
}

fn fake_rect() -> (i32, i32, i32, i32) {
    crate::app::win_ops::WINDOW.get().unwrap().rect
}

fn move_fake(dx: i32, dy: i32) {
    let w = crate::app::win_ops::WINDOW.get().unwrap();
    let r = w.rect;
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect: (r.0 + dx, r.1 + dy, r.2 + dx, r.3 + dy), ..w }));
}

thread_local! {
    /// Pixels per point of the window kept in memory.
    static FAKE_PPP: std::cell::Cell<f32> = const { std::cell::Cell::new(1.0) };
}

impl Harness {
    /// Steps a frame with the screen as large as the window kept in memory
    /// (at `FAKE_PPP` pixels a point).
    fn step_fake(&mut self) {
        let r = fake_rect();
        let ppp = FAKE_PPP.get();
        self.time += 1.0 / 60.0;
        let mut raw = RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new((r.2 - r.0) as f32 / ppp, (r.3 - r.1) as f32 / ppp))),
            time: Some(self.time),
            ..Default::default()
        };
        raw.viewports.insert(egui::ViewportId::ROOT, egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() });
        let app = &mut self.app;
        let _ = self.ctx.run(raw, |ctx| app.frame(ctx));
    }

    /// The listing's width and height beside / above panel `id`'s inspector.
    fn listing_size(&self, id: u64) -> (f32, f32) {
        use crate::app::{inspector_extent, INSPECTOR_MIN_H, INSPECTOR_MIN_W, TITLE_H};
        let r = self.app.panel_rect(id);
        let (w, h) = (r.width(), r.height() - TITLE_H);
        match self.app.panel(id).unwrap().inspector.as_ref().map(|i| i.below) {
            None => (w, h),
            Some(false) => (w - inspector_extent(w, self.app.inspector_w, INSPECTOR_MIN_W), h),
            Some(true) => (w, h - inspector_extent(h, self.app.inspector_h, INSPECTOR_MIN_H)),
        }
    }
}

#[test]
fn inspector_widens_the_window_and_narrows_it_back_when_asked() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    let start = (100, 100, 1200, 600);
    fake_window(start, true);
    h.step_fake();
    let listing = h.listing_size(id);

    // Off (the default): the panel narrows, the window stays.
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();

    // On: the window widens on the right and the listing keeps its width;
    // closed, the window is as it was. Again and again.
    h.app.opts.inspector_grows_window = true;
    for n in 0..5 {
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        let r = fake_rect();
        assert!(r.2 > start.2 && (r.0, r.1, r.3) == (start.0, start.1, start.3), "#{n}: {r:?}");
        assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0, "#{n}: {:?} {listing:?}", h.listing_size(id));
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        assert_eq!(fake_rect(), start, "#{n}");
        assert_eq!(h.listing_size(id), listing, "#{n}");
    }

    // Below the listing: the window lengthens, the listing keeps its
    // height; moved to the right, the window is as wide as there and as
    // high as before.
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step_fake();
    h.step_fake();
    let r = fake_rect();
    assert!(r.3 > start.3 && (r.0, r.1, r.2) == (start.0, start.1, start.2), "{r:?}");
    assert!((h.listing_size(id).1 - listing.1).abs() <= 1.0, "{:?} {listing:?}", h.listing_size(id));
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    let r = fake_rect();
    assert!(r.2 > start.2 && r.3 == start.3, "{r:?}");
    assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0);
    // Closed from its own close button's place (the panel menu's checkbox
    // and the button close it as the key does).
    h.app.panel_mut(id).unwrap().show_or_hide_inspector();
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);

    // Its size dragged meanwhile: closing narrows the window by its size
    // then, the listing keeping its width.
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    h.app.inspector_w = 0.3;
    h.step_fake();
    let wide = h.listing_size(id).0;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert!((h.listing_size(id).0 - wide).abs() <= 1.0, "{:?} {wide}", h.listing_size(id));
    assert!(fake_rect().2 > start.2, "narrowed by the inspector, not put back: {:?}", fake_rect());
    h.app.inspector_w = crate::app::INSPECTOR_W;
}

#[test]
fn inspector_leaves_a_maximized_or_snapped_window_and_the_work_area_as_they_are() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.opts.inspector_grows_window = true;

    // Snapped: the panel narrows as without the option.
    let start = (0, 0, 960, 1040);
    fake_window(start, false);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
    // Freed, closing it does not narrow the window (it did not grow it).
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { free: true, ..crate::app::win_ops::WINDOW.get().unwrap() }));
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert_eq!(fake_rect(), start);

    // Near the right edge of the work area: moved left, not past its left
    // edge, and grown only as far as it fits.
    let start = (1000, 100, 1800, 700);
    fake_window(start, true);
    h.step_fake();
    let listing = h.listing_size(id);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    let r = fake_rect();
    assert!(r.2 == 1920 && r.0 < start.0 && r.0 >= 0, "{r:?}");
    assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start, "back where it was");

    let start = (100, 100, 1800, 700);
    fake_window(start, true);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), (0, 100, 1920, 700), "as wide as the work area");
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
}

#[test]
fn inspector_widening_the_window_goes_to_its_panel_alone() {
    let mut h = Harness::new();
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1300, 780);
    fake_window(start, true);
    h.app.exec(Cmd::SplitRight);
    h.step_fake();
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.active_panel = a;
    h.step_fake();
    let (wa, wb) = (h.listing_size(a), h.listing_size(b));
    let ratio = format!("{:?}", h.app.root);
    for _ in 0..3 {
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        assert!(fake_rect().2 > start.2);
        assert!((h.listing_size(a).0 - wa.0).abs() <= 1.0, "{:?} {wa:?}", h.listing_size(a));
        assert!((h.listing_size(b).0 - wb.0).abs() <= 1.0, "{:?} {wb:?}", h.listing_size(b));
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        assert_eq!(fake_rect(), start);
        assert_eq!(format!("{:?}", h.app.root), ratio, "the split as it was");
    }
}

#[test]
fn inspector_narrows_a_window_moved_since_back_to_its_size_and_saves_it_so() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1100, 600);
    fake_window(start, true);
    h.step_fake();
    let listing = h.listing_size(id);
    let size = |r: (i32, i32, i32, i32)| (r.2 - r.0, r.3 - r.1);

    // Grown, moved, closed: back to its size, where it is now.
    for n in 0..3 {
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        assert!(size(fake_rect()).0 > size(start).0);
        move_fake(150, 80);
        h.step_fake();
        h.app.exec(Cmd::ToggleInspector);
        h.step_fake();
        h.step_fake();
        let r = fake_rect();
        assert_eq!(size(r), size(start), "#{n}");
        assert_eq!((r.0, r.1), (start.0 + 150 * (n + 1), start.1 + 80 * (n + 1)), "#{n}");
        assert_eq!(h.listing_size(id), listing, "#{n}");
    }

    // Grown, moved and saved: kept at its size before (the inspector is
    // not kept), where it is now.
    fake_window(start, true);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    move_fake(-60, 40);
    h.step_fake();
    let kept = h.app.window_to_keep(0).0.unwrap();
    assert_eq!(kept.rect, (start.0 - 60, start.1 + 40, start.2 - 60, start.3 + 40));
    assert!(!kept.maximized);
    // Maximized meanwhile: kept maximized, going back to its size before.
    crate::app::win_ops::maximize();
    let kept = h.app.window_to_keep(0).0.unwrap();
    assert!(kept.maximized);
    assert_eq!(size(kept.rect), size(start));
    // Sized since: kept narrowed by the inspector's size, as closing it
    // narrows the window.
    crate::app::win_ops::restore();
    let grown = size(fake_rect());
    let r = fake_rect();
    crate::app::win_ops::set_window_rect(0, (r.0, r.1, r.2 + 100, r.3));
    h.step_fake();
    let kept = size(h.app.window_to_keep(0).0.unwrap().rect);
    assert!(kept.0 > size(start).0 && kept.0 < grown.0 + 100, "{kept:?}");
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert_eq!(size(fake_rect()), kept, "as closing it leaves it");
}

#[test]
fn inspector_opened_maximized_grows_where_the_window_goes_back_to() {
    use crate::app::win_ops::{maximize, restore};
    let mut h = Harness::new();
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1100, 600);
    fake_window(start, true);
    h.app.exec(Cmd::SplitRight);
    h.step_fake();
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.active_panel = b;
    h.step_fake();
    let (la, lb) = (h.listing_size(a), h.listing_size(b));
    let tree = format!("{:?}", h.app.root);
    let normal = || crate::app::win_ops::WINDOW.get().unwrap().normal;

    // Opened maximized: the window keeps its size, the panel narrows, the
    // splits stay; back from maximized, it is as large as it was and the
    // inspector, the listings as large as before.
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), (0, 0, 1920, 1040));
    assert_eq!(format!("{:?}", h.app.root), tree);
    assert!(normal().2 > start.2 && (normal().0, normal().1, normal().3) == (start.0, start.1, start.3), "{:?}", normal());
    restore();
    h.step_fake();
    h.step_fake();
    assert!((h.listing_size(a).0 - la.0).abs() <= 1.0 && (h.listing_size(b).0 - lb.0).abs() <= 1.0, "{:?} {:?}", h.listing_size(a), h.listing_size(b));
    // Closed then: as it was.
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
    assert_eq!(format!("{:?}", h.app.root), tree);

    // Opened and closed maximized: where it goes back to is as it was.
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert_eq!(normal(), start);
    restore();
    h.step_fake();
    assert_eq!(fake_rect(), start);
    assert_eq!(format!("{:?}", h.app.root), tree);

    // Grown, maximized, closed: back from maximized, as it was.
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert!(fake_rect().2 > start.2);
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(normal(), start);
    restore();
    h.step_fake();
    assert_eq!(fake_rect(), start);
    assert_eq!(format!("{:?}", h.app.root), tree);

    // Opened maximized and kept: saved as without the inspector.
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    let kept = h.app.window_to_keep(0).0.unwrap();
    assert!(kept.maximized);
    assert_eq!(kept.rect, start);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    restore();
    h.step_fake();
}

#[test]
fn inspector_in_full_screen_grows_the_window_once_out_of_it() {
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1100, 600);
    fake_window(start, true);
    h.step_fake();
    let listing = h.listing_size(id);
    // Full screen (the window kept in memory stays where it goes back to).
    h.app.wins.list[0].normal = Some((start, false));
    h.app.fullscreen = true;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start, "not in full screen");
    assert_eq!(h.app.window_to_keep(0).0.unwrap().rect, start);
    leave_full_screen(&mut h, start);
    assert!(fake_rect().2 > start.2, "out of it: grown");
    assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0);
    // Closed in full screen: narrowed back once out of it.
    h.app.wins.list[0].normal = Some((fake_rect(), false));
    h.app.fullscreen = true;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert!(fake_rect().2 > start.2);
    assert_eq!(h.app.window_to_keep(0).0.unwrap().rect, start, "saved as without the inspector");
    let back = fake_rect();
    leave_full_screen(&mut h, back);
    assert_eq!(fake_rect(), start);
    // Opened and closed in full screen: nothing.
    h.app.wins.list[0].normal = Some((start, false));
    h.app.fullscreen = true;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    leave_full_screen(&mut h, start);
    assert_eq!(fake_rect(), start);

    // Maximized, then full screen, opened there: out of it, maximized
    // still (winit puts back where it goes back to as it leaves full
    // screen); back from maximized, grown; closed, as it was.
    crate::app::win_ops::maximize();
    h.step_fake();
    h.app.wins.list[0].normal = Some((start, true));
    h.app.fullscreen = true;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    let w = crate::app::win_ops::WINDOW.get().unwrap();
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect: w.monitor, ..w }));
    h.app.fullscreen = false;
    h.step_fake();
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect: w.work, normal: start, ..w }));
    settle_out_of_full_screen(&mut h);
    crate::app::win_ops::restore();
    h.step_fake();
    h.step_fake();
    assert!(fake_rect().2 > start.2, "{:?}", fake_rect());
    assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
}

/// Out of full screen: a frame with the window still over the screen (winit
/// puts it back once the frame is over), then back at `back`.
fn leave_full_screen(h: &mut Harness, back: (i32, i32, i32, i32)) {
    let w = crate::app::win_ops::WINDOW.get().unwrap();
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect: w.monitor, ..w }));
    h.app.fullscreen = false;
    h.step_fake();
    crate::app::win_ops::WINDOW.set(Some(crate::app::win_ops::FakeWindow { rect: back, ..w }));
    settle_out_of_full_screen(h);
}

/// The frames let pass out of full screen before the growth is put, and
/// one more.
fn settle_out_of_full_screen(h: &mut Harness) {
    for _ in 0..4 {
        h.step_fake();
    }
}

/// Full screen: what the window goes back to is where it is (the window
/// kept in memory stays there).
fn enter_full_screen(h: &mut Harness) {
    h.app.wins.list[0].normal = Some((fake_rect(), false));
    h.app.fullscreen = true;
    h.step_fake();
}

#[test]
fn inspector_closed_in_full_screen_and_opened_again_there_fits_the_window_once_out_of_it() {
    use crate::app::win_ops::{FakeWindow, WINDOW};
    let mut h = Harness::new();
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1100, 600);
    fake_window(start, true);
    h.app.exec(Cmd::SplitRight);
    h.step_fake();
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.active_panel = b;
    h.step_fake();
    let (la, lb) = (h.listing_size(a), h.listing_size(b));
    let tree = format!("{:?}", h.app.root);
    let near = |x: (f32, f32), y: (f32, f32)| (x.0 - y.0).abs() <= 1.0 && (x.1 - y.1).abs() <= 1.0;
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    let grown = fake_rect();
    assert!(grown.2 > start.2);

    // Closed in full screen and opened again the same way: as it is.
    enter_full_screen(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert_eq!(h.app.window_to_keep(0).0.unwrap().rect, start);
    assert_eq!(format!("{:?}", h.app.window_to_keep(0).1), tree);
    leave_full_screen(&mut h, grown);
    assert_eq!(fake_rect(), grown);
    assert!(near(h.listing_size(a), la) && near(h.listing_size(b), lb), "{:?} {:?}", h.listing_size(a), h.listing_size(b));

    // Closed and opened below: out of it, as wide as at first and taller,
    // the listing as large (the one beside as wide).
    enter_full_screen(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step_fake();
    assert_eq!(h.app.window_to_keep(0).0.unwrap().rect, start);
    assert_eq!(format!("{:?}", h.app.window_to_keep(0).1), tree);
    leave_full_screen(&mut h, grown);
    let taller = fake_rect();
    assert_eq!((taller.0, taller.2), (start.0, start.2), "{taller:?}");
    assert!(taller.3 - taller.1 > start.3 - start.1, "{taller:?}");
    assert!((h.listing_size(a).0 - la.0).abs() <= 1.0 && near(h.listing_size(b), lb), "{:?} {:?}", h.listing_size(a), h.listing_size(b));

    // Moved to the right there: out of it, as grown at first.
    enter_full_screen(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    leave_full_screen(&mut h, taller);
    assert_eq!(fake_rect(), grown);
    assert!(near(h.listing_size(a), la) && near(h.listing_size(b), lb), "{:?} {:?}", h.listing_size(a), h.listing_size(b));

    // Closed, opened below and closed again there: out of it, as it was.
    enter_full_screen(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step_fake();
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step_fake();
    assert_eq!(h.app.window_to_keep(0).0.unwrap().rect, start);
    leave_full_screen(&mut h, grown);
    assert_eq!(fake_rect(), start);
    assert_eq!(format!("{:?}", h.app.root), tree);

    // Closed the frame after full screen, the window not back yet:
    // narrowed once it is.
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), grown);
    enter_full_screen(&mut h);
    let w = WINDOW.get().unwrap();
    WINDOW.set(Some(FakeWindow { rect: w.monitor, ..w }));
    h.app.fullscreen = false;
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    WINDOW.set(Some(FakeWindow { rect: grown, ..w }));
    settle_out_of_full_screen(&mut h);
    assert_eq!(fake_rect(), start);
    assert_eq!(format!("{:?}", h.app.root), tree);
}

#[test]
fn inspector_fits_a_window_maximized_over_the_whole_monitor_once_out_of_full_screen() {
    use crate::app::win_ops::{maximize, restore, FakeWindow, WINDOW};
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.opts.inspector_grows_window = true;
    let start = (100, 100, 1100, 600);
    fake_window(start, true);
    // The taskbar hides itself: the work area is the whole monitor, and
    // so is the window maximized.
    let w = WINDOW.get().unwrap();
    WINDOW.set(Some(FakeWindow { work: w.monitor, ..w }));
    h.step_fake();
    let listing = h.listing_size(id);
    let normal = || WINDOW.get().unwrap().normal;
    let full_screen_maximized = |h: &mut Harness| {
        h.app.wins.list[0].normal = Some((normal(), true));
        h.app.fullscreen = true;
        h.step_fake();
    };

    // Opened maximized, closed in full screen: out of it (maximized
    // still), where it goes back to is as it was.
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    assert!(normal().2 > start.2);
    full_screen_maximized(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    leave_full_screen(&mut h, w.monitor);
    assert_eq!(normal(), start);
    restore();
    h.step_fake();
    assert_eq!(fake_rect(), start);

    // The same, back from maximized just out of full screen: as it was.
    maximize();
    h.step_fake();
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    full_screen_maximized(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.app.fullscreen = false;
    h.step_fake();
    restore();
    settle_out_of_full_screen(&mut h);
    assert_eq!(fake_rect(), start);

    // Opened in full screen: out of it, where it goes back to grows; back
    // from maximized, grown, the listing as large; closed, as it was.
    maximize();
    h.step_fake();
    full_screen_maximized(&mut h);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    leave_full_screen(&mut h, w.monitor);
    assert!(normal().2 > start.2, "{:?}", normal());
    restore();
    h.step_fake();
    h.step_fake();
    assert!(fake_rect().2 > start.2);
    assert!((h.listing_size(id).0 - listing.0).abs() <= 1.0);
    h.app.exec(Cmd::ToggleInspector);
    h.step_fake();
    h.step_fake();
    assert_eq!(fake_rect(), start);
}

#[test]
fn inspector_in_a_split_window_at_125_percent_narrows_it_back_exactly() {
    let mut h = Harness::new();
    h.app.opts.inspector_grows_window = true;
    FAKE_PPP.set(1.25);
    let start = (100, 100, 1301, 601);
    fake_window(start, true);
    h.app.exec(Cmd::SplitRight);
    h.step_fake();
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    for (n, id) in [b, a, b].into_iter().enumerate() {
        h.app.active_panel = id;
        h.step_fake();
        let (la, lb) = (h.listing_size(a), h.listing_size(b));
        let tree = format!("{:?}", h.app.root);
        let cmd = if n == 1 { Cmd::ToggleInspectorLayout } else { Cmd::ToggleInspector };
        h.app.exec(cmd);
        h.step_fake();
        h.step_fake();
        assert_ne!(fake_rect(), start, "#{n}");
        assert!((h.listing_size(a).0 - la.0).abs() <= 1.0 && (h.listing_size(b).0 - lb.0).abs() <= 1.0, "#{n}");
        assert!((h.listing_size(id).1 - if id == a { la.1 } else { lb.1 }).abs() <= 1.0, "#{n}");
        h.app.exec(cmd);
        h.step_fake();
        h.step_fake();
        assert_eq!(fake_rect(), start, "#{n}");
        assert_eq!(format!("{:?}", h.app.root), tree, "#{n}");
    }
    FAKE_PPP.set(1.0);
}

#[test]
fn growth_for_the_inspector_keeps_the_listing_and_the_window_kept_is_as_before() {
    use crate::app::{growth_for, grown_rect, inspector_extent, ungrow, Grown, INSPECTOR_MAX, INSPECTOR_MIN, INSPECTOR_MIN_W, TITLE_H};
    for listing in [200.0, 300.0, 640.0, 777.0, 1500.0] {
        for share in [INSPECTOR_MIN, 0.3, 0.42, 0.5, 0.77, INSPECTOR_MAX] {
            let d = growth_for(listing, share, INSPECTOR_MIN_W);
            assert!((listing + d - inspector_extent(listing + d, share, INSPECTOR_MIN_W) - listing).abs() < 0.01, "{listing} {share} {d}");
        }
    }
    let work = (0, 0, 1920, 1040);
    assert_eq!(grown_rect((100, 50, 900, 650), (300, 0), work), (100, 50, 1200, 650));
    assert_eq!(grown_rect((100, 50, 900, 650), (0, 300), work), (100, 50, 900, 950));
    assert_eq!(grown_rect((100, 50, 900, 650), (0, 600), work), (100, 0, 900, 1040), "moved up as it must");
    assert_eq!(grown_rect((1500, 50, 1900, 650), (300, 0), work), (1220, 50, 1920, 650));
    assert_eq!(grown_rect((0, 0, 1920, 1040), (300, 300), work), (0, 0, 1920, 1040));
    assert_eq!(grown_rect((-50, 0, 1000, 600), (2000, 0), work), (-50, 0, 1870, 600), "not moved right, as wide as the work area");
    // A window on the monitor above (its work area above the main one's).
    assert_eq!(grown_rect((100, -1000, 900, -400), (0, 600), (0, -1080, 1920, 0)), (100, -1080, 900, 0));

    // Saved while grown, a window is kept as closing its inspector would
    // leave it (the inspector is not kept): as it was before, where it is
    // now if only moved; else narrowed by the inspector's size now.
    let split = || crate::layout::Node::Split { vertical: false, ratio: 0.6, a: Box::new(crate::layout::Node::Leaf(1)), b: Box::new(crate::layout::Node::Leaf(2)) };
    let ratio = |n: &crate::layout::Node| match n {
        crate::layout::Node::Split { ratio, .. } => *ratio,
        _ => 0.0,
    };
    let rects = [(1, Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(599.0, 600.0))), (2, Rect::from_min_max(Pos2::new(600.0, 0.0), Pos2::new(1600.0, 600.0)))];
    let g = Grown { below: false, before: (0, 0, 1000, 600), after: (0, 0, 1600, 600), share: 0.4, ratios: vec![(Vec::new(), 0.5, 0.6)], put: crate::app::Put::Window, closing: false, prior: None };
    let shares = (0.4, 0.45);
    let mut root = split();
    assert_eq!(ungrow((0, 0, 1600, 600), &mut root, &rects, &[(2, &g)], shares, 1.0, TITLE_H), (0, 0, 1000, 600));
    assert_eq!(ratio(&root), 0.5);
    let mut root = split();
    assert_eq!(ungrow((300, 200, 1900, 800), &mut root, &rects, &[(2, &g)], shares, 1.0, TITLE_H), (300, 200, 1300, 800), "moved");
    assert_eq!(ratio(&root), 0.5);
    // Sized since (the window, or the inspector's share): narrowed by the
    // inspector's size now (0.3 of the panel's 1000 points: 300).
    let mut root = split();
    assert_eq!(ungrow((0, 0, 1600, 600), &mut root, &rects, &[(2, &g)], (0.3, 0.45), 1.0, TITLE_H), (0, 0, 1300, 600));
    assert!((ratio(&root) - 600.0 / 1300.0).abs() < 0.001, "{}", ratio(&root));
    let mut root = split();
    assert_eq!(ungrow((0, 0, 1700, 600), &mut root, &rects, &[(2, &g)], shares, 1.25, TITLE_H), (0, 0, 1200, 600), "400 points at 125%");
}

impl Harness {
    /// Press and release `key` with `mods`.
    fn key(&mut self, key: egui::Key, mods: Modifiers) {
        self.mods = mods;
        let ev = |pressed| Event::Key { key, physical_key: None, pressed, repeat: false, modifiers: mods };
        self.step(vec![ev(true)]);
        self.step(vec![ev(false)]);
        self.mods = Modifiers::NONE;
        self.step(Vec::new());
    }
}

#[test]
fn tab_keeps_moving_between_panels_and_ctrl_tab_between_tabs() {
    let mut h = Harness::new();
    h.app.sidebar_visible = false;
    h.app.exec(Cmd::SplitRight);
    h.step(Vec::new());
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    assert_eq!(ids.len(), 2);
    let start = h.app.active_panel;
    for n in 1..=4 {
        h.key(egui::Key::Tab, Modifiers::NONE);
        assert_eq!(h.app.active_panel == start, n % 2 == 0, "Tab #{n}");
    }
    for n in 1..=4 {
        h.key(egui::Key::Tab, Modifiers::SHIFT);
        assert_eq!(h.app.active_panel == start, n % 2 == 0, "Shift+Tab #{n}");
    }

    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    assert_eq!(h.app.active().tabs.len(), 3);
    assert_eq!(h.app.active().active, 2);
    for want in [0, 1, 2, 0] {
        h.key(egui::Key::Tab, Modifiers::CTRL);
        assert_eq!(h.app.active().active, want, "Ctrl+Tab");
    }
    for want in [2, 1, 0, 2] {
        h.key(egui::Key::Tab, Modifiers::CTRL | Modifiers::SHIFT);
        assert_eq!(h.app.active().active, want, "Ctrl+Shift+Tab");
    }
}

#[test]
fn tab_reaches_each_open_inspector_after_its_listing() {
    use egui::Key;
    let mut h = Harness::new();
    h.app.exec(Cmd::SplitRight);
    h.step(Vec::new());
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let a = ids[0];
    h.app.active_panel = a;
    h.app.exec(Cmd::ToggleInspector);
    h.step(Vec::new());
    let at = |h: &Harness| {
        if h.app.side_focus {
            "side".to_string()
        } else {
            format!("{}{}", if h.app.active_panel == a { "a" } else { "b" }, if h.app.insp_focus { "+i" } else { "" })
        }
    };
    let mut seen = Vec::new();
    for _ in 0..4 {
        h.key(Key::Tab, Modifiers::NONE);
        seen.push(at(&h));
    }
    assert_eq!(seen, ["a+i", "b", "side", "a"], "Tab");
    seen.clear();
    for _ in 0..4 {
        h.key(Key::Tab, Modifiers::SHIFT);
        seen.push(at(&h));
    }
    assert_eq!(seen, ["side", "b", "a+i", "a"], "Shift+Tab");
    // Ctrl+F goes from the inspector to the listing's filter.
    h.key(Key::Tab, Modifiers::NONE);
    assert_eq!(at(&h), "a+i");
    h.key(Key::F, Modifiers::CTRL);
    assert!(h.app.filter_focus && !h.app.insp_focus);
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(at(&h), "a");
    // Closed, the inspector gives the keys back to its listing.
    h.key(Key::Tab, Modifiers::NONE);
    assert_eq!(at(&h), "a+i");
    h.key(Key::Space, Modifiers::NONE);
    assert!(h.app.active().inspector.is_none());
    assert_eq!(at(&h), "a");
}

/// A folder of its own for a test's file `name` (the tests run side by side:
/// two with the same name would change and remove each other's).
fn inspector_dir(name: &str) -> PathBuf {
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    std::env::temp_dir().join(format!("filer_insp_{}_{}_{n}", name.replace('.', "_"), std::process::id()))
}

/// A folder with `name` holding `text`, shown in the first panel with the
/// file under the cursor and the inspector open.
fn file_in_inspector(h: &mut Harness, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
    show_in_inspector(h, inspector_dir(name), name, text)
}

/// `dir` holding `name` with `text`, shown as `file_in_inspector` does.
fn show_in_inspector(h: &mut Harness, dir: PathBuf, name: &str, text: impl AsRef<[u8]>) -> PathBuf {
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join(name), text).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    h.app.tab_mut().move_cursor(0, false);
    h.app.exec(Cmd::ToggleInspector);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // The file is read in the background.
    let start = std::time::Instant::now();
    while h.app.active().inspector.as_ref().is_some_and(|i| i.is_loading()) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step(Vec::new());
    }
    h.step(Vec::new());
    dir
}

/// What the active panel's inspector shows, in short.
fn inspector_shows(h: &Harness) -> String {
    h.app.active().inspector.as_ref().map(|i| i.shown()).unwrap_or_default()
}

/// How many times the active panel's inspector read what it shows.
fn inspector_reads(h: &Harness) -> usize {
    h.app.active().inspector.as_ref().map(|i| i.reads()).unwrap_or_default()
}

/// Steps for `secs` seconds (the inspector asks what it shows whether it
/// changed once a second), or until `done` holds; whether it did.
fn step_for(h: &mut Harness, secs: f32, done: impl Fn(&Harness) -> bool) -> bool {
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_secs_f32(secs) {
        h.step(Vec::new());
        if done(h) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

#[test]
fn icons_and_the_inspectors_thumbnail_are_made_for_the_scale_of_the_window() {
    use crate::icons::IconKey;
    let mut h = Harness::new();
    // A folder with a file in it, and a bitmap Windows makes a thumbnail of
    // that the inspector shows as neither text nor an image (`.dib`).
    let dir = inspector_dir("scale");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("inner.txt"), "x").unwrap();
    let (w, ht) = (200u32, 100u32);
    let mut bmp = b"BM".to_vec();
    for v in [54 + w * ht * 3, 0, 54, 40, w, ht] {
        bmp.extend_from_slice(&v.to_le_bytes());
    }
    bmp.extend_from_slice(&[1, 0, 24, 0]);
    bmp.extend_from_slice(&[0u8; 24]);
    bmp.extend(std::iter::repeat_n([0u8, 0, 255], (w * ht) as usize).flatten());
    std::fs::write(dir.join("wide.dib"), bmp).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let thumbs = |h: &Harness| h.app.icons.asked().into_iter().filter(|(k, _)| matches!(k, IconKey::Thumb(..))).map(|(_, px)| px).collect::<Vec<_>>();
    // The sizes of the icons asked for.
    let small = |h: &Harness| {
        let mut v: Vec<u32> = h.app.icons.asked().into_iter().filter(|(k, _)| !matches!(k, IconKey::Thumb(..) | IconKey::Overlay(_))).map(|(_, px)| px).collect();
        v.sort();
        v.dedup();
        v
    };
    h.app.exec(Cmd::ToggleInspector);
    for (ppp, icon_px, thumb_px) in [(2.5, 40, 512), (3.0, 48, 640), (1.25, 32, 256)] {
        // On a monitor of this scale, with nothing made yet.
        h.ctx.set_pixels_per_point(ppp);
        h.app.icons.clear();
        // The tab strip, the sidebar and the inspector of a folder.
        h.app.tab_mut().move_cursor(0, false);
        assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "inner.txt"), "shows {:?}", inspector_shows(&h));
        // The GoTo palette listing the folder.
        let mut st = crate::palette::PaletteState::default();
        st.query = format!("{}\\", dir.display());
        h.app.overlay.popup = Some(crate::app::Popup::GoTo { st, collapsed: Default::default(), nav: Default::default() });
        let wide = crate::ui_chrome::icon_source(&dir.join("wide.dib"));
        assert!(step_for(&mut h, 5.0, |h| h.app.icons.asked().iter().any(|(k, _)| matches!(k, IconKey::Item(s, 0) if *s == wide))), "the palette lists the folder at {ppp}");
        h.app.overlay.popup = None;
        // Not drawn larger than made; the listing's own (20 px at 125 %)
        // aside, the 16 pt icons share one size.
        let made = small(&h);
        assert!(made.iter().all(|&px| px as f32 >= 16.0 * ppp) && made.contains(&icon_px), "at {ppp} pixels per point: {made:?}");
        // The thumbnail of the bitmap.
        h.app.tab_mut().move_cursor(1, false);
        assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(binary)"), "shows {:?}", inspector_shows(&h));
        step_for(&mut h, 0.2, |_| false);
        assert_eq!(thumbs(&h), [thumb_px], "at {ppp} pixels per point");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn icons_zoomed_through_are_let_go_of_as_thumbnails_are() {
    let mut h = Harness::new();
    let dir = inspector_dir("zoom_icons");
    std::fs::create_dir_all(&dir).unwrap();
    // Programs, each with an icon of its own, shown without thumbnails (so
    // the icon views draw their icons).
    let n = 40;
    for i in 0..n {
        std::fs::write(dir.join(format!("p{i:02}.exe")), "x").unwrap();
    }
    h.ctx.set_pixels_per_point(1.25);
    h.app.opts.thumbnails = crate::settings::Thumbnails::Never;
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, n);
    h.app.panel_mut(id).unwrap().tab_mut().set_zoom(30);
    // Steps until no more icons are asked for or made.
    let settle = |h: &mut Harness| {
        let made = |h: &Harness| (h.app.icons.asked().len(), h.app.icons.icons_kept_for_good().len());
        let (mut last, mut same) = (made(h), 0);
        let start = std::time::Instant::now();
        while same < 8 && start.elapsed() < std::time::Duration::from_secs(10) {
            h.step(Vec::new());
            std::thread::sleep(std::time::Duration::from_millis(20));
            let now = made(h);
            if now == last {
                same += 1;
            } else {
                (last, same) = (now, 0);
            }
        }
    };
    settle(&mut h);
    // Ctrl + wheel up to the largest icons: each step draws them in another
    // size. Only the 16 pt icons (the tabs', the sidebar's: 32 px at 125 %)
    // are kept for good.
    for _ in 0..14 {
        h.app.panel_mut(id).unwrap().tab_mut().zoom_step(true);
        settle(&mut h);
    }
    assert_eq!(h.app.panel(id).unwrap().tab().zoom, 100);
    let kept = h.app.icons.icons_kept_for_good();
    assert!(kept.iter().all(|&px| px <= 32), "kept for good: {kept:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn icons_of_the_items_dragged_are_let_go_of_as_thumbnails_are() {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    let mut h = Harness::new();
    let dir = inspector_dir("drag_icons");
    std::fs::create_dir_all(&dir).unwrap();
    let n = 12;
    for i in 0..n {
        std::fs::write(dir.join(format!("p{i:02}.exe")), "x").unwrap();
    }
    h.ctx.set_pixels_per_point(1.25);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, n);
    let r = h.app.panel_rect(id);
    let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
    let row_h = h.app.row_h(16.0);
    let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
    let name_x = r.left() + 120.0;
    // Each item dragged in turn and let go of on itself, held until its
    // icon is on the card (in 120 px at 125 %).
    for i in 0..n {
        let at = Pos2::new(name_x, top + i as f32 * pitch + row_h / 2.0);
        h.move_to(at);
        h.button(true);
        for k in 1..=6 {
            h.move_to(at + Vec2::new(10.0 * k as f32, 0.0));
        }
        let carded = |h: &Harness| h.app.icons.asked().iter().filter(|(_, px)| *px == 120).count() > i && h.app.icons.being_made() == 0;
        let start = std::time::Instant::now();
        while !carded(&h) {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "the card of item {i} is never made");
            h.move_to(at + Vec2::new(60.0, 0.0));
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        assert!(egui::DragAndDrop::has_any_payload(&h.ctx), "item {i} is dragged");
        h.move_to(at);
        h.button(false);
        h.step(Vec::new());
    }
    let drags = h.app.icons.asked().iter().filter(|(_, px)| *px == 120).count();
    assert_eq!(drags, n, "one card for each item");
    // Only the 16 pt icons (32 px at 125 %) are kept for good.
    let kept = h.app.icons.icons_kept_for_good();
    assert!(kept.iter().all(|&px| px <= 32), "kept for good: {kept:?}");
    assert!(std::fs::read_dir(&dir).unwrap().count() == n, "nothing moved");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_reads_a_file_again_when_it_is_written_and_only_then() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.txt", "one");
    assert_eq!(inspector_shows(&h), "one");
    assert_eq!(inspector_reads(&h), 1);
    // Not changed, it is not read again (though asked whether it changed).
    step_for(&mut h, 2.5, |_| false);
    assert_eq!(inspector_reads(&h), 1, "an unchanged file is not read again");
    // Written in place (its folder does not change, so neither does the
    // listing), it is read again with the cursor left on it.
    std::fs::write(dir.join("a.txt"), "two\nlines").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "two\nlines"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 2.5, |_| false);
    assert_eq!(inspector_reads(&h), 2, "read again once");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Left alone with a file shown, the inspector asks for no frame while the
/// file stays as it is (#533: the app drew every second for it), and with
/// only the frames asked for drawn still shows the file written in place.
/// Here the folder's watch (#530) finds it written too; the inspector's
/// own looking again, for what the watch finds late (a large or slow
/// folder, whose items it reads again only now and then), is seen by
/// `inspector::tests::a_file_shown_is_asked_again_undrawn_and_told_only_once_written`.
#[test]
fn the_inspector_left_alone_shows_its_file_written_in_place() {
    let mut h = Harness::new();
    h.app.icons.ask_no_frame_to_retry();
    let dir = TestDir(file_in_inspector(&mut h, "alone.txt", "one"));
    // A frame of the windows as eframe draws it: the delay it asks for the
    // next.
    let frame = |h: &mut Harness| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
        let app = &mut h.app;
        h.ctx.run(raw, |ctx| app.frame_with_windows(ctx)).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    // Draws the frames asked for (at once, or by what works in the
    // background) for `secs`, or until `done` holds; the delays the frames
    // drawn asked for the next (none: `MAX`; one asked for at once is two
    // frames, the first asking for the next at once).
    let draw_asked = |h: &mut Harness, secs: f32, done: &dyn Fn(&Harness) -> bool| {
        let mut delays = Vec::new();
        let start = std::time::Instant::now();
        while start.elapsed() < std::time::Duration::from_secs_f32(secs) && !done(h) {
            if h.ctx.has_requested_repaint() {
                delays.push(frame(h));
            } else {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        delays
    };
    draw_asked(&mut h, 2.0, &|_| false);
    let reads = inspector_reads(&h);
    let alone = draw_asked(&mut h, 3.0, &|_| false);
    assert!(alone.iter().all(|d| d.is_zero() || *d == std::time::Duration::MAX), "left alone, frames asked for in {alone:?}");
    assert_eq!((inspector_shows(&h), inspector_reads(&h)), ("one".to_string(), reads), "read again though the same");
    std::fs::write(dir.0.join("alone.txt"), "two\nlines").unwrap();
    draw_asked(&mut h, 5.0, &|h| inspector_shows(h) == "two\nlines");
    assert_eq!(inspector_shows(&h), "two\nlines", "not shown written with only the frames asked for drawn");
}

#[test]
fn f5_reads_the_file_in_the_inspector_again() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "f5.txt", "alpha");
    let file = dir.join("f5.txt");
    let modified = std::fs::metadata(&file).unwrap().modified().unwrap();
    // Changed with the same size and time of change: only F5 shows it.
    std::fs::write(&file, "bravo").unwrap();
    std::fs::File::options().write(true).open(&file).unwrap().set_modified(modified).unwrap();
    step_for(&mut h, 1.5, |_| false);
    assert_eq!(inspector_shows(&h), "alpha");
    h.app.exec(Cmd::Refresh);
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "bravo"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 1.5, |_| false);
    assert_eq!(inspector_reads(&h), 2, "F5 reads it once");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_csv_shown_as_a_table_gains_rows_and_columns() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "t.csv", "a,b\n1,2");
    assert!(h.app.active().inspector.as_ref().unwrap().shows_table());
    std::fs::write(dir.join("t.csv"), "a,b,c,d\n1,2,3,4\n5,6,7,8\n9,10,11,12\n13,14,15,16").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h).ends_with("13,14,15,16")), "shows {:?}", inspector_shows(&h));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(h.app.active().inspector.as_ref().unwrap().shows_table());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_table_measures_its_columns_again_at_another_scale_and_language() {
    let mut h = Harness::new();
    let cells = ["Proportional text in a column", "直接說話的人們這是一個", "x"];
    let dir = file_in_inspector(&mut h, "w.csv", format!("{}\n1,2,3\n", cells.join(",")));
    assert!(h.app.active().inspector.as_ref().unwrap().shows_table());
    let font_px = h.app.opts.inspector_font_size * 96.0 / 72.0;
    // The widths drawn, and those of the cells measured as the table does
    // with the fonts of this frame.
    let widths = |h: &Harness| h.app.active().inspector.as_ref().unwrap().table_widths().unwrap();
    let measured = |h: &Harness| -> Vec<f32> {
        cells
            .iter()
            .map(|c| {
                let w = h.ctx.fonts(|f| f.layout_no_wrap(c.to_string(), egui::FontId::proportional(font_px), egui::Color32::WHITE).size().x);
                (w + 16.0).clamp(40.0, 320.0)
            })
            .collect()
    };
    let mut seen = Vec::new();
    for (ppp, lang) in [(1.0, "en"), (1.25, "en"), (1.25, "ja"), (1.0, "ja")] {
        h.ctx.set_pixels_per_point(ppp);
        crate::i18n::set_language(lang);
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert_eq!(widths(&h), measured(&h), "at {ppp} pixels per point in {lang}");
        seen.push(widths(&h));
    }
    seen.dedup();
    assert!(seen.len() >= 2, "each scale measures its own: {seen:?}");
    crate::i18n::set_language("en");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_read_slowly_and_changed_each_second_is_still_shown_as_it_changes() {
    let mut h = Harness::new();
    let name = "slow_read.txt";
    let dir = inspector_dir(name);
    let file = dir.join(name);
    // Reading it takes longer than the time between its changes.
    crate::inspector::read_slowly(&file, std::time::Duration::from_millis(1500));
    let dir = show_in_inspector(&mut h, dir, name, "v0");
    assert_eq!(inspector_shows(&h), "v0");
    let start = std::time::Instant::now();
    let (mut n, mut seen) = (0, Vec::new());
    while start.elapsed() < std::time::Duration::from_secs(7) {
        let due = (start.elapsed().as_millis() / 700) as usize + 1;
        if due > n && n < 9 {
            n = due.min(9);
            std::fs::write(&file, format!("v{n}{}", "-".repeat(n))).unwrap();
        }
        h.step(Vec::new());
        let s = inspector_shows(&h);
        if seen.last() != Some(&s) {
            seen.push(s);
        }
        std::thread::sleep(std::time::Duration::from_millis(16));
    }
    assert!(seen.len() >= 3, "shown while it changed: {seen:?}");
    let last = format!("v{n}{}", "-".repeat(n));
    assert!(step_for(&mut h, 6.0, |h| inspector_shows(h) == last), "shows {:?}, not {last:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_text_chosen_stays_chosen_when_the_file_grows() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "log.txt", "first\nsecond");
    h.app.active_mut().inspector.as_mut().unwrap().select_all();
    let chosen = |h: &Harness| h.app.active().inspector.as_ref().unwrap().selected_text();
    assert_eq!(chosen(&h).as_deref(), Some("first\r\nsecond"));
    std::fs::write(dir.join("log.txt"), "first\nsecond\nthird").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "first\nsecond\nthird"), "shows {:?}", inspector_shows(&h));
    assert_eq!(chosen(&h).as_deref(), Some("first\r\nsecond"), "the lines chosen are still there");
    // Shorter than the choice, the file lets go of it.
    std::fs::write(dir.join("log.txt"), "x").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "x"), "shows {:?}", inspector_shows(&h));
    assert_eq!(chosen(&h), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_cannot_be_read_again_for_a_moment_keeps_what_was_shown() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "held.txt", "before");
    let file = dir.join("held.txt");
    {
        // Written by another that lets no one else read it meanwhile.
        let mut held = std::fs::OpenOptions::new().write(true).truncate(true).share_mode(0).open(&file).unwrap();
        held.write_all(b"after, longer").unwrap();
        held.flush().unwrap();
        step_for(&mut h, 3.5, |_| false);
        assert_eq!(inspector_shows(&h), "before", "not an error in place of the text");
    }
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "after, longer"), "read again at the next check: {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn f5_shows_why_the_file_in_the_inspector_cannot_be_read() {
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "f5held.txt", "before");
    {
        // Held by another that lets no one else read it.
        let _held = std::fs::OpenOptions::new().read(true).share_mode(0).open(dir.join("f5held.txt")).unwrap();
        step_for(&mut h, 1.5, |_| false);
        assert_eq!(inspector_shows(&h), "before", "unchanged, it is not read again");
        h.app.exec(Cmd::Refresh);
        assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(error)"), "F5 says it cannot be read: {:?}", inspector_shows(&h));
    }
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "before"), "shown again once it can be read: {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_file_that_cannot_be_read_again_for_long_is_read_less_often_and_says_so() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "locked.txt", "before");
    let file = dir.join("locked.txt");
    let failing = |h: &Harness| h.app.active().inspector.as_ref().unwrap().cannot_read_again();
    {
        let mut held = std::fs::OpenOptions::new().write(true).truncate(true).share_mode(0).open(&file).unwrap();
        held.write_all(b"after, longer").unwrap();
        held.flush().unwrap();
        let reads = inspector_reads(&h);
        step_for(&mut h, 7.0, |_| false);
        let tried = inspector_reads(&h) - reads;
        assert!((2..=4).contains(&tried), "tried {tried} times in 7 seconds");
        assert_eq!(inspector_shows(&h), "before");
        assert!(failing(&h), "the footer says it cannot be read again");
    }
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "after, longer"), "read again in a while: {:?}", inspector_shows(&h));
    assert!(!failing(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_image_that_cannot_be_read_again_for_a_moment_stays_shown() {
    use std::io::Write;
    use std::os::windows::fs::OpenOptionsExt;
    let png = |side: u32| {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(side, side, image::Rgba([10, 20, 30, 40])).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    };
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "held.png", png(2));
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_size();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!(size(&h), [2, 2]);
    {
        let mut held = std::fs::OpenOptions::new().write(true).truncate(true).share_mode(0).open(dir.join("held.png")).unwrap();
        held.write_all(&png(3)).unwrap();
        held.flush().unwrap();
        step_for(&mut h, 3.5, |_| false);
        assert_eq!(inspector_shows(&h), "(image)", "the image stays, not shown as a file it cannot show");
        assert_eq!(size(&h), [2, 2]);
    }
    assert!(step_for(&mut h, 5.0, |h| size(h) == [3, 3]), "read again at the next check: {:?}", size(&h));
    assert_eq!(inspector_shows(&h), "(image)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_image_that_cannot_be_read_partway_for_a_moment_stays_shown() {
    let png = |side: u32| {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(side, side, image::Rgba([10, 20, 30, 40])).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    };
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "locked.png", png(2));
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_size();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!(size(&h), [2, 2]);
    {
        // Another locks it while it writes: it opens, but reading it fails.
        std::fs::write(dir.join("locked.png"), png(3)).unwrap();
        let held = std::fs::File::options().read(true).write(true).open(dir.join("locked.png")).unwrap();
        held.lock().unwrap();
        step_for(&mut h, 3.5, |_| false);
        assert_eq!(inspector_shows(&h), "(image)", "the image stays, not shown as a file it cannot show");
        assert_eq!(size(&h), [2, 2]);
    }
    assert!(step_for(&mut h, 5.0, |h| size(h) == [3, 3]), "read again once it can be: {:?}", size(&h));
    assert_eq!(inspector_shows(&h), "(image)");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_composes_no_image_on_the_ui_thread() {
    let mut bytes = Vec::new();
    // Of a size of its own, told from the other tests' images.
    image::RgbaImage::from_pixel(7, 5, image::Rgba([10, 20, 30, 40])).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "seven.png", bytes);
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let ui = std::thread::current().id();
    let composed = || crate::inspector::composed_on().lock().unwrap().iter().filter(|(_, n)| *n == 35).map(|(t, _)| *t).collect::<Vec<_>>();
    let before = composed().len();
    h.app.active_mut().inspector.as_mut().unwrap().nearest = true;
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(composed().len(), before, "the filter alone composes nothing");
    h.app.active_mut().inspector.as_mut().unwrap().solo_channel(0);
    assert!(step_for(&mut h, 5.0, |_| composed().len() > before), "R alone is composed");
    step_for(&mut h, 0.5, |_| false);
    assert!(composed().iter().all(|t| *t != ui), "composed on the UI thread");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_shows_an_image_once_it_is_written_whole() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "w.png", "not yet an image");
    assert_eq!(inspector_shows(&h), "(binary)", "cannot be decoded yet");
    image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 40])).save(dir.join("w.png")).unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    // Broken again, it is no longer shown as the image it was.
    std::fs::write(dir.join("w.png"), "broken again, longer").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(binary)"), "shows {:?}", inspector_shows(&h));
    assert!(h.app.active().inspector.as_ref().unwrap().channels().is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An SVG of 30 × 20 filled red.
const RED_SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'><rect width='30' height='20' fill='red'/></svg>";

/// `data` as gzip, stored (not compressed): an SVGZ made without a
/// compressor.
fn gzip_stored(data: &[u8]) -> Vec<u8> {
    let mut crc = !0u32;
    for &b in data {
        crc ^= u32::from(b);
        for _ in 0..8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ 0xEDB8_8320 } else { crc >> 1 };
        }
    }
    let mut out = vec![0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 0xff];
    let blocks: Vec<&[u8]> = data.chunks(65535).collect();
    for (k, block) in blocks.iter().enumerate() {
        let len = block.len() as u16;
        out.push(u8::from(k + 1 == blocks.len()));
        out.extend(len.to_le_bytes());
        out.extend((!len).to_le_bytes());
        out.extend_from_slice(block);
    }
    out.extend((!crc).to_le_bytes());
    out.extend((data.len() as u32).to_le_bytes());
    out
}

/// An SVG is shown as a picture of its own size (with the button showing
/// its text); larger than is drawn, as its text (#614).
#[test]
fn the_inspector_shows_an_svg_as_a_picture() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svg", RED_SVG);
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_size();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!(size(&h), [30, 20], "its own size");
    assert!(h.text_drawn("30 × 20"), "its size not in the footer");
    assert!(h.text_drawn(&crate::theme::glyph::EYE.to_string()), "no button for its text");
    // 17.5 MB.
    let big = format!("<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'><!--{}--></svg>", "x".repeat(crate::textload::TEXT_LIMIT as usize * 70));
    std::fs::write(dir.join("a.svg"), big).unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h).starts_with("<svg")), "shows {:?}", inspector_shows(&h).chars().take(20).collect::<String>());
    let _ = std::fs::remove_dir_all(&dir);
}

/// An SVGZ is unpacked and shown as a picture: it has no text to show.
#[test]
fn the_inspector_shows_an_svgz_as_a_picture() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svgz", gzip_stored(RED_SVG.as_bytes()));
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!(h.app.active().inspector.as_ref().unwrap().image_size(), [30, 20]);
    assert!(!h.text_drawn(&crate::theme::glyph::EYE.to_string()), "a button for text it does not have");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A broken SVG is shown as a broken image is; its text can be shown.
#[test]
fn the_inspector_shows_a_broken_svg_as_a_broken_image() {
    let broken = "<svg xmlns='http://www.w3.org/2000/svg' width='30'";
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svg", broken);
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(binary)"), "shows {:?}", inspector_shows(&h));
    let eye = h.text_rect(&crate::theme::glyph::EYE.to_string()).expect("no button for its text");
    h.click(eye.center());
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == broken), "shows {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

/// The button of an SVG shows its text or its picture, and stays as it is
/// for the next SVG, as Markdown's preview does (#614).
#[test]
fn an_svg_is_shown_as_its_picture_or_its_text() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svg", RED_SVG);
    let eye = |h: &Harness| h.text_rect(&crate::theme::glyph::EYE.to_string()).expect("no button for its text").center();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    h.click(eye(&h));
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == RED_SVG), "shows {:?}", inspector_shows(&h));
    h.click(eye(&h));
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    // As text, the next SVG is shown as text too.
    h.click(eye(&h));
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == RED_SVG), "shows {:?}", inspector_shows(&h));
    let blue = RED_SVG.replace("red", "blue");
    std::fs::write(dir.join("b.svg"), &blue).unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == blue), "shows {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Steps with Ctrl+wheel over the inspector's body, `notches` up (zooming
/// in) or down.
fn zoom_inspector(h: &mut Harness, notches: i32) {
    let body = h.app.active().inspector.as_ref().unwrap().body_rect().expect("no body");
    h.move_to(body.center());
    h.mods = Modifiers::CTRL;
    for _ in 0..notches.abs() {
        let delta = Vec2::new(0.0, 50.0 * notches.signum() as f32);
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers: Modifiers::CTRL }]);
    }
    h.mods = Modifiers::NONE;
    h.step(Vec::new());
}

/// An SVG is shown at the zoom chosen, its own size being 100 %: drawn
/// again for that zoom (sharp, not scaled), once the zoom stays a while,
/// what was drawn shown scaled until then; not drawn again while the zoom
/// stays the same (#614).
#[test]
fn an_svg_is_drawn_again_for_the_zoom_it_is_shown_at() {
    let mut h = Harness::new();
    h.ctx.set_pixels_per_point(1.25);
    let icon = "<svg xmlns='http://www.w3.org/2000/svg' width='16' height='16'><rect width='16' height='16' fill='red'/><rect x='4' y='4' width='8' height='8' fill='blue'/></svg>";
    let dir = file_in_inspector(&mut h, "icon.svg", icon);
    let insp = |h: &Harness| -> (Option<[usize; 2]>, usize) {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.drawn_size(), i.redraws())
    };
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(insp(&h), (Some([20, 20]), 0), "at 100 %: 16 points, 20 pixels at 125 %");
    // 1.15 ^ 15: 814 %.
    zoom_inspector(&mut h, 15);
    assert!(h.text_drawn("814%"), "not zoomed");
    assert_eq!(insp(&h), (Some([20, 20]), 0), "drawn again at each step");
    assert_eq!(inspector_shows(&h), "(image)", "what was drawn is not shown until then");
    let want = (16.0 * 1.15f32.powi(15) * 1.25).ceil() as usize;
    assert!(step_for(&mut h, 10.0, |h| insp(h).0 == Some([want, want])), "drawn {:?}, not {want}", insp(&h));
    step_for(&mut h, 1.0, |_| false);
    assert_eq!(insp(&h), (Some([want, want]), 1), "drawn again once");
    // Back to 100 %.
    zoom_inspector(&mut h, -15);
    assert!(step_for(&mut h, 10.0, |h| insp(h).0 == Some([20, 20])), "drawn {:?}", insp(&h));
    assert_eq!(insp(&h).1, 2);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A PSD's image is drawn no larger than its pixels: at 100 %, its own
/// pixels (shown scaled to the points they take); zoomed in, it is not
/// drawn again (its pixels shown scaled); zoomed out, it is drawn again
/// smaller, as an SVG is (#636).
#[test]
fn a_psd_is_drawn_again_only_smaller_than_its_pixels() {
    use crate::psd::tests::{plane8, Made};
    let mut h = Harness::new();
    h.ctx.set_pixels_per_point(1.25);
    let made = Made { size: [40, 30], channels: vec![plane8(40, 30, |x, _| (x * 6) as u8), plane8(40, 30, |_, y| (y * 8) as u8), plane8(40, 30, |_, _| 9)], ..Default::default() };
    let dir = file_in_inspector(&mut h, "a.psd", made.bytes());
    let insp = |h: &Harness| -> (Option<[usize; 2]>, usize) {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.drawn_size(), i.redraws())
    };
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(insp(&h), (Some([40, 30]), 0), "at 100 %: its 40 pixels, not the 50 of 125 %");
    // 1.15 ^ 5: 201 %.
    zoom_inspector(&mut h, 5);
    assert!(h.text_drawn("201%"), "not zoomed");
    step_for(&mut h, 1.0, |_| false);
    assert_eq!(insp(&h), (Some([40, 30]), 0), "drawn again larger than its pixels");
    // 1.15 ^ -5: 50 %.
    zoom_inspector(&mut h, -10);
    let z = 1.15f32.powi(5) / 1.15f32.powi(10) * 1.25;
    let want = [(40.0 * z - 0.01).ceil() as usize, (30.0 * z - 0.01).ceil() as usize];
    assert!(step_for(&mut h, 10.0, |h| insp(h).0 == Some(want)), "drawn {:?}, not {want:?}", insp(&h));
    step_for(&mut h, 1.0, |_| false);
    assert_eq!(insp(&h).1, 1, "drawn again once");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A video is shown as its first frame: at 100 %, its own pixels, as wide
/// as they are shown (pixels 32:27 as wide as high, 120 of them shown as
/// 142.2); zoomed in, not drawn again larger. The footer tells how long it
/// plays and its codec. One Windows does not read is shown as a file not
/// shown (the thumbnail Windows makes, if any), the footer saying why
/// (#640).
#[test]
fn a_video_is_shown_as_its_first_frame() {
    let made = std::env::temp_dir().join(format!("filer_video_made_{}.mp4", std::process::id()));
    if !crate::video::tests::made(&made, [120, 80], [32, 27], 0) {
        return;
    }
    let bytes = std::fs::read(&made).unwrap();
    let _ = std::fs::remove_file(&made);
    let mut h = Harness::new();
    h.ctx.set_pixels_per_point(1.25);
    let dir = file_in_inspector(&mut h, "a.mp4", bytes);
    let insp = |h: &Harness| -> (Option<[usize; 2]>, usize) {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.drawn_size(), i.redraws())
    };
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(insp(&h), (Some([143, 80]), 0), "at 100 %: its 80 rows, not the 100 of 125 %");
    assert!(h.text_drawn("142 × 80"), "its size as shown");
    assert!(h.text_drawn("0:01") && h.text_drawn("H.264"), "how long it plays, its codec");
    // 1.15 ^ 5: 201 %.
    zoom_inspector(&mut h, 5);
    assert!(h.text_drawn("201%"), "not zoomed");
    step_for(&mut h, 1.0, |_| false);
    assert_eq!(insp(&h), (Some([143, 80]), 0), "drawn again larger than its pixels");
    // Not a video Windows reads.
    std::fs::write(dir.join("b.mp4"), b"not a video".repeat(100)).unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    let why = "(binary) in a form Windows cannot read";
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == why), "shows {:?}", inspector_shows(&h));
    assert!(h.text_drawn("in a form Windows cannot read") || h.text_drawn("Thumbnail (in a form Windows cannot read)"), "why, in the footer");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A video shown is played from the bar under it (#641): its player is
/// started once it is played, its frames shown in place of its still, of
/// the size it is shown at, to its end; stopped, its player is let go of
/// and its still shown again; clicked along, it is shown there, paused; its
/// sound is muted and unmuted.
#[test]
fn a_video_shown_is_played_from_its_bar() {
    let made = std::env::temp_dir().join(format!("filer_video_played_{}.mp4", std::process::id()));
    if !crate::video::tests::made(&made, [120, 80], [1, 1], 0) {
        return;
    }
    let bytes = std::fs::read(&made).unwrap();
    let _ = std::fs::remove_file(&made);
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.mp4", bytes);
    let played = |h: &Harness| h.app.active().inspector.as_ref().unwrap().played();
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.3, |_| false);
    let bar = h.app.active().inspector.as_ref().unwrap().video_bar_at().expect("no bar under it");
    assert!(h.text_drawn("0:00 / 0:01"), "where it is, and how long it plays");
    assert_eq!(played(&h).map(|p| p.4), Some(None), "a player before it is played");
    h.click(bar[0].center());
    assert!(step_for(&mut h, 20.0, |h| played(h).is_some_and(|p| p.1.is_some())), "no frame shown: {:?}", played(&h));
    assert_eq!(played(&h).unwrap().1, Some([120, 80]), "of the size it is shown at");
    assert!(played(&h).unwrap().4.is_some());
    assert!(step_for(&mut h, 20.0, |h| played(h).is_some_and(|p| p.2.ended && !p.0)), "not played to its end: {:?}", played(&h));
    // Stopped.
    h.click(bar[1].center());
    let p = played(&h);
    assert!(p.as_ref().is_none_or(|p| p.1.is_none() && p.4.is_none()), "{p:?}");
    // Its middle clicked.
    let bar = h.app.active().inspector.as_ref().unwrap().video_bar_at().unwrap();
    h.click(bar[2].center());
    assert!(step_for(&mut h, 20.0, |h| played(h).is_some_and(|p| p.1.is_some() && p.2.ready)), "not shown there: {:?}", played(&h));
    let p = played(&h).unwrap();
    assert!(!p.0 && !p.2.playing && (p.2.at - 0.25).abs() < 0.08, "{p:?}");
    let (volume, muted) = crate::render::play::volume();
    h.click(bar[3].center());
    assert_eq!(crate::render::play::volume(), (volume, !muted), "muted");
    h.click(bar[3].center());
    assert_eq!(crate::render::play::volume(), (volume, muted), "unmuted");
    assert!(played(&h).unwrap().3.is_none(), "{:?}", played(&h));
    // Another file shown: its player let go of.
    std::fs::write(dir.join("b.txt"), "text").unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    assert!(step_for(&mut h, 10.0, |h| played(h).is_none()), "{:?}", played(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

/// One notch of the wheel with Ctrl over the inspector, where the pointer
/// is: in if `up`.
fn wheel_zoom(h: &mut Harness, up: bool) {
    h.mods = Modifiers::CTRL;
    let delta = Vec2::new(0.0, if up { 50.0 } else { -50.0 });
    h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta, modifiers: Modifiers::CTRL }]);
    h.mods = Modifiers::NONE;
}

/// Zoomed with Ctrl and the wheel, an image is zoomed about the pointer:
/// where it reaches past the view on both sides of the pointer, the point
/// of it under the pointer stays there; where it cannot, it is scrolled as
/// far as it can be; smaller than the view, it is in its middle. Wide, it
/// may be the one way and not the other (#624).
#[test]
fn an_image_is_zoomed_about_the_pointer() {
    let mut h = Harness::new();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(600, 200, image::Rgba([10, 20, 30, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let dir = file_in_inspector(&mut h, "wide.png", png);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let at = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_at().expect("not drawn");
    let (_, _, view) = at(&h);
    let p = view.min + view.size() * Vec2::new(0.3, 0.7);
    h.move_to(p);
    let mut kept = [0; 2];
    for (notches, up) in [(30, true), (40, false), (25, true)] {
        for n in 0..notches {
            let (was, z0, _) = at(&h);
            let under = (p - was.min) / z0;
            wheel_zoom(&mut h, up);
            let (now, z, view) = at(&h);
            let moved = ((p - now.min) / z - under) * z;
            for d in 0..2 {
                let say = format!("{}, notch {n}, axis {d}: {now:?} at {z} in {view:?}, moved {moved:?}", if up { "in" } else { "out" });
                if now.size()[d] <= view.size()[d] + 0.5 {
                    assert!((now.center()[d] - view.center()[d]).abs() < 1.0, "not in the middle: {say}");
                } else if now.min[d] < view.min[d] - 0.5 && now.max[d] > view.max[d] + 0.5 {
                    assert!(moved[d].abs() < 1.0, "the point under the pointer moved: {say}");
                    kept[d] += 1;
                } else {
                    let at_edge = (now.min[d] - view.min[d]).abs() < 1.0 || (now.max[d] - view.max[d]).abs() < 1.0;
                    assert!(at_edge, "not scrolled as far as it can be: {say}");
                }
            }
        }
    }
    assert!(kept[0] >= 20 && kept[1] >= 20, "kept under the pointer only {kept:?} times");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An SVG zoomed about the pointer stays where it is when it is drawn again
/// for that zoom, as the part seen (#624).
#[test]
fn an_svg_zoomed_about_the_pointer_stays_where_it_is_drawn_again() {
    let mut h = Harness::new();
    let grid: String = (0..20).map(|k| format!("<rect x='{}' width='25' height='1000' fill='#{:02x}0080'/>", k * 50, k * 12)).collect();
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='1000' height='1000'>{grid}</svg>");
    let dir = file_in_inspector(&mut h, "big.svg", svg);
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_size();
    let at = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_at().expect("not drawn");
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let fitted = size(&h).unwrap();
    let (_, _, view) = at(&h);
    let p = view.min + view.size() * Vec2::new(0.7, 0.25);
    h.move_to(p);
    for _ in 0..20 {
        wheel_zoom(&mut h, true);
    }
    // Reaching past the view all round, one more notch.
    let (was, z0, _) = at(&h);
    let under = (p - was.min) / z0;
    wheel_zoom(&mut h, true);
    let (zoomed, z, _) = at(&h);
    assert!(((p - zoomed.min) / z - under).length() * z < 1.0, "moved: {under:?} now {:?}", (p - zoomed.min) / z);
    assert!(step_for(&mut h, 10.0, |h| size(h).is_some_and(|s| s[0] > fitted[0])), "not drawn again: {:?}", size(&h));
    step_for(&mut h, 0.5, |_| false);
    let (now, _, _) = at(&h);
    assert!((now.min - zoomed.min).length() < 0.5 && (now.size() - zoomed.size()).length() < 0.5, "moved when drawn again: {zoomed:?} now {now:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Zoomed in past the pixels drawn at once, an SVG is drawn as the part of
/// it seen (and some around); scrolled away, drawn again as the part then
/// seen (#614).
#[test]
fn an_svg_zoomed_in_far_is_drawn_as_the_part_seen() {
    let mut h = Harness::new();
    let grid: String = (0..20).map(|k| format!("<rect x='{}' width='25' height='1000' fill='#{:02x}0080'/>", k * 50, k * 12)).collect();
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='1000' height='1000'>{grid}</svg>");
    let dir = file_in_inspector(&mut h, "big.svg", svg);
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_size();
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let fitted = size(&h).unwrap();
    assert!(fitted[0] < 1000, "not fitted: {fitted:?}");
    zoom_inspector(&mut h, 20);
    let part = |h: &Harness| size(h).filter(|s| s[0] > fitted[0]);
    assert!(step_for(&mut h, 10.0, |h| part(h).is_some()), "not drawn again: {:?}", size(&h));
    let [w, ht] = part(&h).unwrap();
    assert!((w * ht) as u64 <= crate::render::PIXEL_CAP, "{w} × {ht}");
    assert!(step_for(&mut h, 2.0, |h| svg_shown(h).is_some_and(|s| drawn_as_seen(&s))), "not drawn as seen: {:?}", svg_shown(&h));
    let redraws = h.app.active().inspector.as_ref().unwrap().redraws();
    // Scrolled far down: drawn again.
    let body = h.app.active().inspector.as_ref().unwrap().body_rect().unwrap();
    h.move_to(body.center());
    for _ in 0..10 {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -2000.0), modifiers: Modifiers::NONE }]);
    }
    assert!(step_for(&mut h, 10.0, |h| h.app.active().inspector.as_ref().unwrap().redraws() > redraws), "not drawn again once scrolled");
    assert!(step_for(&mut h, 10.0, |h| svg_shown(h).is_some_and(|s| drawn_as_seen(&s) && s.seen[1] > 500.0)), "not drawn as seen: {:?}", svg_shown(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Of the SVG the active panel's inspector shows: what is seen, and what
/// is drawn.
fn svg_shown(h: &Harness) -> Option<crate::inspector::SvgShown> {
    h.app.active().inspector.as_ref().and_then(|i| i.svg_shown())
}

/// Whether the SVG an inspector shows is drawn for how it is seen: the
/// part drawn covers what is seen, at the scale it is shown at (not
/// smaller).
fn drawn_as_seen(s: &crate::inspector::SvgShown) -> bool {
    let at = |k: usize| (s.size[k] as f32 / s.shows[k + 2] / s.scale - 1.0).abs() < 0.01;
    crate::render::covers(s.shows, s.seen) && (s.asked / s.scale - 1.0).abs() < 0.002 && at(0) && at(1)
}

/// How many times the active panel's inspector asked for the SVG it shows
/// to be drawn again, and whether it is being drawn again.
fn redraws(h: &Harness) -> (usize, bool) {
    h.app.active().inspector.as_ref().map(|i| (i.redraws(), i.redrawing())).unwrap_or_default()
}

/// The frames asked for within `secs`, stepping as eframe would (or
/// sooner): how long each asked to wait for the next, those shorter than
/// `short`. The icons asked for are made first (at most 10 s): each asks
/// for a frame as it is made, later the busier the machine.
fn frames_asked(h: &mut Harness, secs: f32, short: std::time::Duration) -> Vec<std::time::Duration> {
    let start = std::time::Instant::now();
    while h.app.icons.unanswered() > 0 && start.elapsed() < std::time::Duration::from_secs(10) {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let start = std::time::Instant::now();
    let mut asked = Vec::new();
    while start.elapsed() < std::time::Duration::from_secs_f32(secs) {
        h.step(Vec::new());
        if h.repaint_delay < short {
            asked.push(h.repaint_delay);
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    asked
}

/// Zoomed in on an SVG 500,000 units across and scrolled to its right and
/// bottom edges, at one zoom after another, it is drawn again for what is
/// seen once, not again and again: once drawn, the inspector asks for no
/// frame while nothing changes (#614, the second review's 5: what is seen
/// came out past the picture's edge by an `f32`'s last bit at some zooms).
#[test]
fn an_svg_drawn_again_at_the_far_edges_of_a_large_picture_is_left_so() {
    let mut h = Harness::new();
    h.ctx.set_pixels_per_point(1.25);
    let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='500000' height='500000'><rect width='500000' height='500000' fill='#08f'/><circle cx='499990' cy='499990' r='8' fill='red'/></svg>";
    let dir = file_in_inspector(&mut h, "edge.svg", svg);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    // At least 2 % (the first step), then 1.15 times as much at each.
    zoom_inspector(&mut h, 22);
    let body = h.app.active().inspector.as_ref().unwrap().body_rect().unwrap();
    let settled = |h: &Harness| !redraws(h).1 && svg_shown(h).is_some_and(|s| drawn_as_seen(&s) && s.seen[0] + s.seen[2] >= 499_999.0 && s.seen[1] + s.seen[3] >= 499_999.0);
    for step in 0..6 {
        if step > 0 {
            zoom_inspector(&mut h, 1);
        }
        h.move_to(body.center());
        for _ in 0..20 {
            h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(-1e5, -1e5), modifiers: Modifiers::NONE }]);
        }
        assert!(step_for(&mut h, 15.0, settled), "step {step}: not drawn at the edges: {:?}, {:?}", svg_shown(&h), redraws(&h));
        // What the wheel set going comes to rest, and egui's tooltips, held
        // back for a while after a scroll, are let be (in egui's time, going
        // on a frame's time at each frame).
        for _ in 0..120 {
            h.step(Vec::new());
        }
        let after = redraws(&h).0;
        let asked = frames_asked(&mut h, 0.8, std::time::Duration::from_millis(500));
        assert!(asked.is_empty(), "step {step}: frames asked for while nothing changed: {asked:?}, {:?}", svg_shown(&h));
        assert_eq!(redraws(&h), (after, false), "step {step}: drawn again, nothing having changed: {:?}", svg_shown(&h));
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Scrolled on past what was drawn of it, an SVG zoomed in is drawn again
/// once the scrolling stops (and stays so for a while), not as it goes on
/// (#614, the second review's 7).
#[test]
fn an_svg_scrolled_on_is_drawn_again_once_the_scrolling_stops() {
    let mut h = Harness::new();
    let grid: String = (0..20).map(|k| format!("<rect x='{}' width='25' height='1000' fill='#{:02x}0080'/>", k * 50, k * 12)).collect();
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='1000' height='1000'>{grid}</svg>");
    let dir = file_in_inspector(&mut h, "big.svg", svg);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    zoom_inspector(&mut h, 20);
    assert!(step_for(&mut h, 10.0, |h| redraws(h) == (1, false) && svg_shown(h).is_some_and(|s| drawn_as_seen(&s))), "not drawn again: {:?}", redraws(&h));
    let before = svg_shown(&h).unwrap();
    // Scrolled down a little every 30 ms, for 1.5 s: past what was drawn.
    let body = h.app.active().inspector.as_ref().unwrap().body_rect().unwrap();
    h.move_to(body.center());
    let start = std::time::Instant::now();
    while start.elapsed() < std::time::Duration::from_millis(1500) {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: Vec2::new(0.0, -40.0), modifiers: Modifiers::NONE }]);
        std::thread::sleep(std::time::Duration::from_millis(30));
    }
    let scrolled = svg_shown(&h).unwrap();
    assert!(!crate::render::covers(before.shows, scrolled.seen), "not scrolled past what was drawn: {before:?}, {scrolled:?}");
    assert_eq!(redraws(&h).0, 1, "drawn again as it was scrolled");
    assert!(step_for(&mut h, 10.0, |h| redraws(h) == (2, false) && svg_shown(h).is_some_and(|s| drawn_as_seen(&s))), "not drawn again once it stopped: {:?}", redraws(&h));
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(redraws(&h), (2, false));
    let _ = std::fs::remove_dir_all(&dir);
}

/// An SVG being drawn again for its zoom when the cursor moves on is not
/// shown: the next file is, as it is drawn (#614, the second review's 9).
#[test]
fn an_svg_drawn_again_once_the_cursor_moved_on_is_not_shown() {
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svg", RED_SVG);
    let blue = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='10'><rect width='40' height='10' fill='blue'/></svg>";
    std::fs::write(dir.join("b.svg"), blue).unwrap();
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_size();
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!(size(&h), Some([30, 20]));
    // Drawn again in 1.5 s.
    crate::inspector::slow_paints().lock().unwrap().push((dir.join("a.svg"), std::time::Duration::from_millis(1500)));
    zoom_inspector(&mut h, 10);
    assert!(step_for(&mut h, 2.0, |h| redraws(h) == (1, true)), "not being drawn again: {:?}", redraws(&h));
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    assert!(step_for(&mut h, 10.0, |h| size(h) == Some([40, 10])), "the next file not shown: {:?}", size(&h));
    // Past when the first would have been drawn.
    step_for(&mut h, 2.5, |_| false);
    assert_eq!(size(&h), Some([40, 10]), "the first file drawn again shown");
    assert_eq!(inspector_shows(&h), "(image)");
    crate::inspector::slow_paints().lock().unwrap().retain(|(p, _)| !p.starts_with(&dir));
    let _ = std::fs::remove_dir_all(&dir);
}

/// Two inspectors showing SVGs are each drawn again for their own zoom,
/// one after the other (#614, the second review's 9).
#[test]
fn two_inspectors_have_their_svgs_drawn_again_each_for_its_zoom() {
    let mut h = Harness::new();
    h.app.exec(Cmd::SplitRight);
    h.step(Vec::new());
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    assert_eq!(ids.len(), 2);
    let blue = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='10'><rect width='40' height='10' fill='blue'/></svg>";
    let mut dirs = Vec::new();
    for (&id, (name, text)) in ids.iter().zip([("a.svg", RED_SVG), ("b.svg", blue)]) {
        let dir = inspector_dir(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(name), text).unwrap();
        h.app.active_panel = id;
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 1);
        h.app.tab_mut().move_cursor(0, false);
        h.app.exec(Cmd::ToggleInspector);
        assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "{name} shows {:?}", inspector_shows(&h));
        dirs.push(dir);
    }
    let at = |h: &Harness, id: u64| h.app.panel(id).unwrap().inspector.as_ref().map(|i| (i.drawn_size(), i.redraws()));
    assert_eq!((at(&h, ids[0]), at(&h, ids[1])), (Some((Some([30, 20]), 0)), Some((Some([40, 10]), 0))));
    // 1.15 ^ 10 (405 %) and 1.15 ^ 5 (201 %), one zoomed right after the
    // other.
    for (&id, notches) in ids.iter().zip([10, 5]) {
        h.app.active_panel = id;
        h.step(Vec::new());
        zoom_inspector(&mut h, notches);
    }
    let want = |w: f32, h: f32, n: i32| [(w * 1.15f32.powi(n)).ceil() as usize, (h * 1.15f32.powi(n)).ceil() as usize];
    let both = |h: &Harness| (at(h, ids[0]), at(h, ids[1])) == (Some((Some(want(30.0, 20.0, 10)), 1)), Some((Some(want(40.0, 10.0, 5)), 1)));
    assert!(step_for(&mut h, 10.0, both), "drawn {:?}, {:?}", at(&h, ids[0]), at(&h, ids[1]));
    step_for(&mut h, 0.5, |_| false);
    assert!(both(&h), "drawn again: {:?}, {:?}", at(&h, ids[0]), at(&h, ids[1]));
    for dir in dirs {
        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// An inspector showing more pixels than `render::PIXEL_CAP` (a large
/// window on a 4K screen at 200 %) shows an SVG drawn for its pixels: whole
/// when it fits, zoomed in, at the scale it is shown at (#614, the second
/// review's 4).
#[test]
fn a_large_inspector_shows_an_svg_drawn_for_its_pixels() {
    let mut h = Harness::new();
    h.screen = Vec2::new(3200.0, 2400.0);
    h.max_texture_side = Some(16384);
    h.ctx.set_pixels_per_point(2.0);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let grid: String = (0..24).map(|k| format!("<rect x='{}' width='25' height='1800' fill='#{:02x}0080'/>", k * 50, k * 10)).collect();
    let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='1200' height='1800'>{grid}</svg>");
    let dir = file_in_inspector(&mut h, "tall.svg", svg);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let body = h.app.active().inspector.as_ref().unwrap().body_rect().unwrap();
    let z = (body.width() / 1200.0).min(body.height() / 1800.0).min(1.0);
    let want = [(1200.0 * z * 2.0).ceil() as usize, (1800.0 * z * 2.0).ceil() as usize];
    assert!((want[0] * want[1]) as u64 > crate::render::PIXEL_CAP, "the body is not large: {body:?}");
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_size();
    assert!(step_for(&mut h, 5.0, |h| size(h) == Some(want)), "drawn {:?}, not {want:?} (the body {body:?})", size(&h));
    // Zoomed in a step.
    zoom_inspector(&mut h, 1);
    assert!(step_for(&mut h, 10.0, |h| redraws(h) == (1, false) && svg_shown(h).is_some_and(|s| drawn_as_seen(&s))), "not drawn as seen: {:?}", svg_shown(&h));
    let s = svg_shown(&h).unwrap();
    assert!((s.size[0] * s.size[1]) as u64 > crate::render::PIXEL_CAP, "{s:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An SVG whose drawing ends its worker (masks of masks overflowing its
/// stack) is not shown, and the inspector says why; FileR goes on, and the
/// next file is shown at once (#614).
#[test]
fn the_inspector_says_why_an_svg_is_not_drawn() {
    let _heavy = crate::render::tests::heavy();
    let mut masks = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><mask id='m0'><rect width='8' height='8' fill='white'/></mask>");
    for k in 1..40_000 {
        masks.push_str(&format!("<mask id='m{k}'><rect width='8' height='8' fill='white' mask='url(#m{})'/></mask>", k - 1));
    }
    masks.push_str("<rect width='8' height='8' mask='url(#m39999)'/></svg>");
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.svg", masks);
    std::fs::write(dir.join("b.svg"), RED_SVG).unwrap();
    let why = format!("(not drawn) {}", crate::i18n::tr("inspector.picture_too_heavy"));
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == why), "shows {:?}", inspector_shows(&h).chars().take(60).collect::<String>());
    assert!(h.text_drawn(&crate::i18n::tr("inspector.picture_too_heavy")), "why not drawn");
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    let start = std::time::Instant::now();
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert!(start.elapsed() < std::time::Duration::from_secs(3), "the next one took {:?}", start.elapsed());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A picture taking more memory than the options give it (entities
/// expanding to gigabytes) is not shown: the inspector says so, with the
/// memory given. Given more, the inspector reads it again (#623); the next
/// file is not held up meanwhile.
#[test]
fn the_inspector_says_a_picture_needs_more_memory_and_reads_it_again_with_more() {
    let _heavy = crate::render::tests::heavy();
    let bomb = format!(
        "<!DOCTYPE svg [<!ENTITY big \"{}\"><!ENTITY x \"{}\">]><svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><desc>{}</desc><!-- <!ENTITY y \"a\"> --><rect width='4' height='4' fill='red'/></svg>",
        "a".repeat(1000),
        "&big;".repeat(255),
        "&x;".repeat(4000)
    );
    let mut h = Harness::new();
    h.app.opts.preview_mb = 512;
    let dir = file_in_inspector(&mut h, "a.svg", bomb);
    std::fs::write(dir.join("b.svg"), RED_SVG).unwrap();
    let said = crate::i18n::trf("inspector.picture_out_of_memory", &[("limit", &"512 MiB")]);
    let why = format!("(not drawn) {said}");
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == why), "shows {:?}", inspector_shows(&h).chars().take(80).collect::<String>());
    assert!(h.text_drawn(&said), "why not drawn");
    let memory = |h: &Harness| h.app.active().inspector.as_ref().unwrap().preview_memory();
    assert_eq!(memory(&h), 512 << 20);
    let reads = inspector_reads(&h);
    h.app.opts.preview_mb = 1024;
    assert!(step_for(&mut h, 5.0, |h| inspector_reads(h) > reads), "not read again");
    assert_eq!(memory(&h), 1 << 30);
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

/// A PDF's pages are turned in the inspector with the buttons beside the
/// one shown, and with Ctrl+PageUp and Ctrl+PageDown while it has the
/// keys: the page shown is let go of at once, said to be loading until the
/// other is drawn, and that one drawn again for its zoom. No further than
/// its first and last pages. Another file is shown from its first page; one
/// of a single page says so, with no buttons (#618).
#[test]
fn the_inspector_turns_a_pdfs_pages() {
    use crate::i18n::{tr, trf};
    use crate::pdf::tests::Made;
    let mut h = Harness::new();
    let (red, green, blue) = ("1 0 0 rg 0 0 200 100 re f", "0 1 0 rg 0 0 200 100 re f", "0 0 1 rg 0 0 200 100 re f");
    let dir = file_in_inspector(&mut h, "a.pdf", Made { pages: &[red, green, blue], ..Default::default() }.bytes());
    let insp = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_pixel(100, 50);
    let nav = |h: &Harness| h.app.active().inspector.as_ref().unwrap().page_nav();
    let told = |page: u32, count: u32| trf("inspector.page", &[("page", &page), ("count", &count)]);
    let color = |c: [u8; 3]| Some(egui::Color32::from_rgb(c[0], c[1], c[2]));
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!((insp(&h), nav(&h)), (color([255, 0, 0]), Some((0, 3))));
    // The buttons, on the row of the pages told (the path bar has the same
    // chevrons).
    let beside = |h: &Harness, g: char, count: u32| -> Option<Rect> {
        let row = h.text_rect(&told(1, count)).or_else(|| h.text_rect("200 × 100"))?.y_range();
        h.text_rects(&g.to_string()).into_iter().find(|r| row.contains(r.center().y))
    };
    use crate::theme::glyph::{CHEVRON_LEFT, CHEVRON_RIGHT};
    let pages = h.text_rect(&told(1, 3)).expect("its pages not told");
    let next = beside(&h, CHEVRON_RIGHT, 3).expect("no button to the next page");
    let back = beside(&h, CHEVRON_LEFT, 3).expect("no button to the page before");
    assert!(back.right() <= pages.left() && pages.right() <= next.left(), "not beside its pages: {back:?} {pages:?} {next:?}");
    // Each says what it does, and its key, on hover.
    for (r, tip) in [(next, "inspector.next_page"), (back, "inspector.prev_page")] {
        h.move_to(r.center());
        for _ in 0..60 {
            h.step(Vec::new());
        }
        assert!(h.text_drawn(&tr(tip)), "{tip} not said on hover");
    }
    // At the first page, none before it.
    h.click(back.center());
    step_for(&mut h, 0.3, |_| false);
    assert_eq!((insp(&h), nav(&h)), (color([255, 0, 0]), Some((0, 3))), "turned back past the first page");
    h.click(next.center());
    assert_eq!(inspector_shows(&h), "(loading)", "the first page still shown");
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    assert_eq!((insp(&h), nav(&h)), (color([0, 255, 0]), Some((1, 3))));
    assert!(h.text_drawn(&told(2, 3)), "not told it is the second");
    // Drawn again for its zoom: the same page.
    let wide = |h: &Harness| h.app.active().inspector.as_ref().unwrap().drawn_size().map_or(0, |s| s[0]);
    let fitted = wide(&h);
    zoom_inspector(&mut h, 5);
    assert!(step_for(&mut h, 20.0, |h| wide(h) > fitted), "not drawn again: {}", wide(&h));
    assert_eq!(insp(&h), color([0, 255, 0]), "another page drawn for its zoom");
    // The keys, while the inspector has them; no further than its last page.
    h.app.insp_focus = true;
    h.key(egui::Key::PageDown, Modifiers::CTRL);
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)" && nav(h) == Some((2, 3))), "shows {:?} of {:?}", inspector_shows(&h), nav(&h));
    assert_eq!(insp(&h), color([0, 0, 255]));
    h.key(egui::Key::PageDown, Modifiers::CTRL);
    step_for(&mut h, 0.3, |_| false);
    assert_eq!((inspector_shows(&h).as_str(), nav(&h)), ("(image)", Some((2, 3))), "turned past the last page");
    h.key(egui::Key::PageUp, Modifiers::CTRL);
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)" && nav(h) == Some((1, 3))), "shows {:?} of {:?}", inspector_shows(&h), nav(&h));
    assert_eq!(insp(&h), color([0, 255, 0]));
    h.app.insp_focus = false;
    // Another file, from its first page; one of a single page.
    std::fs::write(dir.join("b.pdf"), Made { pages: &[blue, red], ..Default::default() }.bytes()).unwrap();
    std::fs::write(dir.join("c.pdf"), Made { pages: &[green], ..Default::default() }.bytes()).unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 3);
    h.app.tab_mut().move_cursor(1, false);
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)" && insp(h) == color([0, 0, 255])), "shows {:?}", inspector_shows(&h));
    assert_eq!(nav(&h), Some((0, 2)));
    assert!(h.text_drawn(&told(1, 2)), "its pages not told");
    h.app.tab_mut().move_cursor(2, false);
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)" && insp(h) == color([0, 255, 0])), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.3, |_| false);
    assert_eq!(nav(&h), None);
    assert!(h.text_drawn(&told(1, 1)), "its one page not told");
    assert!(beside(&h, CHEVRON_RIGHT, 1).is_none() && beside(&h, CHEVRON_LEFT, 1).is_none(), "buttons to other pages");
    let _ = std::fs::remove_dir_all(&dir);
}

/// An Illustrator file saved as a PDF is shown as its first page, of its
/// own size in points (fitted at first), its size told in the footer at the
/// inspector's own width and its pages beside its menu button (#618);
/// drawn again for the zoom it is shown at, and not again while nothing
/// changes. An Illustrator 8 file is shown as the thumbnail it holds, said
/// so in the footer (#615).
#[test]
fn the_inspector_shows_a_pdf_as_its_first_page() {
    use crate::pdf::tests::{ai7, ai8, Made, RED_BLUE};
    let mut h = Harness::new();
    h.ctx.set_pixels_per_point(1.25);
    let dir = file_in_inspector(&mut h, "a.ai", Made { pages: &[RED_BLUE, RED_BLUE, RED_BLUE], ..Default::default() }.bytes());
    assert_eq!(h.app.inspector_w, crate::app::INSPECTOR_W);
    let insp = |h: &Harness| -> (Option<[usize; 2]>, usize) {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.drawn_size(), i.redraws())
    };
    assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    step_for(&mut h, 0.5, |_| false);
    assert_eq!(insp(&h), (Some([250, 125]), 0), "at 100 %: 200 × 100 points, 250 × 125 pixels at 125 %");
    assert!(h.text_drawn("200 × 100"), "its size not in the footer");
    let pages = crate::i18n::trf("inspector.page", &[("page", &1), ("count", &3)]);
    assert!(h.text_drawn(&pages), "its pages not told");
    // 1.15 ^ 5: 201 %.
    zoom_inspector(&mut h, 5);
    assert!(h.text_drawn("201%"), "not zoomed");
    let want = (200.0 * 1.15f32.powi(5) * 1.25).ceil() as usize;
    assert!(step_for(&mut h, 20.0, |h| insp(h).0.is_some_and(|s| s[0] == want)), "drawn {:?}, not {want} wide", insp(&h));
    assert!(step_for(&mut h, 2.0, |h| svg_shown(h).is_some_and(|s| drawn_as_seen(&s))), "not drawn as seen: {:?}", svg_shown(&h));
    // egui's tooltips, held back for a while after the wheel, are let be
    // (in egui's time, a frame's time at each frame).
    for _ in 0..120 {
        h.step(Vec::new());
    }
    let asked = frames_asked(&mut h, 1.5, std::time::Duration::from_millis(500));
    assert!(asked.is_empty(), "frames asked for while nothing changes: {asked:?}");
    assert_eq!(insp(&h).1, 1, "drawn again more than once");
    assert!(h.text_drawn(&pages), "its pages no longer told");
    // Where the last frame drew `text` in the footer, and if cut short.
    fn found(s: &egui::Shape, text: &str, out: &mut Vec<(Rect, bool)>) {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => out.push((t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| found(s, text, out)),
            _ => {}
        }
    }
    fn texts_in(s: &egui::Shape, out: &mut Vec<(String, Rect, bool)>) {
        match s {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()), t.galley.elided)),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts_in(s, out)),
            _ => {}
        }
    }
    // The button of the menu of how it is shown: its channels (a page is
    // opaque, it has no alpha).
    let button = "RGB";
    let in_footer = |h: &Harness, text: &str| -> Option<(Rect, bool)> {
        let row = h.text_rect(button).expect("no menu button").y_range();
        let mut out = Vec::new();
        h.shapes.iter().for_each(|c| found(&c.shape, text, &mut out));
        out.into_iter().find(|(r, _)| row.contains(r.center().y))
    };
    // At the inspector's own width all of it is told; narrower, what the
    // footer tells is not drawn over the buttons on its left: its pages are
    // told beside them, and what is left out said to be, all of it on
    // hover.
    fn over(s: &egui::Shape, r: Rect, out: &mut Vec<String>) {
        match s {
            egui::Shape::Text(t) if t.galley.rect.translate(t.pos.to_vec2()).intersects(r) => out.push(t.galley.text().to_string()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| over(s, r, out)),
            _ => {}
        }
    }
    let wide = h.app.inspector_w;
    for share in [crate::app::INSPECTOR_W, 0.25, 0.2] {
        h.app.inspector_w = share;
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let at = h.text_rect(button).expect("no menu button").shrink(1.0);
        let mut drawn = Vec::new();
        h.shapes.iter().for_each(|c| over(&c.shape, at, &mut drawn));
        assert_eq!(drawn, [button], "{share}: drawn over the menu button");
        let told = in_footer(&h, &pages).unwrap_or_else(|| panic!("{share}: its pages not told"));
        let dots = in_footer(&h, "…");
        let size = in_footer(&h, "200 × 100");
        let row = h.text_rect(button).expect("no menu button").y_range();
        let mut all = Vec::new();
        h.shapes.iter().for_each(|c| texts_in(&c.shape, &mut all));
        all.retain(|(_, r, _)| row.contains(r.center().y));
        let mut on_pages = Vec::new();
        h.shapes.iter().for_each(|c| over(&c.shape, told.0.shrink(1.0), &mut on_pages));
        assert_eq!(on_pages, [pages.as_str()], "{share}: drawn over its pages");
        assert!(!told.1, "{share}: its pages cut short");
        if share == crate::app::INSPECTOR_W {
            assert!(dots.is_none() && size.is_some_and(|s| !s.1), "not all of it told at the inspector's own width: {all:?}");
        }
        assert!(size.is_some() != dots.is_some(), "{share}: its size neither told nor said to be left out: {all:?}");
        if let Some((r, _)) = dots {
            h.move_to(r.center());
            for _ in 0..60 {
                h.step(Vec::new());
            }
            assert!(h.text_drawn("200 × 100"), "{share}: all of it not shown on hover");
            h.move_to(Pos2::ZERO);
            for _ in 0..3 {
                h.step(Vec::new());
            }
        }
        assert!(h.text_drawn("201%"), "{share}: its zoom not told");
    }
    h.app.inspector_w = wide;
    for _ in 0..3 {
        h.step(Vec::new());
    }
    std::fs::write(dir.join("b.ai"), ai8(&ai7(4, 2, &[[255, 0, 0], [0, 255, 0]], &[0xfd, 4, 0, 1, 1, 1, 1]), "\r\n")).unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 2);
    h.app.tab_mut().move_cursor(1, false);
    let size = |h: &Harness| h.app.active().inspector.as_ref().unwrap().image_size();
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)" && size(h) == [4, 2]), "shows {:?} of {:?}", inspector_shows(&h), size(&h));
    step_for(&mut h, 0.3, |_| false);
    assert!(h.text_drawn(&crate::i18n::tr("inspector.thumbnail_ps")), "not said to be a thumbnail");
    assert!(!h.text_drawn(&pages), "pages told");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The inspector's footer has one menu for how it shows an image: its
/// channels (its button shows those shown), its filter and its outline.
/// The channels and the outline are chosen with the menu open, the filter
/// closes it; the outline says on hover what it is. A picture drawn for
/// its zoom (an SVG, a PDF's page) has no filter; a PDF's page, opaque, no
/// alpha to choose (#615).
#[test]
fn the_inspectors_image_menu_holds_its_channels_filter_and_outline() {
    use crate::app::Popup;
    use crate::i18n::tr;
    let mut h = Harness::new();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 40])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let dir = file_in_inspector(&mut h, "a.png", png);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    let id = h.app.panels[0].id;
    let insp = |h: &Harness| h.app.panel(id).unwrap().inspector.as_ref().map(|i| (i.channels().map(|c| c.1), i.nearest, i.outline)).unwrap();
    let open = |h: &Harness| matches!(h.app.overlay.popup, Some(Popup::InspectorImage { .. }));
    let (nearest, bilinear, outline) = (tr("inspector.nearest"), tr("inspector.bilinear"), tr("inspector.outline"));
    assert!(!h.text_drawn(&nearest) && !h.text_drawn(&outline), "in the footer");
    let button = h.text_rect("RGBA").expect("no menu button");
    h.click(button.center());
    assert!(open(&h), "not opened by its button");
    for t in [&nearest, &bilinear, &outline, &tr("inspector.channel_alpha")] {
        assert!(h.text_drawn(t), "{t} not in the menu");
    }
    // The outline, said on hover; chosen, the menu open.
    let r = h.text_rect(&outline).unwrap();
    h.move_to(r.center());
    for _ in 0..60 {
        h.step(Vec::new());
    }
    assert!(h.text_drawn(&tr("inspector.outline_tip")), "the outline not said on hover");
    h.click(r.center());
    assert!(open(&h) && insp(&h).2, "the outline: {:?}, open {}", insp(&h), open(&h));
    // Red alone (its row), the menu open; its button says so.
    let r = h.text_rect(&tr("inspector.channel_red")).unwrap();
    h.click(r.center());
    assert!(open(&h), "closed by a channel");
    assert_eq!(insp(&h).0, Some([true, false, false, false]));
    // The filter: chosen, the menu closed.
    let r = h.text_rect(&nearest).unwrap();
    h.click(r.center());
    assert!(!open(&h) && insp(&h).1, "the filter: {:?}, open {}", insp(&h), open(&h));
    assert!(h.text_drawn("R"), "the button does not show red alone");
    // An SVG has no filter, its alpha may be chosen; a PDF's page has
    // neither: from Blue, the next is Alpha, then the outline.
    std::fs::write(dir.join("b.svg"), RED_SVG).unwrap();
    std::fs::write(dir.join("c.pdf"), crate::pdf::tests::Made::default().bytes()).unwrap();
    h.wait_listed(id, 3);
    for (k, next) in [(1, 5), (2, 7)] {
        h.app.tab_mut().move_cursor(k, false);
        assert!(step_for(&mut h, 20.0, |h| inspector_shows(h) == "(image)" && h.app.active().inspector.as_ref().unwrap().drawn_size().is_some()), "{k}: shows {:?}", inspector_shows(&h));
        h.app.overlay.popup = Some(Popup::InspectorImage { panel: id, anchor: Pos2::new(300.0, 600.0), sel: 4, drawn: true });
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert!(h.text_drawn(&outline) && !h.text_drawn(&nearest) && !h.text_drawn(&bilinear), "{k}: a filter in the menu");
        h.key(egui::Key::ArrowDown, Modifiers::NONE);
        assert!(matches!(h.app.overlay.popup, Some(Popup::InspectorImage { sel, .. }) if sel == next), "{k}: {:?}", h.app.overlay.popup.as_ref().map(|_| ()));
        h.key(egui::Key::Escape, Modifiers::NONE);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// The filter chosen for images (the nearest) shows on them alone: a
/// picture drawn for its zoom (an SVG's, a PDF's page), whose menu has no
/// filter, is shown with the bilinear one, and the next image with the
/// filter chosen (#615, the fourth review's 4). A PSD's image, drawn no
/// larger than its pixels, is scaled as an image is: with the filter
/// chosen (#636).
#[test]
fn the_filter_chosen_shows_on_images_alone() {
    use egui::TextureOptions;
    let mut h = Harness::new();
    let mut png = Vec::new();
    image::RgbaImage::from_pixel(4, 4, image::Rgba([10, 20, 30, 40])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
    let dir = file_in_inspector(&mut h, "a.png", png);
    std::fs::write(dir.join("b.svg"), RED_SVG).unwrap();
    std::fs::write(dir.join("c.pdf"), crate::pdf::tests::Made::default().bytes()).unwrap();
    let psd = crate::psd::tests::Made { size: [4, 4], channels: vec![vec![90; 16]; 3], ..Default::default() };
    std::fs::write(dir.join("d.psd"), psd.bytes()).unwrap();
    let id = h.app.panels[0].id;
    h.wait_listed(id, 4);
    assert!(step_for(&mut h, 10.0, |h| inspector_shows(h) == "(image)"), "shows {:?}", inspector_shows(&h));
    h.app.panel_mut(id).unwrap().inspector.as_mut().unwrap().nearest = true;
    // Shown (drawn or not, as `drawn`), and with what filter.
    let shown = |h: &Harness, drawn: bool| {
        let insp = h.app.active().inspector.as_ref().unwrap();
        (insp.channels().is_some() && insp.shows_drawn() == drawn).then(|| insp.texture().and_then(|id| h.filters.get(&id).copied())).flatten()
    };
    for (k, drawn, filter) in [(0, false, TextureOptions::NEAREST), (1, true, TextureOptions::LINEAR), (2, true, TextureOptions::LINEAR), (3, false, TextureOptions::NEAREST), (0, false, TextureOptions::NEAREST)] {
        h.app.tab_mut().move_cursor(k, false);
        assert!(step_for(&mut h, 20.0, |h| shown(h, drawn).is_some()), "{k}: not shown");
        for _ in 0..3 {
            h.step(Vec::new());
        }
        assert_eq!(shown(&h, drawn), Some(filter), "{k}");
    }
    assert!(h.app.active().inspector.as_ref().unwrap().nearest, "the filter chosen not kept");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The image menu, open as what it shows changes (an Illustrator file
/// shown by its thumbnail, then its page drawn, saved meanwhile as a PDF),
/// goes back to its first item: the item now at the place of the one
/// chosen with the keys is not chosen in its stead (#615, the fourth
/// review's 7).
#[test]
fn the_image_menu_goes_back_to_its_first_item_as_its_items_change() {
    use crate::app::Popup;
    use crate::i18n::tr;
    use crate::pdf::tests::{ai7, ai8, Made};
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.ai", ai8(&ai7(4, 2, &[[255, 0, 0], [0, 255, 0]], &[0xfd, 4, 0, 1, 1, 1, 1]), "\r\n"));
    let id = h.app.panels[0].id;
    let shown = |h: &Harness| h.app.active().inspector.as_ref().filter(|i| i.channels().is_some()).map(|i| i.shows_drawn());
    assert!(step_for(&mut h, 10.0, |h| shown(h).is_some()), "its thumbnail not shown: {:?}", inspector_shows(&h));
    assert_eq!(shown(&h), Some(false), "drawn");
    // The nearest filter, chosen with the keys (not yet taken).
    h.app.overlay.popup = Some(Popup::InspectorImage { panel: id, anchor: Pos2::new(300.0, 600.0), sel: 7, drawn: false });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(h.text_drawn(&tr("inspector.nearest")), "no filter in the menu");
    std::fs::write(dir.join("a.ai"), Made::default().bytes()).unwrap();
    h.app.exec(Cmd::Refresh);
    assert!(step_for(&mut h, 20.0, |h| shown(h) == Some(true)), "its page not drawn: {:?}", inspector_shows(&h));
    h.step(Vec::new());
    let sel = |h: &Harness| match &h.app.overlay.popup {
        Some(Popup::InspectorImage { sel, .. }) => Some(*sel),
        _ => None,
    };
    assert_eq!(sel(&h), Some(0), "the menu");
    h.key(egui::Key::Enter, Modifiers::NONE);
    assert!(!h.app.active().inspector.as_ref().unwrap().outline, "the outline chosen in the filter's stead");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The footer of a table tells what fits beside its filter box, and "…"
/// for the rest: at any width, nothing it tells is drawn over the box or
/// over another (the room each takes counted with the space after it,
/// #615, the third review's 7).
#[test]
fn the_footer_of_a_table_tells_what_fits_beside_its_filter() {
    let mut h = Harness::new();
    // Past what is read of a text (`textload::TEXT_LIMIT`): its encoding,
    // rows and columns told, and that it was cut short.
    let mut csv = String::from("a,b,c,d\n");
    while csv.len() as u64 <= crate::textload::TEXT_LIMIT {
        csv.push_str("1,2,3,4\n");
    }
    let dir = file_in_inspector(&mut h, "t.csv", csv);
    assert!(step_for(&mut h, 5.0, |h| h.app.active().inspector.as_ref().is_some_and(|i| i.shows_table())), "not shown as a table");
    let truncated = crate::i18n::tr("inspector.truncated");
    fn texts_in(s: &egui::Shape, out: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Text(t) => out.push((t.galley.text().to_string(), t.galley.rect.translate(t.pos.to_vec2()))),
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts_in(s, out)),
            _ => {}
        }
    }
    let mut cut = false;
    for k in 0..=40 {
        let share = 0.2 + 0.01 * k as f32;
        h.app.inspector_w = share;
        for _ in 0..3 {
            h.step(Vec::new());
        }
        let body = h.app.active().inspector.as_ref().unwrap().body_rect().unwrap();
        // The filter box (see `Inspector::ui`), and the footer's row.
        let left = body.left() + 8.0;
        let filter_right = left + (body.width() * 0.45).min(240.0);
        let row = body.bottom()..=body.bottom() + 40.0;
        // Not what the body draws (clipped to it).
        let footer = Pos2::new(body.center().x, body.bottom() + 17.0);
        let mut all = Vec::new();
        h.shapes.iter().filter(|c| c.clip_rect.contains(footer)).for_each(|c| texts_in(&c.shape, &mut all));
        all.retain(|(_, r)| row.contains(&r.center().y) && r.left() >= body.left() && r.right() <= body.right() + 1.0);
        // What is drawn in the box: its glyph and its hint.
        let told: Vec<&(String, Rect)> = all.iter().filter(|(_, r)| r.left() > left + 40.0).collect();
        assert!(!told.is_empty(), "{share}: nothing told: {all:?}");
        for (s, r) in &told {
            assert!(r.left() >= filter_right - 0.5, "{share}: {s:?} drawn over the filter box (to {filter_right}): {all:?}");
        }
        for (i, (a, ra)) in told.iter().enumerate() {
            for (b, rb) in &told[i + 1..] {
                assert!(!ra.shrink(0.5).intersects(rb.shrink(0.5)), "{share}: {a:?} drawn over {b:?}: {all:?}");
            }
        }
        cut |= told.iter().any(|(s, _)| s == "…");
        if share > 0.5 {
            assert!(told.iter().any(|(s, _)| *s == truncated), "{share}: not said to be cut short: {all:?}");
        }
    }
    assert!(cut, "never too narrow for all of it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_shows_what_is_added_to_the_folder_it_shows() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_insp_grows_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("sub").join("x.txt"), "x").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    h.app.tab_mut().move_cursor(0, false);
    h.app.exec(Cmd::ToggleInspector);
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "x.txt"), "shows {:?}", inspector_shows(&h));
    std::fs::write(dir.join("sub").join("y.txt"), "y").unwrap();
    assert!(step_for(&mut h, 5.0, |h| inspector_shows(h) == "x.txt\ny.txt"), "shows {:?}", inspector_shows(&h));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_text_is_chosen_with_the_pointer_and_the_keys() {
    use crate::app::{inspector_extent, INSPECTOR_MIN_W, TITLE_H};
    use egui::Key;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "a.txt", "alpha beta\nsecond line\nthird");
    let chosen = |h: &Harness| h.app.active().inspector.as_ref().unwrap().selected_text();
    // Tab, then Ctrl+A chooses all the text; Esc lets go of it, then of the keys.
    h.key(Key::Tab, Modifiers::NONE);
    assert!(h.app.insp_focus);
    h.app.tab_mut().clear_selection();
    h.key(Key::A, Modifiers::CTRL);
    assert_eq!(chosen(&h).as_deref(), Some("alpha beta\r\nsecond line\r\nthird"));
    assert!(h.app.tab().sel.set.is_empty(), "Ctrl+A does not choose the files");
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(chosen(&h), None);
    assert!(h.app.insp_focus);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.insp_focus);

    // A drag from the first line's start to past the second's end.
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let area = Rect::from_min_max(Pos2::new(r.left(), r.top() + TITLE_H), r.max);
    let left = area.right() - inspector_extent(area.width(), h.app.inspector_w, INSPECTOR_MIN_W);
    let font_px = h.app.opts.inspector_font_size * 96.0 / 72.0;
    let row = |k: f32| area.top() + 30.0 + (font_px + 6.0) * k + font_px / 2.0;
    h.drag(Pos2::new(left + 8.0, row(0.0)), Pos2::new(area.right() - 30.0, row(1.0)));
    assert!(h.app.insp_focus, "a press in the inspector gives it the keys");
    assert_eq!(chosen(&h).as_deref(), Some("alpha beta\r\nsecond line"));

    // A double click chooses a word.
    let x = left + (2.0 + 1.0) * font_px * 0.62 + 22.0 + font_px;
    h.click(Pos2::new(x, row(1.0)));
    h.click(Pos2::new(x, row(1.0)));
    assert_eq!(chosen(&h).as_deref(), Some("second"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn table_cells_are_copied_as_tab_separated_values() {
    use egui::Key;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "t.csv", "name,note\napple,\"say \"\"hi\"\"\"\n\"b,c\",\"two\nlines\"\n");
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::A, Modifiers::CTRL);
    let chosen = h.app.active().inspector.as_ref().unwrap().selected_text();
    assert_eq!(chosen.as_deref(), Some("name\tnote\r\napple\t\"say \"\"hi\"\"\"\r\nb,c\t\"two\nlines\""));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_keys_move_the_caret_in_the_inspector_text() {
    use crate::inspector::TextPos;
    use egui::Key;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "c.txt", "alpha beta\nsecond line\nthird");
    let insp = |h: &Harness| (h.app.active().inspector.as_ref().unwrap().caret(), h.app.active().inspector.as_ref().unwrap().selected_text());
    let at = |line, ch| Some(TextPos { line, ch });
    h.key(Key::Tab, Modifiers::NONE);
    // The first key puts the caret at the start of the first line shown.
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(insp(&h), (at(0, 0), None));
    for _ in 0..3 {
        h.key(Key::ArrowRight, Modifiers::NONE);
    }
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(insp(&h).0, at(1, 3), "Down keeps the column");
    h.key(Key::End, Modifiers::SHIFT);
    assert_eq!(insp(&h), (at(1, 11), Some("ond line".to_string())));
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(insp(&h), (at(1, 3), None), "Left goes to the start of the text chosen");
    h.key(Key::ArrowRight, Modifiers::CTRL);
    assert_eq!(insp(&h).0, at(1, 7), "Ctrl+Right goes past the word and the space");
    h.key(Key::ArrowLeft, Modifiers::CTRL);
    assert_eq!(insp(&h).0, at(1, 0));
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert_eq!(insp(&h).0, at(0, 10), "Left at a line's start goes to the end of the one before");
    h.key(Key::End, Modifiers::CTRL);
    assert_eq!(insp(&h).0, at(2, 5));
    h.key(Key::Home, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(insp(&h), (at(0, 0), Some("alpha beta\r\nsecond line\r\nthird".to_string())));
    // Esc lets go of the text chosen and keeps the caret, then of the keys.
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(insp(&h), (at(0, 0), None));
    assert!(h.app.insp_focus);
    h.key(Key::Escape, Modifiers::NONE);
    assert!(!h.app.insp_focus);
    let _ = std::fs::remove_dir_all(&dir);
}

/// The caret of the inspector's text blinks only while its window has the
/// keys: with the window in the background it is not drawn, and asks for
/// no frame (as egui's text fields; it asked for two a second, #533).
#[test]
fn the_inspector_caret_asks_for_no_frame_in_a_window_in_the_background() {
    use egui::Key;
    let mut h = Harness::new();
    h.app.icons.ask_no_frame_to_retry();
    let _dir = TestDir(file_in_inspector(&mut h, "blink.txt", "alpha beta"));
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert!(h.app.insp_focus);
    // A frame of the windows as eframe draws it, the window having the keys
    // or not: the delay it asks for the next.
    let frame = |h: &mut Harness, focused: bool| {
        h.time += 1.0 / 60.0;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), focused, ..Default::default() };
        let app = &mut h.app;
        h.ctx.run(raw, |ctx| app.frame_with_windows(ctx)).viewport_output[&egui::ViewportId::ROOT].repaint_delay
    };
    let settle = |h: &mut Harness, focused: bool| {
        let start = std::time::Instant::now();
        loop {
            let wait = frame(h, focused);
            if !wait.is_zero() || start.elapsed() > std::time::Duration::from_secs(5) {
                return wait;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let blinking = settle(&mut h, true);
    assert!(blinking <= std::time::Duration::from_millis(500) + crate::repaint::FRAME_LATE, "the caret blinks with a frame in {blinking:?}");
    let background = settle(&mut h, false);
    assert_eq!(background, std::time::Duration::MAX, "in the background, the next frame is asked for in {background:?}");
    assert!(h.app.insp_focus, "the inspector keeps the keys");
}

/// The caret's frame is asked for once it is to blink, not a frame's time
/// before (egui takes `predicted_dt` off the delay asked for): drawn
/// before, it asked for the next at once, again and again until it
/// blinked: 8 to 10 frames a second for a caret blinking twice (#547).
#[test]
fn the_inspector_caret_draws_one_frame_each_time_it_blinks() {
    use egui::Key;
    use std::time::Duration;
    let mut h = Harness::new();
    h.app.icons.ask_no_frame_to_retry();
    let _dir = TestDir(file_in_inspector(&mut h, "blink_once.txt", "alpha beta"));
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert!(h.app.insp_focus);
    // A frame of the windows drawn at `time`: the delay it asks for the
    // next, and what asked for the frame before (egui's causes).
    let frame = |h: &mut Harness, time: f64| {
        h.time = time;
        let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(time), ..Default::default() };
        let app = &mut h.app;
        let mut before = Vec::new();
        let out = h.ctx.run(raw, |ctx| {
            before = ctx.repaint_causes();
            app.frame_with_windows(ctx)
        });
        (out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, before)
    };
    // The frames asked for at once (by the keys) drawn first.
    let start = std::time::Instant::now();
    loop {
        let next = h.time + 1.0 / 60.0;
        if !frame(&mut h, next).0.is_zero() || start.elapsed() > Duration::from_secs(5) {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    // Then drawn as eframe draws them: each as the one before asked for it
    // (asked for at once, a few milliseconds later, once that is drawn).
    // `before[k]`: what asked for frames in the frame before the `k`th
    // (or since). The `JOSTLED`th is asked for at once by another thread
    // between it and the one before, as the icons' threads ask when they
    // make one late on a busy machine (#631).
    const JOSTLED: usize = 4;
    let unanswered = h.app.icons.unanswered();
    let mut t = h.time;
    let end = t + 3.0;
    let mut waits = Vec::new();
    let mut before = Vec::new();
    while t < end && waits.len() < 300 {
        let (wait, asked) = frame(&mut h, t);
        assert!(wait <= Duration::from_millis(500) + crate::repaint::FRAME_LATE, "the caret blinks with a frame in {wait:?}");
        t += wait.as_secs_f64().max(0.002);
        waits.push(wait);
        before.push(asked);
        if waits.len() == JOSTLED {
            let ctx = h.ctx.clone();
            std::thread::spawn(move || ctx.request_repaint()).join().unwrap();
        }
    }
    before.push(frame(&mut h, t).1);
    let at_once = |k: usize| waits[k] < Duration::from_millis(20);
    assert!(at_once(JOSTLED), "a frame asked for by another thread is drawn at once: {waits:?}");
    // What asks for the caret's frames: what asked for frames in each of
    // those that wait for it to blink. What asked in only some asked
    // between one and the next (as the other thread did after the
    // `JOSTLED - 1`th), for something else.
    let mut each = (0..waits.len()).filter(|&k| !at_once(k)).map(|k| before[k + 1].iter().cloned().collect::<std::collections::HashSet<_>>());
    let first = each.next().unwrap_or_default();
    let blinking = each.fold(first, |all, these| all.intersection(&these).cloned().collect());
    assert!(!blinking.is_empty(), "nothing asked for frames in each that waits for the caret to blink, in {waits:?}");
    // Anything else works in the background (an icon made, the places of
    // the sidebar answering late), later the busier the machine: the
    // frames it asks for at once are let be (egui draws two, the one it
    // asked in and the next). None is asked for at once at a blink.
    let by_caret: Vec<usize> = (0..waits.len()).filter(|&k| at_once(k) && before[k..=k + 1].iter().flatten().all(|c| blinking.contains(c))).collect();
    let asked: Vec<String> = (0..waits.len()).filter(|&k| at_once(k)).map(|k| format!("{k}: {:?} before it, {:?} in it", before[k], before[k + 1])).collect();
    let blinks = (0..waits.len()).filter(|&k| !at_once(k)).count();
    // Blinking twice a second: 6 times in 3 seconds, a frame each time.
    assert!((5..=7).contains(&blinks), "{blinks} frames drawn in 3 s for the caret, asking for the next in {waits:?}; asked by {asked:?}");
    assert!(by_caret.is_empty(), "frames {by_caret:?} asked for the next at once for the caret, in {waits:?}; asked by {asked:?} ({unanswered} icons being made)");
    assert!(h.app.insp_focus, "the inspector keeps the keys");
}

#[test]
fn up_and_down_go_by_the_wrapped_rows() {
    use egui::Key;
    let mut h = Harness::new();
    let long = "word ".repeat(60);
    let dir = file_in_inspector(&mut h, "w.txt", &format!("{long}\nshort"));
    h.app.active_mut().inspector.as_mut().unwrap().wrap = true;
    h.step(Vec::new());
    let caret = |h: &Harness| h.app.active().inspector.as_ref().unwrap().caret().map(|c| (c.line, c.ch));
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(caret(&h), Some((0, 0)));
    h.key(Key::ArrowDown, Modifiers::NONE);
    let (line, ch) = caret(&h).unwrap();
    assert!(line == 0 && ch > 0 && ch < 300, "Down goes to the next row of the same line: {line} {ch}");
    h.key(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(caret(&h), Some((0, 0)));
    h.key(Key::End, Modifiers::CTRL);
    h.key(Key::ArrowUp, Modifiers::NONE);
    let (line, ch) = caret(&h).unwrap();
    assert!(line == 0 && ch > 200, "Up from the next line goes to the last row of the long one: {line} {ch}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Wrapped, only the lines in view are laid out each frame (#470), and
/// they are drawn where they would be with all laid out.
#[test]
fn the_wrapped_text_lays_out_only_the_lines_in_view() {
    use egui::Key;
    fn lines_drawn(s: &egui::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
        match s {
            egui::Shape::Text(t) if t.galley.text().starts_with("line ") => {
                let r = t.galley.rect.translate(t.pos.to_vec2());
                if clip.intersects(r) {
                    out.push((t.galley.text().to_string(), r));
                }
            }
            egui::Shape::Vec(v) => v.iter().for_each(|s| lines_drawn(s, clip, out)),
            _ => {}
        }
    }
    let drawn = |h: &Harness| {
        let mut out = Vec::new();
        for c in &h.shapes {
            lines_drawn(&c.shape, c.clip_rect, &mut out);
        }
        out.sort_by(|a, b| a.1.top().total_cmp(&b.1.top()));
        out
    };
    let mut h = Harness::new();
    // Under the 256 KB read (`TEXT_LIMIT`), wrapped long lines among them.
    let text: String = (0..15_000).map(|n| if n % 100 == 5 { format!("line {n} {}\n", "word ".repeat(60)) } else { format!("line {n}\n") }).collect();
    assert!(text.len() < crate::textload::TEXT_LIMIT as usize);
    let dir = file_in_inspector(&mut h, "many.txt", &text);
    h.app.active_mut().inspector.as_mut().unwrap().wrap = true;
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let galleys = |h: &Harness| h.ctx.fonts(|f| f.num_galleys_in_cache());
    assert!(galleys(&h) < 2000, "{} galleys laid out", galleys(&h));
    // Rows in order, one under the other, the long line taking several.
    let check = |h: &Harness, from: usize| {
        let d = drawn(h);
        assert!(d.len() > 5, "{} lines drawn", d.len());
        for (k, (t, _)) in d.iter().enumerate() {
            assert!(t.starts_with(&format!("line {} ", from + k)) || *t == format!("line {}", from + k), "{t} drawn as line {}", from + k);
        }
        for w in d.windows(2) {
            assert!(w[0].1.bottom() <= w[1].1.top() + 0.5, "{} over {}", w[0].0, w[1].0);
        }
        d
    };
    let d = check(&h, 0);
    assert!(d.iter().any(|(t, r)| t.starts_with("line 5 ") && r.height() > 30.0), "the long line is wrapped");
    // The caret taken to the end shows it, past the lines laid out once.
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::End, Modifiers::CTRL);
    h.step(Vec::new());
    h.step(Vec::new());
    let first = h.app.active().inspector.as_ref().unwrap().first_drawn();
    let d = check(&h, first);
    assert_eq!(d.last().unwrap().0, "line 14999");
    assert!(galleys(&h) < 2000, "{} galleys laid out", galleys(&h));
    h.key(Key::Home, Modifiers::CTRL);
    h.step(Vec::new());
    assert_eq!(h.app.active().inspector.as_ref().unwrap().first_drawn(), 0);
    check(&h, 0);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_text_scrolls_to_follow_the_caret() {
    use egui::Key;
    let mut h = Harness::new();
    let text: String = (1..=300).map(|n| format!("line {n}\n")).collect();
    let dir = file_in_inspector(&mut h, "long.txt", &text);
    let insp = |h: &Harness| {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.caret().unwrap().line, i.first_drawn())
    };
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::End, Modifiers::CTRL);
    h.step(Vec::new());
    let (line, first) = insp(&h);
    assert_eq!(line, 299);
    assert!(first > 250, "the end is in view: {first}");
    h.key(Key::Home, Modifiers::CTRL);
    h.step(Vec::new());
    assert_eq!(insp(&h), (0, 0));
    // Down past the bottom of the view scrolls by a line at a time.
    h.key(Key::PageDown, Modifiers::NONE);
    let (line, first) = insp(&h);
    assert!(line > 5 && first == 0, "a page down stays in the view: {line} {first}");
    for _ in 0..3 {
        h.key(Key::ArrowDown, Modifiers::NONE);
    }
    h.step(Vec::new());
    let (line2, first2) = insp(&h);
    assert_eq!(line2, line + 3);
    assert!(first2 > 0 && first2 <= 3, "the view follows the caret: {first2}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_keys_move_the_active_cell_of_a_table() {
    use egui::Key;
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "k.csv", "a,b,c\n1,2,3\n4,5,6\n");
    let insp = |h: &Harness| {
        let i = h.app.active().inspector.as_ref().unwrap();
        (i.active_cell(), i.selected_text())
    };
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(insp(&h), (Some((0, 0)), Some("a".to_string())), "the first key starts at the top left");
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(insp(&h).0, Some((1, 1)));
    h.key(Key::ArrowRight, Modifiers::SHIFT);
    h.key(Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(insp(&h), (Some((2, 2)), Some("2\t3\r\n5\t6".to_string())));
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(insp(&h), (Some((2, 2)), Some("6".to_string())), "Esc keeps the active cell");
    h.key(Key::Home, Modifiers::NONE);
    assert_eq!(insp(&h).0, Some((2, 0)));
    h.key(Key::Home, Modifiers::CTRL);
    assert_eq!(insp(&h).0, Some((0, 0)));
    h.key(Key::End, Modifiers::CTRL);
    assert_eq!(insp(&h).0, Some((2, 2)));
    h.key(Key::ArrowUp, Modifiers::CTRL);
    assert_eq!(insp(&h).0, Some((0, 2)));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn part_of_a_cell_is_chosen_with_the_pointer() {
    use crate::app::{inspector_extent, INSPECTOR_MIN_W, TITLE_H};
    let mut h = Harness::new();
    let dir = file_in_inspector(&mut h, "p.csv", "hello world,x\n1,2\n");
    let chosen = |h: &Harness| h.app.active().inspector.as_ref().unwrap().selected_text();
    let id = h.app.panels[0].id;
    let r = h.app.panel_rect(id);
    let area = Rect::from_min_max(Pos2::new(r.left(), r.top() + TITLE_H), r.max);
    let left = area.right() - inspector_extent(area.width(), h.app.inspector_w, INSPECTOR_MIN_W);
    let font_px = h.app.opts.inspector_font_size * 96.0 / 72.0;
    // The header's first cell: past the row numbers, below the column letters.
    let text_x = left + font_px * 0.62 + 16.0 + 8.0;
    let y = area.top() + 30.0 + font_px + 8.0 + 8.0;
    let at = Pos2::new(text_x + font_px * 0.6, y);
    h.click(at);
    h.click(at);
    assert_eq!(chosen(&h).as_deref(), Some("hello"), "a double click chooses a word in the cell");
    // A drag in the cell chooses its text, not the cell.
    h.drag(Pos2::new(text_x - 4.0, y), Pos2::new(text_x + font_px * 3.5, y));
    let part = chosen(&h).unwrap();
    assert!(part.len() > 1 && "hello world".starts_with(&part) && part != "hello world", "{part:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_sidebar_takes_the_keys_with_tab() {
    use crate::ui_chrome::{SideAct, SideKey};
    use egui::Key;
    let mut h = Harness::new();
    let panel = h.app.active_panel;
    assert!(!h.app.side_focus);

    // Tab goes to the sidebar (after the only panel) and back.
    h.key(Key::Tab, Modifiers::NONE);
    assert!(h.app.side_focus, "Tab into the sidebar");
    assert!(h.app.side_cursor.is_some());
    h.key(Key::Tab, Modifiers::NONE);
    assert!(!h.app.side_focus, "Tab back to the listing");
    assert_eq!(h.app.active_panel, panel);
    h.key(Key::Tab, Modifiers::SHIFT);
    assert!(h.app.side_focus, "Shift+Tab into the sidebar");

    // Up and Down move through the rows; Home and End to the ends.
    h.key(Key::Home, Modifiers::NONE);
    assert_eq!(h.app.side_cursor.as_ref(), Some(&h.app.side_rows[0].key));
    h.key(Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.app.side_cursor.as_ref(), Some(&h.app.side_rows[1].key));
    h.key(Key::ArrowUp, Modifiers::NONE);
    assert_eq!(h.app.side_cursor.as_ref(), Some(&h.app.side_rows[0].key));
    h.key(Key::End, Modifiers::NONE);
    assert_eq!(h.app.side_cursor.as_ref(), Some(&h.app.side_rows.last().unwrap().key));

    // A folder of the places section (in this test's home: no user's folder
    // nor drive is listed): Enter shows it, Ctrl+Enter in a new tab.
    let row = h.app.side_rows.iter().find(|r| matches!(&r.act, SideAct::Place(p) if p.is_dir() && p.starts_with(h.home.path()) && *p != h.app.tab().path)).cloned().expect("a place");
    let SideAct::Place(dir) = row.act.clone() else { unreachable!() };
    let before = h.app.tab().path.clone();
    h.app.side_cursor = Some(row.key.clone());
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(h.app.tab().path, dir, "Enter shows the place");
    assert!(h.app.side_focus, "the sidebar keeps the keys");
    // Alt+Left is still Back (not Left in the sidebar).
    h.key(Key::ArrowLeft, Modifiers::ALT);
    assert_eq!(h.app.tab().path, before, "Alt+Left goes back");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&row.key));
    h.key(Key::ArrowRight, Modifiers::ALT);
    assert_eq!(h.app.tab().path, dir, "Alt+Right goes forward");
    let tabs = h.app.active().tabs.len();
    h.key(Key::Enter, Modifiers::CTRL);
    assert_eq!(h.app.active().tabs.len(), tabs + 1, "Ctrl+Enter opens a new tab");

    // Left goes to the section's header, then closes it; Right opens it,
    // then goes to its first item.
    h.app.side_cursor = Some(row.key.clone());
    h.key(Key::ArrowLeft, Modifiers::NONE);
    let SideKey::Header(sec) = h.app.side_cursor.clone().unwrap() else { panic!("not on a header: {:?}", h.app.side_cursor) };
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert!(h.app.collapsed.contains(sec), "Left closes {sec}");
    assert!(!h.app.side_rows.iter().any(|r| r.key == row.key), "its items are gone");
    h.key(Key::ArrowRight, Modifiers::NONE);
    assert!(!h.app.collapsed.contains(sec), "Right opens {sec}");
    h.key(Key::ArrowRight, Modifiers::NONE);
    let i = h.app.side_rows.iter().position(|r| r.key == SideKey::Header(sec)).unwrap();
    assert_eq!(h.app.side_cursor.as_ref(), Some(&h.app.side_rows[i + 1].key), "Right goes to the first item");

    // Keys for the listing's items do nothing there meanwhile.
    h.key(Key::A, Modifiers::CTRL);
    assert!(h.app.tab().sel.set.is_empty(), "Ctrl+A does not select in the listing");

    // A click in the listing takes the keys back.
    let r = h.app.panel_rect(panel);
    h.click(Pos2::new(r.center().x, r.bottom() - 30.0));
    assert!(!h.app.side_focus);
}

#[test]
fn sidebar_items_open_as_the_sidebar_single_click_option_says() {
    use crate::ui_chrome::{SideAct, SideKey};
    let mut h = Harness::new();
    // The places only: the drives above them come in meanwhile, moving them.
    h.app.state.sidebar.hidden_sections = h.app.state.sidebar.sections().into_iter().filter(|s| *s != "places").map(str::to_string).collect();
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let start = h.app.tab().path.clone();
    // In this test's home: no user's folder is listed.
    let places: Vec<_> = h.app.side_rows.iter().filter(|r| matches!(&r.act, SideAct::Place(p) if p.is_dir() && p.starts_with(h.home.path()) && *p != start)).cloned().collect();
    assert!(places.len() >= 2, "two places to click");
    let (row, other) = (places[0].key.clone(), places[1].key.clone());
    let SideAct::Place(dir) = places[0].act.clone() else { unreachable!() };
    let quick_click = |h: &mut Harness, key: &SideKey| {
        let r = h.app.side_rows.iter().find(|r| &r.key == key).map(|r| r.rect).expect("the row");
        assert!(r.bottom() < 600.0, "the row is in sight: {r:?}");
        h.move_to(r.center());
        h.button(true);
        h.button(false);
    };
    let settle = |h: &mut Harness| {
        for _ in 0..40 {
            h.step(Vec::new());
        }
    };

    // On by default, as before the option.
    assert!(h.app.opts.sidebar_single_click_open);
    // Off: a click chooses the place, a double click shows it; the panels'
    // option does not count.
    h.app.opts.sidebar_single_click_open = false;
    h.app.opts.single_click_open = true;
    quick_click(&mut h, &row);
    settle(&mut h);
    assert_eq!(h.app.tab().path, start, "a click does not show it");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&row), "a click chooses it");
    // A click on another place, then at once one on this: no double click.
    quick_click(&mut h, &other);
    quick_click(&mut h, &row);
    settle(&mut h);
    assert_eq!(h.app.side_cursor.as_ref(), Some(&row));
    assert_eq!(h.app.tab().path, start, "clicks on two places are no double click");
    quick_click(&mut h, &row);
    quick_click(&mut h, &row);
    settle(&mut h);
    assert_eq!(h.app.tab().path, dir, "a double click shows it");

    // On (with the panels' option off): a click shows it.
    let id = h.app.active_panel;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(start.clone());
    h.app.opts.single_click_open = false;
    h.app.opts.sidebar_single_click_open = true;
    settle(&mut h);
    assert_eq!(h.app.tab().path, start);
    quick_click(&mut h, &row);
    settle(&mut h);
    assert_eq!(h.app.tab().path, dir, "a click shows it");
}

#[test]
fn sidebar_headers_and_bookmark_folders_fold_as_the_sidebar_single_click_option_says() {
    use crate::app::Popup;
    use crate::bookmarks::{Bm, Link};
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string()];
    h.app.bm_tree_mut().push(Bm::Folder { name: "f".into(), items: vec![Bm::Path(Link::new(h.dir.0.clone()))], open: false });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let quick_click = |h: &mut Harness, key: &SideKey| {
        let r = h.app.side_rows.iter().find(|r| &r.key == key).map(|r| r.rect).expect("the row");
        assert!(r.bottom() < 600.0, "the row is in sight: {r:?}");
        h.move_to(r.center());
        h.button(true);
        h.button(false);
    };
    let settle = |h: &mut Harness| {
        for _ in 0..40 {
            h.step(Vec::new());
        }
    };
    let folder_open = |h: &Harness| matches!(h.app.bm_tree().first(), Some(Bm::Folder { open: true, .. }));
    let header = SideKey::Header("places");
    let folder = SideKey::Bm(vec![0]);

    // Off: a click chooses the header or folder, a double click folds it.
    h.app.opts.sidebar_single_click_open = false;
    h.app.opts.single_click_open = true;
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(!h.app.collapsed.contains("places"), "a click does not fold the header");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&header), "a click chooses the header");
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(!folder_open(&h), "a click does not open the folder");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&folder), "a click chooses the folder");
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(folder_open(&h), "a double click opens the folder");
    // Two double clicks at once: each opens or closes it.
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(folder_open(&h), "two quick double clicks close and open the folder");
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(!folder_open(&h), "the third click starts again: no triple click");
    quick_click(&mut h, &folder);
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(folder_open(&h));
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(h.app.collapsed.contains("places"), "a double click folds the header");
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(!h.app.collapsed.contains("places"), "a double click opens the header");
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(!h.app.collapsed.contains("places"), "two quick double clicks fold and open the header");
    quick_click(&mut h, &header);
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(h.app.collapsed.contains("places"));
    // The recent items' header still opens its list with a click.
    quick_click(&mut h, &SideKey::Header("recents"));
    settle(&mut h);
    assert!(matches!(h.app.overlay.popup, Some(Popup::Recents { .. })), "a click opens the recent items");
    h.app.overlay.popup = None;
    settle(&mut h);

    // On: a click folds them.
    h.app.opts.sidebar_single_click_open = true;
    quick_click(&mut h, &header);
    settle(&mut h);
    assert!(!h.app.collapsed.contains("places"), "a click opens the header");
    quick_click(&mut h, &folder);
    settle(&mut h);
    assert!(!folder_open(&h), "a click closes the folder");
}

#[test]
fn arrows_as_a_bookmark_rename_starts_do_not_move_the_sidebar() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
        h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    }
    for _ in 0..3 {
        h.step(Vec::new());
    }
    for key in [egui::Key::ArrowDown, egui::Key::ArrowUp] {
        h.app.side_focus = true;
        h.app.side_cursor = Some(SideKey::Bm(vec![1]));
        h.step(Vec::new());
        // As the menu's "Rename" does, at the end of a frame: the key comes
        // in the next one.
        h.app.bookmark_op(BmOp::StartRename(vec![1]));
        h.key(key, Modifiers::NONE);
        assert_eq!(h.app.side_cursor.as_ref(), Some(&SideKey::Bm(vec![1])), "{key:?}: the sidebar's cursor stays");
        assert!(h.app.bm_renaming.as_ref().is_some_and(|(at, _, focus)| *at == vec![1] && !focus.pending()), "{key:?}: renaming f2, its field given the focus");
        // The field itself has the keys: the name (all chosen) is replaced.
        h.step(vec![Event::Text("z".into())]);
        assert_eq!(h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone()), Some("z".to_string()), "{key:?}: typed in the field");
        h.key(egui::Key::Escape, Modifiers::NONE);
        assert!(h.app.bm_renaming.is_none(), "{key:?}: Escape ends it");
    }
    assert!(matches!(h.app.bm_tree().get(1), Some(Bm::Folder { name, .. }) if name == "f2"), "the name is kept");
}

#[test]
fn a_new_bookmark_folder_is_shown_to_be_named_and_a_rename_not_shown_ends() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    h.app.bm_tree_mut().insert(0, Bm::Folder { name: "f1".into(), items: Vec::new(), open: false });
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let name_new = |h: &mut Harness, what: &str| {
        h.app.bookmark_op(BmOp::NewFolder(None));
        h.key(egui::Key::ArrowDown, Modifiers::NONE);
        h.step(vec![Event::Text("z".into())]);
        assert_eq!(h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone()), Some("z".to_string()), "{what}: the new folder's name is typed");
        h.key(egui::Key::Enter, Modifiers::NONE);
        assert!(h.app.bm_renaming.is_none(), "{what}: Enter ends it");
        assert!(matches!(h.app.bm_tree().last(), Some(Bm::Folder { name, .. }) if name == "z"), "{what}: named");
    };
    // From the menu of the folded section's header: the section opens.
    h.app.collapsed.insert("bookmarks".to_string());
    h.step(Vec::new());
    name_new(&mut h, "folded");
    assert!(!h.app.collapsed.contains("bookmarks"), "the section is open");
    // While filtering the sidebar (which shows no folders): the filter goes.
    h.app.sidebar_filter = "f1".to_string();
    h.step(Vec::new());
    name_new(&mut h, "filtered");
    assert!(h.app.sidebar_filter.is_empty(), "the filter is cleared");
    // A rename whose field is not drawn (the sidebar hidden) ends, and the
    // keys are not held for it.
    h.app.sidebar_visible = false;
    h.app.bookmark_op(BmOp::StartRename(vec![0]));
    h.step(Vec::new());
    assert!(h.app.bm_renaming.is_none(), "the rename ends");
    assert!(matches!(h.app.bm_tree().first(), Some(Bm::Folder { name, .. }) if name == "f1"), "the name is kept");
}

#[test]
fn a_bookmark_rename_is_drawn_only_in_the_window_it_started_in() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    use crate::widgets::FieldFocus;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
        h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    }
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let open = |h: &mut Harness| h.app.new_window(crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    let text = |h: &Harness| h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone());
    h.app.side_focus = true;
    h.app.side_cursor = Some(SideKey::Bm(vec![1]));
    // Started in another window (egui gives each window a focus of its
    // own): the rename is that window's, this one keeps its sidebar's keys.
    // (Not drawn here: the test draws every window in one egui window.)
    let vid = open(&mut h);
    h.app.in_window(1, |a| a.bookmark_op(BmOp::StartRename(vec![1])));
    assert!(h.app.bm_renaming.is_none(), "no rename in this window");
    assert!(h.app.wins.list[1].st.bm_renaming.is_some(), "the rename goes on in its window");
    assert!(h.app.side_focus && !h.app.wins.list[1].st.side_focus, "each window has its own keys");
    // One at a time: a rename started here ends the other window's.
    h.app.bookmark_op(BmOp::StartRename(vec![2]));
    assert!(h.app.wins.list[1].st.bm_renaming.is_none(), "one rename at a time");
    h.app.bm_renaming = None;
    h.app.in_window(1, |a| a.bookmark_op(BmOp::StartRename(vec![1])));
    // Its window gone, the rename goes on in the main one: the field is
    // drawn there and has the keys.
    h.app.close_window(&ctx, vid, false);
    assert!(h.app.bm_renaming.as_ref().is_some_and(|(at, _, focus)| *at == vec![1] && *focus == FieldFocus::Again), "moved to the main window");
    h.step(Vec::new());
    assert!(h.app.bm_field_drawn, "the field in the main window");
    // Given again, not chosen: the name is kept.
    h.step(vec![Event::Text("z".into())]);
    assert_eq!(text(&h), Some("f2z".to_string()), "typed in the field");
    // The main window closing takes over the other one's rename, what was
    // typed and the cursor kept.
    open(&mut h);
    h.app.wins.list[1].st.bm_renaming = h.app.bm_renaming.take();
    h.app.close_window(&ctx, egui::ViewportId::ROOT, false);
    assert_eq!(h.app.wins.list.len(), 1);
    h.step(Vec::new());
    h.step(vec![Event::Text("y".into())]);
    assert_eq!(text(&h), Some("f2zy".to_string()), "typed after what was typed");
    // The main window's own rename goes on as it takes over another.
    open(&mut h);
    h.app.close_window(&ctx, egui::ViewportId::ROOT, false);
    h.step(vec![Event::Text("x".into())]);
    assert_eq!(text(&h), Some("f2zyx".to_string()), "kept in the main window");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(h.app.bm_renaming.is_none());
}

/// What showed in a window that closes moves to the main window (a
/// bookmark's rename, a message): closed in the frame that takes the
/// requests to close once they are gathered, with no input in it, once the
/// main window is drawn. That frame asks for the next at once, and what
/// moved is drawn then, not once something else comes (#557).
#[test]
fn what_moves_to_the_main_window_as_another_closes_is_drawn_in_the_next_frame() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::widgets::FieldFocus;
    use std::time::{Duration, Instant};
    fn shown(s: &egui::Shape, text: &str) -> bool {
        match s {
            egui::Shape::Text(t) => t.galley.text() == text,
            egui::Shape::Vec(v) => v.iter().any(|s| shown(s, text)),
            _ => false,
        }
    }
    for message in [false, true] {
        let mut h = Harness::new();
        let ctx = h.ctx.clone();
        h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
        for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
            h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
        }
        let vid = h.app.new_window(crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
        // Frames of every window as eframe draws them, with no input: the
        // frame asked for next, and whether the message was drawn.
        let frame = |h: &mut Harness| {
            h.time += 1.0 / 60.0;
            let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
            let app = &mut h.app;
            let out = h.ctx.run(raw, |ctx| app.frame_with_windows(ctx));
            (out.viewport_output[&egui::ViewportId::ROOT].repaint_delay, out.shapes.iter().any(|c| shown(&c.shape, "moved")))
        };
        // Drawn until nothing asks for a frame soon (the new window shown,
        // the folders listed).
        let start = Instant::now();
        while frame(&mut h).0 < Duration::from_secs(1) {
            assert!(start.elapsed() < Duration::from_secs(5), "frames asked for one after another");
            std::thread::sleep(Duration::from_millis(20));
        }
        if message {
            h.app.overlay.toast("moved".into(), false, vid);
        } else {
            h.app.in_window(1, |a| a.bookmark_op(BmOp::StartRename(vec![1])));
        }
        h.app.ask_close(vid);
        std::thread::sleep(Duration::from_millis(250));
        let (wait, drawn) = frame(&mut h);
        assert_eq!(h.app.wins.list.len(), 1, "closed (message {message})");
        if message {
            assert_eq!(h.app.overlay.toast_vid, Some(egui::ViewportId::ROOT), "the message moved to the main window");
            assert!(!drawn, "not drawn in the frame it moved in");
        } else {
            assert!(h.app.bm_renaming.as_ref().is_some_and(|(at, _, focus)| *at == vec![1] && *focus == FieldFocus::Again), "the rename moved to the main window");
            assert!(!h.app.bm_field_drawn, "its field not drawn in the frame it moved in");
        }
        assert_eq!(wait, Duration::ZERO, "the frame the window closes in asks for the next at once (message {message})");
        // Drawn in the next frame (a message is laid out unseen first, and
        // shown in the frame egui asks for at once: see `egui::Area`).
        let (next, drawn) = frame(&mut h);
        if message {
            let drawn = drawn || (next == Duration::ZERO && frame(&mut h).1);
            assert!(drawn, "the message is drawn in the main window");
        } else {
            assert!(h.app.bm_field_drawn, "the field is drawn in the main window in the next frame");
        }
    }
}

#[test]
fn hiding_the_sidebar_takes_the_keys_from_it_in_every_window() {
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    h.app.new_window(crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    h.app.side_focus = true;
    h.app.wins.list[1].st.side_focus = true;
    h.app.exec(Cmd::ToggleQuickAccess);
    assert!(!h.app.sidebar_visible);
    assert!(!h.app.side_focus && !h.app.wins.list[1].st.side_focus, "the listing takes the keys in every window");
    h.app.exec(Cmd::ToggleQuickAccess);
    assert!(h.app.sidebar_visible);
}

#[test]
fn the_main_window_taking_over_another_takes_where_its_keys_go() {
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    for (main, other) in [(false, true), (true, false)] {
        h.app.new_window(crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
        h.app.side_focus = main;
        h.app.side_cursor = main.then(|| SideKey::Bm(vec![0]));
        h.app.wins.list[1].st.side_focus = other;
        h.app.wins.list[1].st.side_cursor = other.then(|| SideKey::Bm(vec![1]));
        h.app.close_window(&ctx, egui::ViewportId::ROOT, false);
        assert_eq!(h.app.wins.list.len(), 1);
        assert_eq!(h.app.side_focus, other, "the sidebar has the keys as in the window taken over");
        assert_eq!(h.app.side_cursor, other.then(|| SideKey::Bm(vec![1])), "its sidebar's cursor");
    }
}

#[test]
fn arrows_right_after_a_rename_field_takes_the_focus_do_not_take_it_away() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
        h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    }
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // egui moves the focus with an arrow in the frame after it is given
    // too (to a widget beside the field).
    h.app.side_focus = true;
    h.app.side_cursor = Some(SideKey::Bm(vec![1]));
    h.app.bookmark_op(BmOp::StartRename(vec![1]));
    h.step(Vec::new());
    let field = h.ctx.memory(|m| m.focused());
    assert!(field.is_some(), "the bookmark's field has the focus");
    h.key(egui::Key::ArrowUp, Modifiers::NONE);
    assert_eq!(h.ctx.memory(|m| m.focused()), field, "the bookmark's field keeps the focus");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&SideKey::Bm(vec![1])), "the sidebar's cursor stays");
    // The arrow moved the cursor in the field (to the start), the name no
    // longer chosen.
    h.step(vec![Event::Text("z".into())]);
    assert_eq!(h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone()), Some("zf2".to_string()), "typed in the bookmark's field");
    h.key(egui::Key::Escape, Modifiers::NONE);
    // A letter and an arrow in that frame: the letter stays.
    h.app.bookmark_op(BmOp::StartRename(vec![1]));
    h.step(Vec::new());
    let right = |pressed| Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.step(vec![Event::Text("a".into()), right(true)]);
    h.step(vec![right(false)]);
    h.step(Vec::new());
    h.step(vec![Event::Text("b".into())]);
    assert_eq!(h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone()), Some("ab".to_string()), "the letter typed with the arrow stays");
    h.key(egui::Key::Escape, Modifiers::NONE);
    // The same for an item of the listing.
    let dir = std::env::temp_dir().join(format!("filer_rename_arrow_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b", "c"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    h.app.side_focus = false;
    h.app.tab_mut().move_cursor(1, false);
    h.app.tab_mut().start_rename();
    h.step(Vec::new());
    let field = Some(egui::Id::new(("rename", h.app.tab().id)));
    assert_eq!(h.ctx.memory(|m| m.focused()), field, "the item's field has the focus");
    h.key(egui::Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.ctx.memory(|m| m.focused()), field, "the item's field keeps the focus");
    assert_eq!(h.app.tab().cursor(), Some(1), "the cursor stays");
    h.step(vec![Event::Text("z".into())]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.clone()), Some("bz".to_string()), "typed in the item's field (at its end)");
    h.app.tab_mut().renaming = None;
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_scrolled_out_of_view_is_kept_and_a_click_elsewhere_ends_it() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_rename_scrolled_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for i in 0..80 {
        std::fs::write(dir.join(format!("f{i:02}.txt")), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 80);
    h.app.side_focus = false;
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let field = egui::Id::new(("rename", h.app.tab().id));
    let shown = |h: &Harness| h.ctx.read_response(field).is_some_and(|f| f.interact_rect.is_positive());
    let away = |h: &mut Harness| {
        h.move_to(Pos2::new(r.left() + 120.0, top + 60.0));
        for _ in 0..20 {
            h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, -1.0), modifiers: Modifiers::NONE }]);
        }
        for _ in 0..3 {
            h.step(Vec::new());
        }
    };
    h.app.tab_mut().move_cursor(1, false);
    h.app.tab_mut().start_rename();
    h.step(Vec::new());
    h.step(Vec::new());
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "the field has the focus");
    assert!(shown(&h), "the field is shown");
    // Scrolled out of view: the rename and the focus stay.
    away(&mut h);
    assert!(!shown(&h), "the item is scrolled out of view");
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.path.clone()), Some(dir.join("f01.txt")), "still renaming");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "the field keeps the focus");
    // A letter typed goes into it, and the item is scrolled back.
    h.step(vec![Event::Text("z".into())]);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.clone()), Some("z.txt".to_string()), "typed in the field");
    assert!(shown(&h), "the item is scrolled back");
    // Scrolled away again, a click elsewhere ends it with the name typed.
    away(&mut h);
    assert!(!shown(&h), "the item is scrolled out of view again");
    h.click(Pos2::new(r.left() + 120.0, top + 100.0));
    assert!(h.app.tab().renaming.is_none(), "a click elsewhere ends it");
    assert!(dir.join("z.txt").exists() && !dir.join("f01.txt").exists(), "renamed");
    // Read again (in the background) with the renamed item chosen: waited
    // for, as it would take the cursor from the item renamed next.
    let start = std::time::Instant::now();
    loop {
        let t = h.app.tab();
        if !t.is_loading() && t.cursor().and_then(|c| t.rows.get(c)).is_some_and(|r| r.e.path == dir.join("z.txt")) {
            break;
        }
        assert!(start.elapsed() < std::time::Duration::from_secs(5), "the folder is read again with the renamed item chosen");
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.step(Vec::new());
    }
    // Out of view, the IME stays on (egui turns it off for a field not
    // seen) and what it gives goes into the field.
    {
        let t = h.app.tab_mut();
        let first = t.rows[0].e.path.clone();
        t.set_cursor(0);
        t.sel.set = std::collections::HashSet::from([first]);
        t.scroll_to_cursor = true;
        t.start_rename();
    }
    for _ in 0..4 {
        h.step(Vec::new());
    }
    assert!(shown(&h), "the field is shown");
    away(&mut h);
    assert!(!shown(&h), "the item is scrolled out of view");
    assert_eq!(h.ctx.memory(|m| m.focused()), Some(field), "the field keeps the focus");
    h.time += 1.0 / 60.0;
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), ..Default::default() };
    let app = &mut h.app;
    let out = h.ctx.run(raw, |ctx| app.frame(ctx));
    let ime = out.platform_output.ime.expect("the IME stays on");
    assert!(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0)).contains_rect(ime.rect), "its window on the screen: {:?}", ime.rect);
    h.step(vec![Event::Ime(egui::ImeEvent::Enabled)]);
    h.step(vec![Event::Ime(egui::ImeEvent::Commit("あ".into()))]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.clone()), Some("あ.txt".to_string()), "the IME's letters go into it");
    // The item gone from the listing (read again), the rename ends.
    away(&mut h);
    assert!(!shown(&h), "the item is scrolled out of view");
    let gone = h.app.tab().renaming.as_ref().unwrap().path.clone();
    std::fs::remove_file(&gone).unwrap();
    h.app.tab_mut().reload();
    h.wait_listed(id, 79);
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert!(h.app.tab().renaming.is_none(), "the item gone, the rename ends");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn letters_typed_as_a_rename_field_is_shown_go_into_it() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    for (k, name) in ["f1", "f2", "f3"].into_iter().enumerate() {
        h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    }
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let right = |pressed| Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let f2 = |pressed| Event::Key { key: egui::Key::F2, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let key_a = |pressed| Event::Key { key: egui::Key::A, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let key_c = |pressed| Event::Key { key: egui::Key::C, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    let bm_text = |h: &Harness| h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone());
    h.app.side_focus = true;
    h.app.side_cursor = Some(SideKey::Bm(vec![1]));
    // In the frame the field is shown (before it has the focus): the name
    // (all chosen) is replaced.
    h.app.bookmark_op(BmOp::StartRename(vec![1]));
    h.step(vec![Event::Text("a".into())]);
    assert_eq!(bm_text(&h), Some("a".to_string()), "the bookmark's letter shown with the field");
    h.step(vec![Event::Text("b".into())]);
    assert_eq!(bm_text(&h), Some("ab".to_string()), "typed after it");
    h.key(egui::Key::Escape, Modifiers::NONE);
    // With an arrow in that frame: the arrow is dropped, the letter kept.
    h.app.bookmark_op(BmOp::StartRename(vec![1]));
    h.step(vec![Event::Text("a".into()), right(true)]);
    h.step(vec![right(false)]);
    h.step(Vec::new());
    h.step(vec![Event::Text("b".into())]);
    assert_eq!(bm_text(&h), Some("ab".to_string()), "the bookmark's letter shown with the field and an arrow");
    assert_eq!(h.app.side_cursor.as_ref(), Some(&SideKey::Bm(vec![1])), "the sidebar's cursor stays");
    h.key(egui::Key::Escape, Modifiers::NONE);
    // In the frame of the key starting it.
    h.step(vec![f2(true), key_a(true), Event::Text("a".into())]);
    h.step(vec![f2(false), key_a(false)]);
    h.step(vec![Event::Text("b".into())]);
    assert_eq!(bm_text(&h), Some("ab".to_string()), "the bookmark's letter typed with F2");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(matches!(h.app.bm_tree().get(1), Some(Bm::Folder { name, .. }) if name == "f2"), "the name is kept");

    // The same for an item of the listing: its name without the extension
    // is replaced, and the letters do not choose an item.
    let dir = std::env::temp_dir().join(format!("filer_rename_first_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["a.txt", "b.txt", "c.txt"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    h.app.side_focus = false;
    h.app.opts.char_key_action = crate::settings::CharKeyAction::JumpToName;
    let item_text = |h: &Harness| h.app.tab().renaming.as_ref().map(|r| r.text.clone());
    h.app.tab_mut().move_cursor(1, false);
    h.app.tab_mut().start_rename();
    h.step(vec![Event::Text("c".into())]);
    assert_eq!(item_text(&h), Some("c.txt".to_string()), "the item's letter shown with the field");
    h.step(vec![Event::Text("d".into())]);
    assert_eq!(item_text(&h), Some("cd.txt".to_string()), "typed after it");
    h.key(egui::Key::Escape, Modifiers::NONE);
    h.app.tab_mut().start_rename();
    h.step(vec![Event::Text("c".into()), right(true)]);
    h.step(vec![right(false)]);
    h.step(Vec::new());
    h.step(vec![Event::Text("d".into())]);
    assert_eq!(item_text(&h), Some("cd.txt".to_string()), "the item's letter shown with the field and an arrow");
    h.key(egui::Key::Escape, Modifiers::NONE);
    h.step(vec![f2(true), key_c(true), Event::Text("c".into())]);
    h.step(vec![f2(false), key_c(false)]);
    h.step(vec![Event::Text("d".into())]);
    assert_eq!(item_text(&h), Some("cd.txt".to_string()), "the item's letter typed with F2");
    assert_eq!(h.app.tab().cursor(), Some(1), "no item chosen by the letters");
    assert!(h.app.tab().filter.is_empty(), "nothing filtered");
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(h.app.tab().renaming.is_none());
    assert!(dir.join("b.txt").exists(), "the name is kept");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_rename_chooses_a_folders_whole_name_and_a_files_name_without_its_extension() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_rename_choose_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("x.y")).unwrap();
    std::fs::write(dir.join("f.txt"), b"x").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let item_text = |h: &Harness| h.app.tab().renaming.as_ref().map(|r| r.text.clone());
    for (name, typed) in [("x.y", "z"), ("f.txt", "z.txt")] {
        let i = h.app.tab().index_of(&dir.join(name)).unwrap();
        h.app.tab_mut().move_cursor(i as isize, false);
        h.app.tab_mut().start_rename();
        h.step(Vec::new());
        h.step(vec![Event::Text("z".into())]);
        assert_eq!(item_text(&h), Some(typed.to_string()), "{name}");
        h.key(egui::Key::Escape, Modifiers::NONE);
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_ime_is_on_from_the_frame_a_rename_field_is_shown() {
    use crate::app::BmOp;
    use crate::bookmarks::Bm;
    use crate::ui_chrome::SideKey;
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "places".to_string()];
    for (k, name) in ["f1", "f2"].into_iter().enumerate() {
        h.app.bm_tree_mut().insert(k, Bm::Folder { name: name.into(), items: Vec::new(), open: false });
    }
    let right = |pressed| Event::Key { key: egui::Key::ArrowRight, physical_key: None, pressed, repeat: false, modifiers: Modifiers::NONE };
    h.app.side_focus = true;
    h.app.side_cursor = Some(SideKey::Bm(vec![1]));
    h.step(Vec::new());
    assert!(!h.ime, "off in the sidebar");
    h.app.bookmark_op(BmOp::StartRename(vec![1]));
    h.step(Vec::new());
    assert!(h.ime, "on in the frame the bookmark's field is shown");
    h.step(vec![Event::Ime(egui::ImeEvent::Enabled), Event::Ime(egui::ImeEvent::Commit("か".into()))]);
    assert!(h.ime, "kept on");
    assert_eq!(h.app.bm_renaming.as_ref().map(|(_, t, _)| t.clone()), Some("か".to_string()), "the IME's letters replace the name");
    h.key(egui::Key::Escape, Modifiers::NONE);
    h.step(Vec::new());
    assert!(!h.ime, "off again");

    let dir = std::env::temp_dir().join(format!("filer_rename_ime_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for name in ["a.txt", "b.txt"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    h.app.side_focus = false;
    h.app.tab_mut().move_cursor(1, false);
    h.step(Vec::new());
    assert!(!h.ime, "off in the listing");
    h.app.tab_mut().start_rename();
    h.step(Vec::new());
    assert!(h.ime, "on in the frame the item's field is shown");
    h.step(vec![Event::Ime(egui::ImeEvent::Enabled), Event::Ime(egui::ImeEvent::Commit("か".into()))]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.clone()), Some("か.txt".to_string()), "the IME's letters replace the name");
    h.key(egui::Key::Escape, Modifiers::NONE);
    // With an arrow as it is shown (the focus given a frame later).
    h.app.tab_mut().start_rename();
    h.step(vec![right(true)]);
    assert!(h.ime, "on with an arrow");
    h.step(vec![right(false)]);
    assert!(h.ime, "on until the focus is given");
    h.step(Vec::new());
    h.step(vec![Event::Ime(egui::ImeEvent::Enabled), Event::Ime(egui::ImeEvent::Commit("か".into()))]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.clone()), Some("か.txt".to_string()), "the IME's letters go in after an arrow");
    h.key(egui::Key::Escape, Modifiers::NONE);
    h.step(Vec::new());
    assert!(!h.ime, "off once it ends");
    assert!(dir.join("b.txt").exists(), "the name is kept");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A conversion cancelled in a rename field clears what it showed, the
/// rename going on; one committed stays (#646). The events as egui-winit
/// tells them on Windows.
#[test]
fn a_conversion_cancelled_in_a_rename_field_is_cleared() {
    use egui::ImeEvent;
    let dir = std::env::temp_dir().join(format!("filer_rename_cancel_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    h.app.side_focus = false;
    h.app.tab_mut().move_cursor(0, false);
    h.step(Vec::new());
    h.app.tab_mut().start_rename();
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.app.tab().renaming.is_some(), "renamed");
    let text = |h: &Harness| h.app.tab().renaming.as_ref().map(|r| r.text.clone());
    let ime = |e: ImeEvent| Event::Ime(e);
    h.step(vec![ime(ImeEvent::Enabled), ime(ImeEvent::Preedit("かん".into()))]);
    assert_eq!(text(&h), Some("かん.txt".to_string()), "shown being converted");
    h.step(vec![ime(ImeEvent::Disabled), ime(ImeEvent::Disabled)]);
    assert_eq!(text(&h), Some(".txt".to_string()), "cleared once cancelled");
    h.step(vec![ime(ImeEvent::Enabled), ime(ImeEvent::Preedit("か".into()))]);
    h.step(vec![ime(ImeEvent::Disabled), ime(ImeEvent::Commit("可".into())), ime(ImeEvent::Disabled)]);
    assert_eq!(text(&h), Some("可.txt".to_string()), "committed");
    h.step(vec![ime(ImeEvent::Disabled)]);
    assert_eq!(text(&h), Some("可.txt".to_string()), "kept as the IME is turned off");
    h.key(egui::Key::Escape, Modifiers::NONE);
    h.step(Vec::new());
    assert!(h.app.tab().renaming.is_none());
    assert!(dir.join("a.txt").exists(), "the name is kept");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_sidebar_wheel_moves_by_whole_rows_unless_smooth() {
    use crate::bookmarks::{Bm, Link};
    let mut h = Harness::new();
    // The places and many bookmarks, more than the sidebar shows (without
    // the drives, which come in meanwhile and would move the rows).
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string(), "recents".to_string()];
    for _ in 0..40 {
        h.app.bm_tree_mut().push(Bm::Path(Link::new(h.dir.0.clone())));
    }
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // The rows' places in the content, scrolled to the start: the rows
    // differ in height (headers, the space between sections).
    let top0 = h.app.side_rows[0].rect.top();
    let tops: Vec<f32> = h.app.side_rows.iter().map(|r| r.rect.top() - top0).collect();
    let offset = |h: &Harness| top0 - h.app.side_rows[0].rect.top();
    let notch = |h: &mut Harness| {
        h.step(vec![Event::MouseWheel { unit: egui::MouseWheelUnit::Line, delta: Vec2::new(0.0, -1.0), modifiers: Modifiers::NONE }]);
    };
    let lines = crate::platform::wheel_scroll_lines().unwrap_or(3) as usize;
    assert!(tops.len() > 4 * lines, "rows to scroll: {}", tops.len());
    h.move_to(Pos2::new(60.0, 400.0));

    // Off: a notch moves the rows Windows is set to, at once, to a row's top.
    assert!(h.app.opts.sidebar_smooth_scroll, "smooth by default");
    h.app.opts.sidebar_smooth_scroll = false;
    notch(&mut h);
    h.step(Vec::new());
    assert!((offset(&h) - tops[lines]).abs() < 0.5, "one notch: {} vs {}", offset(&h), tops[lines]);
    notch(&mut h);
    notch(&mut h);
    h.step(Vec::new());
    assert!((offset(&h) - tops[3 * lines]).abs() < 0.5, "two more: {} vs {}", offset(&h), tops[3 * lines]);

    // On: the same notch has not got there in its first frames.
    h.app.opts.sidebar_smooth_scroll = true;
    let before = offset(&h);
    notch(&mut h);
    let mid = offset(&h);
    assert!(mid < tops[4 * lines] - 0.5, "smooth scrolling eases in: {before} -> {mid}");
    for _ in 0..90 {
        h.step(Vec::new());
    }
    assert!(offset(&h) > before, "and scrolls");
}

#[test]
fn several_paths_bookmarked_at_once_keep_their_order() {
    use crate::app::BmOp;
    use crate::bookmarks::{flatten, Bm, Place};
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_bm_order_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let files: Vec<PathBuf> = ["a.txt", "b.txt", "c.txt"].iter().map(|n| dir.join(n)).collect();
    for f in &files {
        std::fs::write(f, b"x").unwrap();
    }
    // A path given twice and one that is not there are left out.
    let given = vec![files[0].clone(), files[1].clone(), files[0].clone(), dir.join("gone.txt"), files[2].clone()];

    // At the end.
    h.app.bm_tree_mut().clear();
    h.app.bookmark_op(BmOp::AddPaths(given.clone(), None, Place::After));
    assert_eq!(flatten(h.app.bm_tree()), files);

    // Into a folder.
    h.app.bm_tree_mut().clear();
    h.app.bm_tree_mut().push(Bm::Folder { name: "F".into(), items: Vec::new(), open: false });
    h.app.bookmark_op(BmOp::AddPaths(given, Some(vec![0]), Place::Into));
    let Some(Bm::Folder { items, open, .. }) = h.app.bm_tree().first() else { panic!("the folder is gone") };
    assert!(*open);
    assert_eq!(flatten(items), files);
    h.app.bm_tree_mut().clear();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn right_opens_folders_only_in_the_tree_view() {
    use crate::settings::ViewMode;
    use egui::Key;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_treekeys_{}", std::process::id()));
    std::fs::create_dir_all(dir.join("a").join("inner")).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let folder = dir.join("a");
    h.app.panel_mut(id).unwrap().tab_mut().set_view(ViewMode::Details);
    h.app.panel_mut(id).unwrap().tab_mut().set_cursor(0);
    h.step(Vec::new());

    // Details: Right and Shift+Right leave the view and the folder as they are.
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::ArrowRight, Modifiers::SHIFT);
    let t = h.app.panel(id).unwrap().tab();
    assert_eq!(t.view, ViewMode::Details, "still the details view");
    assert!(!t.is_expanded(&folder), "not opened");

    // Tree: Right opens the folder, Left closes it.
    h.app.panel_mut(id).unwrap().tab_mut().set_view(ViewMode::Tree);
    h.step(Vec::new());
    h.app.panel_mut(id).unwrap().tab_mut().set_cursor(0);
    h.key(Key::ArrowRight, Modifiers::NONE);
    assert!(h.app.panel(id).unwrap().tab().is_expanded(&folder), "Right opens it in the tree");
    h.key(Key::ArrowLeft, Modifiers::NONE);
    assert!(!h.app.panel(id).unwrap().tab().is_expanded(&folder), "Left closes it");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn ctrl_shift_1_shows_details_on_a_japanese_keyboard() {
    use crate::settings::ViewMode;
    use egui::Key;
    let mut h = Harness::new();
    // A Japanese keyboard: Shift+1 is "!" (an egui key of its own), while
    // Shift+2 is '"' (none, so egui sends the physical 2).
    let press = |h: &mut Harness, key: Key, physical: Key| {
        let mods = Modifiers::CTRL | Modifiers::SHIFT;
        h.mods = mods;
        let ev = |pressed| Event::Key { key, physical_key: Some(physical), pressed, repeat: false, modifiers: mods };
        h.step(vec![ev(true)]);
        h.step(vec![ev(false)]);
        h.mods = Modifiers::NONE;
        h.step(Vec::new());
    };
    press(&mut h, Key::Num2, Key::Num2);
    assert_eq!(h.app.tab().view, ViewMode::Tree);
    press(&mut h, Key::Exclamationmark, Key::Num1);
    assert_eq!(h.app.tab().view, ViewMode::Details, "Ctrl+Shift+1");
}

/// A folder with `n` files in the first panel, loaded.
#[test]
fn letters_jump_to_names_and_ctrl_f_alone_goes_to_the_filter() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_jump_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for n in ["apple.txt", "apricot.txt", "banana.txt", "berry.txt", "cherry.txt"] {
        std::fs::write(dir.join(n), "x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 5);
    let name = |h: &Harness| h.app.tab().cursor().map(|c| h.app.tab().rows[c].e.name.clone());
    // A letter moves the cursor and leaves the keys with the listing.
    h.step(vec![Event::Text("b".into())]);
    h.step(Vec::new());
    assert_eq!(name(&h).as_deref(), Some("banana.txt"));
    assert!(!h.app.filter_focus);
    assert!(h.app.tab().filter.is_empty());
    // Letters typed in a row add up.
    h.step(vec![Event::Text("e".into())]);
    assert_eq!(name(&h).as_deref(), Some("berry.txt"));
    // Ctrl+F gives the filter the keys; Esc gives them back, keeping its
    // text; Esc in the listing clears it.
    h.key(egui::Key::F, Modifiers::CTRL);
    assert!(h.app.filter_focus);
    h.step(vec![Event::Text("r".into())]);
    h.step(Vec::new());
    assert_eq!(h.app.tab().filter, "r");
    // Ctrl+E takes in the subfolders while typing, and back.
    h.key(egui::Key::E, Modifiers::CTRL);
    assert!(h.app.tab().subfolders);
    assert!(h.app.filter_focus);
    assert_eq!(h.app.tab().filter, "r");
    h.key(egui::Key::E, Modifiers::CTRL);
    assert!(!h.app.tab().subfolders);
    // So does Ctrl+Shift+F (#655).
    let ctrl_shift = Modifiers { ctrl: true, shift: true, ..Default::default() };
    h.key(egui::Key::F, ctrl_shift);
    assert!(h.app.tab().subfolders);
    assert!(h.app.filter_focus);
    assert_eq!(h.app.tab().filter, "r");
    h.key(egui::Key::F, ctrl_shift);
    assert!(!h.app.tab().subfolders);
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(!h.app.filter_focus);
    assert_eq!(h.app.tab().filter, "r");
    h.step(vec![Event::Text("c".into())]);
    h.step(Vec::new());
    assert_eq!(h.app.tab().filter, "r", "letters go to the listing again");
    assert!(!h.app.filter_focus);
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(h.app.tab().filter.is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_letter_again_goes_on_to_the_next_name_with_it() {
    use crate::input::jump_target;
    let names: Vec<String> = ["apple", "apricot", "banana", "avocado"].iter().map(|s| s.to_string()).collect();
    assert_eq!(jump_target(&names, None, "a"), Some(1), "a letter alone: the next name after the cursor");
    assert_eq!(jump_target(&names, Some(1), "aa"), Some(3));
    assert_eq!(jump_target(&names, Some(3), "aaa"), Some(0), "round to the top");
    assert_eq!(jump_target(&names, Some(0), "ap"), Some(0), "the name under the cursor still matches");
    assert_eq!(jump_target(&names, Some(0), "apr"), Some(1));
    assert_eq!(jump_target(&names, Some(0), "z"), None);
    assert_eq!(jump_target(&[], None, "a"), None);
}

fn files_in_panel(h: &mut Harness, tag: &str, n: usize) -> (u64, PathBuf) {
    let dir = std::env::temp_dir().join(format!("filer_{tag}_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for k in 0..n {
        std::fs::write(dir.join(format!("f{k:02}.txt")), "x").unwrap();
    }
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, n);
    (id, dir)
}

#[test]
fn home_end_and_page_keys_take_shift_and_ctrl_as_explorer_does() {
    use egui::Key;
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "navkeys", 60);
    let tab = |h: &Harness| {
        let t = h.app.panel(id).unwrap().tab();
        (t.cursor(), t.sel.set.len())
    };
    h.app.panel_mut(id).unwrap().tab_mut().move_cursor(4, false);

    // Shift+End: from the item chosen to the last.
    h.key(Key::End, Modifiers::SHIFT);
    assert_eq!(tab(&h), (Some(59), 56), "Shift+End");
    // Ctrl+Home: the cursor alone moves.
    h.key(Key::Home, Modifiers::CTRL);
    assert_eq!(tab(&h), (Some(0), 56), "Ctrl+Home");
    // Shift+Home from a plain choice: from the first to it.
    h.app.panel_mut(id).unwrap().tab_mut().move_cursor(9, false);
    h.key(Key::Home, Modifiers::SHIFT);
    assert_eq!(tab(&h), (Some(0), 10), "Shift+Home");
    // Ctrl+End: the cursor alone moves.
    h.key(Key::End, Modifiers::CTRL);
    assert_eq!(tab(&h), (Some(59), 10), "Ctrl+End");
    // Ctrl+Shift+Home: as Shift.
    h.app.panel_mut(id).unwrap().tab_mut().move_cursor(4, false);
    h.key(Key::Home, Modifiers::CTRL | Modifiers::SHIFT);
    assert_eq!(tab(&h), (Some(0), 5), "Ctrl+Shift+Home");
    // Shift+PageDown: a page further, all between chosen.
    h.app.panel_mut(id).unwrap().tab_mut().move_cursor(0, false);
    let page = h.app.panel(id).unwrap().page_rows;
    h.key(Key::PageDown, Modifiers::SHIFT);
    assert_eq!(tab(&h), (Some(page), page + 1), "Shift+PageDown");
    h.key(Key::PageUp, Modifiers::SHIFT);
    assert_eq!(tab(&h), (Some(0), 1), "Shift+PageUp");
    // Ctrl+PageDown is still the next tab, not a move in the listing.
    h.app.exec(Cmd::NewTab);
    h.app.exec(Cmd::SelectTab(1));
    h.step(Vec::new());
    h.key(Key::PageDown, Modifiers::CTRL);
    assert_eq!(h.app.panel(id).unwrap().active, 1, "Ctrl+PageDown");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_sidebar_keeps_shift_and_ctrl_arrows() {
    use egui::Key;
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "sidemods", 5);
    // The places only, once settled: the drives above them come in
    // meanwhile, moving the rows between a key and the next.
    h.app.state.sidebar.hidden_sections = h.app.state.sidebar.sections().into_iter().filter(|s| *s != "places").map(str::to_string).collect();
    h.settle_sidebar();
    h.app.panel_mut(id).unwrap().tab_mut().move_cursor(2, false);
    h.key(Key::Tab, Modifiers::NONE);
    assert!(h.app.side_focus);
    h.key(Key::Home, Modifiers::NONE);
    let rows = |h: &Harness| h.app.side_rows.iter().position(|r| Some(&r.key) == h.app.side_cursor.as_ref());
    for m in [Modifiers::SHIFT, Modifiers::CTRL, Modifiers::CTRL | Modifiers::SHIFT] {
        let before = rows(&h).unwrap();
        h.key(Key::ArrowDown, m);
        assert_eq!(rows(&h), Some(before + 1), "{m:?}+Down moves in the sidebar");
    }
    h.key(Key::End, Modifiers::SHIFT);
    assert_eq!(rows(&h), Some(h.app.side_rows.len() - 1), "Shift+End");
    h.key(Key::Home, Modifiers::NONE);
    h.key(Key::PageDown, Modifiers::NONE);
    assert!(rows(&h).unwrap() > 1, "PageDown moves a page");
    let t = h.app.panel(id).unwrap().tab();
    assert_eq!((t.cursor(), t.sel.set.len()), (Some(2), 1), "the listing did not move");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn with_the_whole_row_option_any_column_chooses_the_item() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_pickrow_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    for name in ["a", "b"] {
        std::fs::create_dir_all(dir.join(name)).unwrap();
    }
    h.app.opts.click_select = crate::settings::ClickSelect::Row;
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let y = |k: f32| top + row_h * (k + 0.5);
    let other_x = r.right() - 40.0;
    let wait = |h: &mut Harness| {
        for _ in 0..60 {
            h.step(Vec::new());
        }
    };
    // Another column chooses the item of its row.
    h.click(Pos2::new(other_x, y(1.0)));
    wait(&mut h);
    assert_eq!(h.app.tab().targets(), vec![dir.join("b")], "chosen from another column");
    // A double click there opens it (the parent is below the rows).
    h.move_to(Pos2::new(other_x, y(0.0)));
    h.button(true);
    h.button(false);
    h.button(true);
    h.button(false);
    wait(&mut h);
    assert_eq!(h.app.panel(id).unwrap().tab().path, dir.join("a"), "opened");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_rubber_band_chooses_where_a_click_would() {
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "bandrange", 5);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let y = |k: f32| top + row_h * k;
    let other_x = r.right() - 40.0;
    let name_x = r.left() + 120.0;
    let chosen = |h: &Harness| h.app.panel(id).unwrap().tab().sel.set.len();

    // The name column alone: a band over the other columns chooses nothing...
    assert_eq!(h.app.opts.click_select, crate::settings::ClickSelect::Name);
    h.drag(Pos2::new(other_x, y(0.3)), Pos2::new(other_x - 60.0, y(2.5)));
    assert_eq!(chosen(&h), 0, "nothing under the other columns");
    // ...and one reaching the name column chooses the rows it crosses.
    h.drag(Pos2::new(other_x, y(0.3)), Pos2::new(name_x, y(2.5)));
    assert_eq!(chosen(&h), 3, "the rows crossed in the name column");

    // The whole row: the other columns choose too (from below the rows).
    h.app.opts.click_select = crate::settings::ClickSelect::Row;
    h.click(Pos2::new(other_x, y(7.0)));
    assert_eq!(chosen(&h), 0);
    h.drag(Pos2::new(other_x, y(7.0)), Pos2::new(other_x - 60.0, y(3.5)));
    assert_eq!(chosen(&h), 2, "rows 4 and 5 from another column");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn shift_goes_on_from_the_rubber_band_as_in_explorer() {
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "bandanchor", 10);
    let r = h.app.panel_rect(id);
    let top = r.top() + crate::app::TITLE_H + crate::app::TOOLBAR_H + crate::app::HEADER_H;
    let row_h = h.app.row_h(16.0);
    let y = |k: f32| top + row_h * k;
    let name_x = r.left() + 120.0;
    h.click(Pos2::new(name_x, y(5.5)));
    assert_eq!(h.app.panel(id).unwrap().tab().cursor(), Some(5), "the row clicked");
    h.drag(Pos2::new(r.right() - 40.0, y(0.3)), Pos2::new(name_x, y(2.5)));
    assert_eq!(h.app.panel(id).unwrap().tab().cursor(), Some(2));
    // From the last row the band chose, not the row clicked before.
    h.key(egui::Key::ArrowDown, Modifiers::SHIFT);
    let mut names: Vec<String> = h.app.panel(id).unwrap().tab().sel.set.iter().map(|p| p.file_name().unwrap().to_string_lossy().into_owned()).collect();
    names.sort();
    assert_eq!(names, ["f02.txt", "f03.txt"]);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn escape_while_renaming_keeps_the_old_name() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_rename_esc_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("file.txt"), b"x").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    let tab = h.app.panel_mut(id).unwrap().tab_mut();
    tab.set_cursor(0);
    tab.sel.set.insert(dir.join("file.txt"));
    tab.start_rename();
    assert!(h.app.tab().renaming.is_some(), "renaming starts");
    for n in 0..3 {
        h.step(Vec::new());
        assert!(h.app.tab().renaming.is_some(), "still renaming after frame {n}");
    }
    h.step(vec![Event::Text("a".into())]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.as_str()), Some("a.txt"), "typed over the name");
    h.key(egui::Key::Escape, Modifiers::NONE);
    for _ in 0..5 {
        h.step(Vec::new());
    }
    assert!(h.app.tab().renaming.is_none(), "renaming ends");
    assert!(dir.join("file.txt").exists() && !dir.join("a.txt").exists(), "the old name stays");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn keys_in_one_window_leave_a_rename_in_another() {
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let dir = std::env::temp_dir().join(format!("filer_rename_other_window_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"x").unwrap();
    std::fs::write(dir.join("b.txt"), b"x").unwrap();
    let here = h.app.active_panel;
    h.app.panel_mut(here).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(here, 2);
    h.app.new_window(crate::tab::Tab::new(&ctx, dir.clone(), crate::settings::ViewMode::Details), crate::wins::Place::at([40, 40]));
    let other = h.app.panels.last().unwrap().id;
    h.wait_listed(other, 2);
    // A rename in the other window, its field not yet given the focus (the
    // test draws only this window).
    let t = h.app.panel_mut(other).unwrap().tab_mut();
    t.set_cursor(0);
    t.sel.set.insert(dir.join("a.txt"));
    t.start_rename();
    assert!(t.renaming.as_ref().is_some_and(|r| r.focus.pending()));
    // The keys of this window act on its listing.
    h.app.tab_mut().set_cursor(0);
    h.key(egui::Key::ArrowDown, Modifiers::NONE);
    assert_eq!(h.app.tab().cursor(), Some(1), "the arrow moves this window's cursor");
    // Escape clears this window's filter, the other window's rename goes on.
    h.app.tab_mut().set_filter("a".into());
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(h.app.tab().filter.is_empty(), "Escape clears the filter here");
    assert!(h.app.panel(other).unwrap().tab().renaming.is_some(), "the rename in the other window goes on");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_new_item_whose_name_is_cancelled_stays() {
    let mut h = Harness::new();
    crate::i18n::init(None);
    let dir = std::env::temp_dir().join(format!("filer_new_esc_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    let until_renaming = |h: &mut Harness| {
        for _ in 0..100 {
            h.step(Vec::new());
            if h.app.tab().renaming.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        h.app.tab().renaming.as_ref().expect("renaming starts").path.clone()
    };
    let settle = |h: &mut Harness| {
        for _ in 0..5 {
            h.step(Vec::new());
        }
    };
    // New folder, then Escape: it stays with the name it was made with.
    h.app.exec(Cmd::NewFolder);
    let made = until_renaming(&mut h);
    assert!(made.is_dir());
    h.key(egui::Key::Escape, Modifiers::NONE);
    settle(&mut h);
    assert!(h.app.tab().renaming.is_none(), "renaming ends");
    assert!(made.is_dir(), "the new folder stays");
    // New folder, then Enter with its name: it stays.
    h.app.exec(Cmd::NewFolder);
    let made = until_renaming(&mut h);
    h.key(egui::Key::Enter, Modifiers::NONE);
    settle(&mut h);
    assert!(h.app.tab().renaming.is_none(), "renaming ends");
    assert!(made.is_dir(), "the new folder stays");
    // A file the shell's New menu makes is named next; Escape keeps it.
    h.app.watch_new_file(id, dir.clone(), ".txt");
    std::fs::write(dir.join("New Text Document.txt"), b"").unwrap();
    let made = until_renaming(&mut h);
    assert_eq!(made, dir.join("New Text Document.txt"));
    h.key(egui::Key::Escape, Modifiers::NONE);
    settle(&mut h);
    assert!(made.is_file(), "the new file stays");
    // In a folder on a share that does not answer: looked for off the UI
    // thread (#474), the names there before taken from the listing.
    h.wait_listed(id, 3);
    let held = Held::new(&[&dir]);
    without_waiting(&mut h, "a new file looked for", |h| h.app.watch_new_file(id, dir.clone(), ".txt"));
    std::fs::write(dir.join("New Text Document (2).txt"), b"").unwrap();
    let made = until_renaming(&mut h);
    assert!(held.released());
    assert_eq!(made, dir.join("New Text Document (2).txt"));
    h.key(egui::Key::Escape, Modifiers::NONE);
    settle(&mut h);
    // There, before its listing is read: the names there before are read
    // off the UI thread first, so a file already there is not taken as new.
    let fresh = dir.join("fresh");
    std::fs::create_dir_all(&fresh).unwrap();
    std::fs::write(fresh.join("old.txt"), b"").unwrap();
    h.app.panel_mut(id).unwrap().tab_mut().navigate(fresh.clone());
    assert!(h.app.panel(id).unwrap().tab().is_loading(), "not read yet");
    let held = Held::new(&[&fresh]);
    without_waiting(&mut h, "a new file looked for before the listing", |h| h.app.watch_new_file(id, fresh.clone(), ".txt"));
    assert!(step_for(&mut h, 5.0, |_| held.released()));
    std::thread::sleep(std::time::Duration::from_millis(300));
    std::fs::write(fresh.join("New Text Document.txt"), b"").unwrap();
    let made = until_renaming(&mut h);
    assert_eq!(made, fresh.join("New Text Document.txt"), "not the file already there");
    h.key(egui::Key::Escape, Modifiers::NONE);
    settle(&mut h);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A name Windows keeps for a device (`CON`, `nul.txt`, see
/// `fsutil::validate_name`) is refused as Explorer refuses it: the reason
/// told, nothing renamed (#597). A rename, and a new folder named. An item
/// already so named (made otherwise, with `\\?\`) is still listed and
/// renamed to another name, or its case changed; to another name kept for
/// a device it is not.
#[test]
fn a_name_kept_for_a_device_is_refused_and_an_item_so_named_is_renamed_still() {
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_device_name_{}", std::process::id()));
    let at = |name: &str| crate::fsutil::verbatim(&dir.join(name)).into_owned();
    let _ = std::fs::remove_dir_all(at(""));
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("a.txt"), b"a").unwrap();
    std::fs::create_dir(at("CON")).unwrap();
    std::fs::write(at("nul"), b"n").unwrap();
    std::fs::write(at("lpt1.txt"), b"l").unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 4);
    let names = || {
        let mut n: Vec<String> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        n.sort();
        n
    };
    let there = |name: &str| std::fs::symlink_metadata(at(name)).is_ok();
    let refused = crate::i18n::tr("error.name_reserved");
    let told = |h: &Harness| h.app.overlay.toast.as_ref().map(|t| t.0.clone());
    let renamed = |h: &mut Harness, from: &str, to: &str| {
        h.app.overlay.toast = None;
        h.app.acts.push(crate::app::Act::Rename(id, dir.join(from), to.into()));
    };
    let before = names();
    for name in ["nul.txt", "CON", " Com1 ", "LPT\u{b9}.tar.gz", "conin$", "aux .txt"] {
        renamed(&mut h, "a.txt", name);
        assert!(step_for(&mut h, 3.0, |h| told(h).is_some()), "{name:?}: told");
        assert_eq!(told(&h), Some(refused.clone()), "{name:?}: refused");
        assert_eq!(names(), before, "{name:?}: nothing renamed");
    }
    // Names only like them are names as any other.
    for (from, to) in [("a.txt", "CONSOLE.txt"), ("CONSOLE.txt", "COM10"), ("COM10", "NULL.txt")] {
        renamed(&mut h, from, to);
        assert!(step_for(&mut h, 5.0, |_| there(to) && !there(from)), "{from:?} renamed to {to:?}");
        assert!(told(&h).is_none(), "{to:?}: nothing told");
    }
    // An item already so named: renamed to another name, or its case
    // changed; not to another name kept for a device.
    renamed(&mut h, "lpt1.txt", "LPT2.txt");
    assert!(step_for(&mut h, 3.0, |h| told(h).is_some()));
    assert_eq!(told(&h), Some(refused.clone()), "to another name kept for a device: refused");
    assert!(there("lpt1.txt") && !there("LPT2.txt"));
    renamed(&mut h, "lpt1.txt", "LPT1.txt");
    assert!(step_for(&mut h, 5.0, |_| names().contains(&"LPT1.txt".to_string())), "its case changed");
    assert!(told(&h).is_none());
    for (from, to) in [("CON", "console"), ("nul", "nul file.txt")] {
        renamed(&mut h, from, to);
        assert!(step_for(&mut h, 5.0, |_| there(to) && !there(from)), "{from:?} renamed to {to:?}");
        assert!(told(&h).is_none(), "{from:?}: nothing told");
    }
    // A new folder named so: refused, it stays as it was made.
    h.wait_listed(id, 4);
    h.app.exec(Cmd::NewFolder);
    assert!(step_for(&mut h, 3.0, |h| h.app.tab().renaming.is_some()), "renaming starts");
    let made = h.app.tab().renaming.as_ref().unwrap().path.clone();
    for _ in 0..3 {
        h.step(Vec::new());
    }
    h.step(vec![Event::Text("prn".into())]);
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.text.as_str()), Some("prn"), "typed over the name");
    h.app.overlay.toast = None;
    h.key(egui::Key::Enter, Modifiers::NONE);
    assert!(step_for(&mut h, 3.0, |h| told(h).is_some()), "told");
    assert_eq!(told(&h), Some(refused.clone()));
    assert!(made.is_dir() && !there("prn"), "the new folder stays as it was made");
    let _ = std::fs::remove_dir_all(at(""));
}

/// The file the shell's New menu makes is looked for with the end of the
/// process held off: a folder on Google Drive's drive read as the process
/// ends would leave it behind for good (#548).
#[test]
fn a_new_file_is_looked_for_with_the_end_of_the_process_held_off() {
    use crate::platform::{asks_held, hold_asks, release_asks};
    let mut h = Harness::new();
    crate::i18n::init(None);
    let dir = std::env::temp_dir().join(format!("filer_new_held_off_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    // The panel shows another folder: only the looking reads this one (a
    // tab watching it would read it too).
    let id = h.app.panels[0].id;
    assert_ne!(h.app.panel(id).unwrap().tab().path, dir);
    // Looked for every 100 ms on a thread of its own: each read held.
    h.app.watch_new_file(id, dir.clone(), ".txt");
    hold_asks(&dir);
    let start = std::time::Instant::now();
    while asks_held(&dir) == 0 && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    let held = asks_held(&dir) > 0;
    release_asks(&dir);
    // Found: the looking ends.
    std::fs::write(dir.join("New Text Document.txt"), b"").unwrap();
    step_for(&mut h, 1.0, |_| false);
    assert!(held, "looked for without holding the end off");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn space_shows_the_inspector_on_the_right_and_shift_space_below() {
    use egui::Key;
    let mut h = Harness::new();
    let below = |h: &Harness| h.app.active().inspector.as_ref().map(|i| i.below);
    h.key(Key::Space, Modifiers::NONE);
    assert_eq!(below(&h), Some(false), "Space: on the right");
    h.key(Key::Space, Modifiers::SHIFT);
    assert_eq!(below(&h), Some(true), "Shift+Space: moved below");
    h.key(Key::Space, Modifiers::NONE);
    assert_eq!(below(&h), Some(false), "Space while below: moved to the right");
    h.key(Key::Space, Modifiers::NONE);
    assert_eq!(below(&h), None, "Space while on the right: closed");
    h.key(Key::Space, Modifiers::SHIFT);
    assert_eq!(below(&h), Some(true), "Shift+Space: below");
    h.key(Key::Space, Modifiers::SHIFT);
    assert_eq!(below(&h), None, "Shift+Space while below: closed");
}

#[test]
fn the_panel_menu_only_shows_or_hides_the_inspector() {
    use egui::Key;
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    let below = |h: &Harness| h.app.active().inspector.as_ref().map(|i| i.below);
    let choose = |h: &mut Harness| {
        h.app.overlay.popup = Some(crate::app::Popup::PanelMenu { panel: id, pos: Pos2::new(200.0, 60.0), sel: 6 });
        h.step(Vec::new());
        h.key(Key::Enter, Modifiers::NONE);
        h.step(Vec::new());
        assert!(h.app.overlay.popup.is_none(), "the menu closes");
    };
    choose(&mut h);
    assert_eq!(below(&h), Some(false), "opened on the right the first time");
    choose(&mut h);
    assert_eq!(below(&h), None, "closed");
    h.key(Key::Space, Modifiers::SHIFT);
    assert_eq!(below(&h), Some(true), "Shift+Space: below");
    choose(&mut h);
    assert_eq!(below(&h), None, "closed from below, not moved to the right");
    choose(&mut h);
    assert_eq!(below(&h), Some(true), "opened below again, where it was");
}

#[test]
fn space_chooses_the_item_of_a_menu_as_enter_does() {
    use egui::Key;
    let mut h = Harness::new();
    let id = h.app.panels[0].id;
    h.app.overlay.popup = Some(crate::app::Popup::PanelMenu { panel: id, pos: Pos2::new(200.0, 60.0), sel: 6 });
    h.step(Vec::new());
    h.key(Key::Space, Modifiers::NONE);
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none(), "the menu closes");
    assert_eq!(h.app.active().inspector.as_ref().map(|i| i.below), Some(false), "the inspector item was chosen");
}

#[test]
fn space_on_a_channel_toggles_it_and_keeps_the_menu_open() {
    use crate::app::Popup;
    use egui::Key;
    let mut h = Harness::new();
    let dir = std::env::temp_dir().join(format!("filer_insp_channels_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 40])).save(dir.join("a.png")).unwrap();
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 1);
    h.app.tab_mut().move_cursor(0, false);
    h.app.exec(Cmd::ToggleInspector);
    let start = std::time::Instant::now();
    while h.app.active().inspector.as_ref().and_then(|i| i.channels()).is_none() && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
        h.step(Vec::new());
    }
    let shown = |h: &Harness| h.app.active().inspector.as_ref().and_then(|i| i.channels()).map(|(_, s)| s);
    assert_eq!(shown(&h), Some([true; 4]), "the image is shown with all its channels");
    // The item of R (after the item of all channels and the separator).
    h.app.overlay.popup = Some(Popup::InspectorImage { panel: id, anchor: Pos2::new(300.0, 600.0), sel: 2, drawn: false });
    h.step(Vec::new());
    h.key(Key::Space, Modifiers::NONE);
    h.step(Vec::new());
    assert!(matches!(h.app.overlay.popup, Some(Popup::InspectorImage { sel: 2, .. })), "the menu stays open");
    assert_eq!(shown(&h), Some([false, true, true, true]), "R is turned off");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_inspector_keeps_how_it_shows_images_when_closed() {
    let mut h = Harness::new();
    h.app.exec(Cmd::ToggleInspector);
    h.step(Vec::new());
    let i = h.app.active_mut().inspector.as_mut().unwrap();
    i.nearest = true;
    i.outline = true;
    h.app.exec(Cmd::ToggleInspector);
    h.step(Vec::new());
    assert!(h.app.active().inspector.is_none());
    h.app.exec(Cmd::ToggleInspectorLayout);
    h.step(Vec::new());
    let i = h.app.active().inspector.as_ref().unwrap();
    assert!(i.nearest && i.outline, "the filter and the outline stay as they were");
    assert!(i.below);
}

#[test]
fn a_click_outside_the_filter_box_leaves_it_and_keeps_its_text() {
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "filter_leave", 3);
    h.app.opts.char_key_action = crate::settings::CharKeyAction::TypeInFilter;
    h.step(vec![Event::Text("f".into())]);
    h.step(Vec::new());
    assert!(h.app.filter_focus, "typing goes to the filter");
    let r = h.app.panel_rect(id);
    h.click(r.center());
    assert!(!h.app.filter_focus, "a click on the listing leaves the filter");
    assert_eq!(h.app.tab().filter, "f");
    h.key(egui::Key::Space, Modifiers::NONE);
    assert!(h.app.active().inspector.is_some(), "Space reaches the listing");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The filter box looks as it did while it filters or is typed in, and is
/// faint otherwise (#654): its fill and its magnifier.
#[test]
fn the_filter_box_is_faint_unless_it_filters_or_is_typed_in() {
    use crate::ui_panel::filter_look;
    let mut h = Harness::new();
    let (id, dir) = files_in_panel(&mut h, "filter_look", 3);
    // The magnifier lowest in the window (the panel's, not the sidebar's),
    // its color, and the fill of the box it is in.
    let seen = |h: &Harness| -> (egui::Color32, egui::Color32) {
        fn all(s: &egui::Shape, rects: &mut Vec<egui::epaint::RectShape>, texts: &mut Vec<egui::epaint::TextShape>) {
            match s {
                egui::Shape::Rect(r) => rects.push(r.clone()),
                egui::Shape::Text(t) => texts.push(t.clone()),
                egui::Shape::Vec(v) => v.iter().for_each(|s| all(s, rects, texts)),
                _ => {}
            }
        }
        let (mut rects, mut texts) = (Vec::new(), Vec::new());
        h.shapes.iter().for_each(|c| all(&c.shape, &mut rects, &mut texts));
        let glass = texts
            .iter()
            .filter(|t| t.galley.text() == crate::theme::glyph::SEARCH.to_string())
            .max_by(|a, b| a.pos.y.total_cmp(&b.pos.y))
            .expect("the magnifier");
        let at = glass.visual_bounding_rect().center();
        let fill = rects.iter().rev().find(|r| r.rect.contains(at) && r.fill != h.app.pal.bg).expect("the box").fill;
        (fill, glass.fallback_color)
    };
    let pal = h.app.pal;
    let look = |lit: bool| {
        let l = filter_look(&pal, lit);
        (l.fill, l.dim)
    };
    assert_ne!(look(true), look(false));
    h.step(Vec::new());
    assert_eq!(seen(&h), look(false), "faint, not filtering");
    // Typed in: as it was, before anything is typed.
    h.key(egui::Key::F, Modifiers::CTRL);
    h.step(Vec::new());
    assert!(h.app.filter_focus);
    assert_eq!(seen(&h), look(true), "typed in");
    h.step(vec![Event::Text("a".into())]);
    h.step(Vec::new());
    assert_eq!(h.app.tab().filter, "a");
    // Left with its text: still filtering.
    h.click(h.app.panel_rect(id).center());
    h.step(Vec::new());
    assert!(!h.app.filter_focus);
    assert_eq!(seen(&h), look(true), "filtering");
    // Cleared: faint again.
    h.app.panel_mut(id).unwrap().tab_mut().set_filter(String::new());
    h.step(Vec::new());
    assert_eq!(seen(&h), look(false), "faint again");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_main_window_left_without_tabs_gets_one_before_anything_uses_it() {
    let mut h = Harness::new();
    // Its last tab went to another window (the drop is taken in that
    // window's frame, after the main one's).
    h.app.panels[0].tabs.clear();
    h.app.wins.main_empty = true;
    h.step(Vec::new());
    assert_eq!(h.app.panels[0].tabs.len(), 1);
    assert_eq!(h.app.panels[0].tabs[0].path, h.home.path(), "the home folder (this test's)");
    h.step(Vec::new());
}

#[test]
fn dialogs_of_a_window_that_closes_move_to_the_main_one() {
    use crate::app::{Confirm, GdrivePrompt, Popup};
    use egui::ViewportId;
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    // A window closing, then the main one closing (it takes over the other).
    for main_closes in [false, true] {
        let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
        let vid = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
        h.step(Vec::new());
        // A context menu shown there, and another still being built for it
        // (tokens the shell never gave out: closing them does nothing).
        let menu = Popup::Context { st: Default::default(), token: 1_000_001, items: Vec::new(), stack: Vec::new(), paths: Vec::new(), anchor: Pos2::ZERO, icons: Default::default() };
        let _ = h.app.overlay.open_popup(menu, vid);
        h.app.pending_menu = Some((1_000_002, Pos2::ZERO, Vec::new(), std::time::Instant::now(), vid));
        h.app.wins.last_focused = vid;
        h.app.overlay.open_confirm(Confirm { paths: vec![PathBuf::from("x")], permanent: false, bookmark: None, not_trashed: None }, vid);
        h.app.overlay.gdrive_prompt = Some((GdrivePrompt::NotInstalled, vid));
        h.app.overlay.close_prompt = Some(vid);
        h.app.close_window(&ctx, if main_closes { ViewportId::ROOT } else { vid }, false);
        assert_eq!(h.app.wins.list.len(), 1);
        assert!(h.app.overlay.popup.is_none(), "its popup closes");
        assert!(h.app.pending_menu.is_none(), "a menu built for it is not shown");
        assert_eq!(h.app.wins.last_focused, ViewportId::ROOT, "what comes from the background goes to the main window");
        assert_eq!(h.app.overlay.confirm_vid, Some(ViewportId::ROOT));
        assert_eq!(h.app.overlay.gdrive_prompt.as_ref().map(|(_, v)| *v), Some(ViewportId::ROOT));
        assert!(h.app.overlay.close_prompt.is_none(), "nothing left to ask about closing it");
        // Shown in the main window, they take its keys, and go.
        h.key(egui::Key::Escape, Modifiers::NONE);
        assert!(h.app.overlay.confirm.is_none(), "the confirmation answered");
        h.key(egui::Key::Escape, Modifiers::NONE);
        assert!(h.app.overlay.gdrive_prompt.is_none(), "the Google Drive question answered");
        assert!(!h.app.dialog_open(), "the keys reach the listing again");
    }
}

/// A context menu is as wide as its items need, the submenus open with
/// them, and no wider than the window: none cut short (#653). Not narrowed
/// again while open, nor ever narrower than it was (250).
#[test]
fn a_context_menu_is_as_wide_as_its_items() {
    use crate::app::Popup;
    use crate::shell::MenuItem;
    let mut h = Harness::new();
    let item = |text: &str, submenu: Vec<MenuItem>| MenuItem { id: 1, text: text.into(), enabled: true, separator: false, verb: String::new(), submenu, icon: None };
    let long = "An item of a submenu named at such length that it is cut in 250";
    let longer = "An item named at such length that no window here is wide enough for it, however it is laid out, and so on and on";
    let items = vec![item("Open", Vec::new()), item("Send to", vec![item("Short", Vec::new()), item(long, Vec::new())]), item("Copy", Vec::new())];
    let shown = |h: &mut Harness, items: Vec<MenuItem>, anchor: Pos2| {
        h.app.overlay.popup = None;
        let menu = Popup::Context { st: Default::default(), token: 1_000_003, items, stack: Vec::new(), paths: Vec::new(), anchor, icons: Default::default() };
        let _ = h.app.overlay.open_popup(menu, egui::ViewportId::ROOT);
        h.step(Vec::new());
        h.step(Vec::new());
    };
    let area = |h: &Harness| h.ctx.memory(|m| m.area_rect(egui::Id::new(("palette", "context")))).expect("the menu");
    let stack = |h: &mut Harness, open: bool| {
        if let Some(Popup::Context { stack, .. }) = &mut h.app.overlay.popup {
            stack.clear();
            if open {
                stack.push(vec![1]);
            }
        }
        h.step(Vec::new());
        h.step(Vec::new());
    };
    let text_w = |h: &Harness, s: &str| h.ctx.fonts(|f| f.layout_no_wrap(s.to_string(), egui::FontId::proportional(12.0), egui::Color32::WHITE).size().x);
    shown(&mut h, items.clone(), Pos2::new(200.0, 120.0));
    let short = area(&h).width();
    assert!((250.0..=254.0).contains(&short), "short items: as wide as before ({short})");
    // The submenu opened: wide enough for its long item, indented one step.
    stack(&mut h, true);
    let opened = area(&h).width();
    let need = 6.0 + 8.0 + 24.0 + 22.0 + text_w(&h, long) + 8.0 + 8.0 + 6.0;
    assert!(opened >= need, "the long item is not cut ({opened} < {need})");
    assert!(opened < need + 40.0, "no wider than it needs ({opened})");
    // Closed again: not narrowed while the menu is open.
    stack(&mut h, false);
    assert_eq!(area(&h).width(), opened, "not narrowed while open");
    // Too long for any window: as wide as the window, inside it.
    let screen = h.ctx.screen_rect();
    shown(&mut h, vec![item(longer, Vec::new()), item(&longer.repeat(3), Vec::new())], Pos2::new(200.0, 120.0));
    let r = area(&h);
    assert!(r.width() <= screen.width() && r.left() >= screen.left() && r.right() <= screen.right(), "within the window: {r:?} in {screen:?}");
    assert!(r.width() > screen.width() - 40.0, "as wide as the window allows ({r:?})");
    // Opened at the window's right edge: moved left to stay inside it.
    shown(&mut h, items, Pos2::new(screen.right() - 10.0, 120.0));
    stack(&mut h, true);
    let r = area(&h);
    assert!(r.right() <= screen.right() && r.width() >= need, "inside the window, wide enough: {r:?} in {screen:?}");
}

#[test]
fn a_context_menu_replaced_from_another_window_is_released() {
    use crate::app::Popup;
    use crate::shell_menu::{Reply, Target};
    use egui::ViewportId;
    use std::time::{Duration, Instant};
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let other = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let dir = std::env::temp_dir().join(format!("filer_menu_replaced_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "x").unwrap();
    // Two menus of the shell, built (not stepped meanwhile: a frame would
    // take the replies).
    let first = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    let second = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    let start = Instant::now();
    let mut ready = Vec::new();
    while ready.len() < 2 {
        assert!(start.elapsed() < Duration::from_secs(30), "no menus within 30 s");
        for r in h.app.menus.poll() {
            match r {
                Reply::Ready { token, .. } => ready.push(token),
                Reply::Failed { error, .. } => panic!("{error}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let menu = |token| Popup::Context { st: Default::default(), token, items: Vec::new(), stack: Vec::new(), paths: Vec::new(), anchor: Pos2::ZERO, icons: Default::default() };
    // The first shown in the main window, the second (right-clicked in the
    // other window) replaces it.
    h.app.wins.last_focused = ViewportId::ROOT;
    h.app.open_popup(menu(first));
    h.app.wins.last_focused = other;
    h.app.open_popup(menu(second));
    assert_eq!(h.app.overlay.popup_vid, Some(other));
    // A command of each (no item has this id) fails while the menu is held;
    // the one replaced is released, so nothing runs.
    h.app.menus.invoke(first, 0, 0x7FF0);
    h.app.menus.invoke(second, 0, 0x7FF0);
    let start = Instant::now();
    let mut failed = Vec::new();
    let mut settled = None;
    while settled.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(500)) {
        assert!(start.elapsed() < Duration::from_secs(30), "no answer within 30 s");
        for r in h.app.menus.poll() {
            if let Reply::Failed { token, .. } = r {
                failed.push(token);
                if token == second {
                    settled = Some(Instant::now());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    h.app.overlay.popup = None;
    h.app.menus.close(second);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(failed, vec![second], "the menu replaced is released");
}

#[test]
fn a_context_menu_built_for_a_window_left_meanwhile_is_not_shown() {
    use crate::app::{BmOp, Popup};
    use crate::bookmarks::{Bm, Link};
    use crate::shell_menu::Target;
    use egui::ViewportId;
    use std::time::{Duration, Instant};
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let other = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let dir = std::env::temp_dir().join(format!("filer_menu_left_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "x").unwrap();
    // Right-clicked in the other window; while the menu is built, a
    // bookmark is edited in the main one (in front).
    h.app.bm_tree_mut().insert(0, Bm::Path(Link::new(h.dir.0.clone())));
    h.app.bookmark_op(BmOp::Edit(vec![0]));
    h.step(Vec::new());
    let Some(Popup::BookmarkEdit { edit, .. }) = &mut h.app.overlay.popup else { panic!("the bookmark is edited") };
    edit.name = "typed".into();
    let token = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    h.app.pending_menu = Some((token, Pos2::ZERO, vec![file.clone()], Instant::now(), other));
    let start = Instant::now();
    while h.app.pending_menu.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30), "no menu within 30 s");
        h.step(Vec::new());
        std::thread::sleep(Duration::from_millis(20));
    }
    let Some(Popup::BookmarkEdit { edit, .. }) = &h.app.overlay.popup else { panic!("the editor stays") };
    assert_eq!(edit.name, "typed");
    assert_eq!(h.app.overlay.popup_vid, Some(ViewportId::ROOT));
    // Right-clicked in the window in front: shown there.
    h.app.overlay.popup = None;
    h.step(Vec::new());
    let token = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    h.app.pending_menu = Some((token, Pos2::ZERO, vec![file.clone()], Instant::now(), ViewportId::ROOT));
    let start = Instant::now();
    while h.app.pending_menu.is_some() {
        assert!(start.elapsed() < Duration::from_secs(30), "no menu within 30 s");
        h.step(Vec::new());
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(matches!(h.app.overlay.popup, Some(Popup::Context { .. })), "shown in the window right-clicked");
    assert_eq!(h.app.overlay.popup_vid, Some(ViewportId::ROOT));
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.popup.is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// Without the pointer over the panel (the menu key), the shell's menu
/// opens near the panel's top left, below its own strip: in a panel below
/// another too, and with a strip taller with a larger font (#544).
#[test]
fn the_menu_key_opens_the_context_menu_below_the_panels_own_strip() {
    use crate::tab::TabZone;
    let mut h = Harness::new();
    h.app.exec(Cmd::NewTab);
    h.step(Vec::new());
    let first = h.app.panels[0].id;
    let (from, to) = (h.tab_center(first, 0), h.guide(first, TabZone::Bottom));
    h.drag(from, to);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (upper, lower) = (ids[0], ids[1]);
    // Both in a folder (the menu of This PC's background is none).
    let dir = h.dir.0.clone();
    for id in ids {
        h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
        h.wait_listed(id, 0);
    }
    for size in [10, 20] {
        h.app.opts.font_size = size as f32;
        for _ in 0..3 {
            h.step(Vec::new());
        }
        for (name, id, other) in [("upper", upper, lower), ("lower", lower, upper)] {
            let (r, o) = (h.app.panel_rect(id), h.app.panel_rect(other));
            h.move_to(o.center());
            h.app.open_context_menu(id, true);
            let (token, anchor, ..) = h.app.pending_menu.take().expect("the menu asked for");
            h.app.menus.close(token);
            assert_eq!(anchor, Pos2::new(r.left() + 160.0, r.top() + h.app.title_h()), "{size} pt, the {name} panel {r:?}");
        }
    }
}

/// A frame of the main window with it not in front (another app, a window
/// of the shell).
fn step_behind(h: &mut Harness) {
    h.time += 1.0 / 60.0;
    let raw = RawInput { screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(1100.0, 680.0))), time: Some(h.time), focused: false, ..Default::default() };
    let app = &mut h.app;
    let _ = h.ctx.run(raw, |ctx| app.frame(ctx));
}

#[test]
fn a_popup_closes_once_its_window_is_not_in_front() {
    use crate::app::Popup;
    use crate::shell_menu::{Reply, Target};
    use egui::ViewportId;
    use std::time::{Duration, Instant};
    let mut h = Harness::new();
    let ctx = h.ctx.clone();
    let recents = || Popup::Recents { pos: Pos2::new(100.0, 100.0), sel: 0 };
    // Another app (or a window of the shell) in front: the menu closes.
    h.app.wins.last_focused = ViewportId::ROOT;
    h.app.open_popup(recents());
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_some(), "in front: it stays");
    step_behind(&mut h);
    assert!(h.app.overlay.popup.is_none(), "behind: it closes");
    // Another window of FileR in front: the menu of this one closes, and the
    // keys reach the window in front.
    let tab = crate::tab::Tab::new(&ctx, h.dir.0.clone(), crate::settings::ViewMode::Details);
    let other = h.app.new_window(tab, crate::wins::Place::at([40, 40]));
    h.step(Vec::new());
    let _ = h.app.overlay.open_popup(recents(), other);
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none(), "another window in front: it closes");
    assert!(!h.app.dialog_open(), "the keys reach the window in front");
    // A context menu closed so is released: of two menus of the shell, a
    // command of the one closed does not run (it fails, held, as no item
    // has this id).
    let dir = std::env::temp_dir().join(format!("filer_menu_behind_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.txt");
    std::fs::write(&file, "x").unwrap();
    let first = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    let second = h.app.menus.request(0, Target::Items(vec![file.clone()]));
    let start = Instant::now();
    let mut ready = Vec::new();
    while ready.len() < 2 {
        assert!(start.elapsed() < Duration::from_secs(30), "no menus within 30 s");
        for r in h.app.menus.poll() {
            match r {
                Reply::Ready { token, .. } => ready.push(token),
                Reply::Failed { error, .. } => panic!("{error}"),
                _ => {}
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let menu = Popup::Context { st: Default::default(), token: first, items: Vec::new(), stack: Vec::new(), paths: Vec::new(), anchor: Pos2::ZERO, icons: Default::default() };
    h.app.wins.last_focused = ViewportId::ROOT;
    h.app.open_popup(menu);
    step_behind(&mut h);
    assert!(h.app.overlay.popup.is_none(), "the context menu closes");
    h.app.menus.invoke(first, 0, 0x7FF0);
    h.app.menus.invoke(second, 0, 0x7FF0);
    let start = Instant::now();
    let mut failed = Vec::new();
    let mut settled = None;
    while settled.is_none_or(|at: Instant| at.elapsed() < Duration::from_millis(500)) {
        assert!(start.elapsed() < Duration::from_secs(30), "no answer within 30 s");
        for r in h.app.menus.poll() {
            if let Reply::Failed { token, .. } = r {
                failed.push(token);
                if token == second {
                    settled = Some(Instant::now());
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    h.app.menus.close(second);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(failed, vec![second], "the menu closed is released");
}

#[test]
fn only_the_dialog_in_front_takes_the_keys() {
    use crate::app::GdrivePrompt;
    use crate::ops::{Choice, Clash, Job, OpKind, Progress};
    use egui::{Id, Key, LayerId, Order};
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    let target = std::env::temp_dir().join("filer_dialog_front").join("a.txt");
    let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress: progress.clone(), cancel: Default::default() });
    // Asked while the job waits (uninstalling: its focus starts on Cancel).
    h.app.overlay.gdrive_prompt = Some((GdrivePrompt::Uninstall, egui::ViewportId::ROOT));
    h.step(Vec::new());
    h.step(Vec::new());
    let shown = |h: &Harness, id: &str| h.ctx.memory(|m| m.areas().visible_last_frame(&LayerId::new(Order::Foreground, Id::new(id))));
    assert!(shown(&h, "clash"));
    assert!(!shown(&h, "gdrive_prompt"), "one dialog at a time");
    // The keys go to the one shown, its focus kept from frame to frame
    // (Enter a moment after it came up).
    h.settle_dialog();
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(progress.lock().unwrap().answer, Some((Choice::KeepBoth, false)));
    assert!(h.app.overlay.gdrive_prompt.is_some(), "the one waiting is not answered");
    // Answered, the one waiting shows and takes them.
    assert!(shown(&h, "gdrive_prompt"));
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.gdrive_prompt.is_none());
    h.app.jobs.clear();
}

/// The copies and moves a FileR no longer running left cut short are told
/// once found, before the other dialogs waiting: each folder, what was
/// copied or moved there, a folder gone as such (one not yet looked at
/// shows as it is), where a move took its items from, and records that do
/// not read as not known where. "Open" shows a folder in a new tab, the
/// dialog staying for the others; a drop from another program is taken
/// meanwhile, as with the other dialogs. "Close" (Escape) forgets the
/// records, not to be told again, as the message says (#561).
#[test]
fn the_copies_cut_short_are_told_until_closed() {
    use crate::app::GdrivePrompt;
    use crate::i18n::{tr, trf};
    use crate::ops::unfinished::{self, Record};
    use egui::Key;
    let mut h = Harness::new();
    let (records, kept, gone, src) = (h.dir.0.join("records"), h.dir.0.join("kept"), h.dir.0.join("gone"), h.dir.0.join("src"));
    for d in [&records, &kept, &src] {
        std::fs::create_dir_all(d).unwrap();
    }
    let jobs = vec![
        Record { dest: kept.clone(), moving: false, names: vec!["a.txt".into(), "b".into()], count: 5, from: Vec::new() },
        Record { dest: gone.clone(), moving: true, names: vec!["m".into()], count: 1, from: vec![src.clone()] },
    ];
    let (file, broken) = (records.join("1-2.json"), records.join("3-4.json"));
    std::fs::write(&file, serde_json::json!({ "pid": 1, "started": 2, "jobs": jobs }).to_string()).unwrap();
    std::fs::write(&broken, "").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(unfinished::find_in(&records, |_, _| false)).unwrap();
    h.app.overlay.unfinished_look = Some(rx);
    h.app.overlay.gdrive_prompt = Some((GdrivePrompt::Uninstall, egui::ViewportId::ROOT));
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.dialog_shown("unfinished"), "told once found");
    assert!(!h.dialog_shown("gdrive_prompt"), "one dialog at a time");
    assert!(h.text_drawn(&tr("unfinished.message")), "telling that closing forgets them");
    assert!(h.text_drawn(&kept.display().to_string()) && h.text_drawn(&gone.display().to_string()));
    let more = trf("unfinished.more", &[("names", &"a.txt, b"), ("count", &3)]);
    assert!(h.text_drawn(&trf("unfinished.copying", &[("names", &more)])));
    assert!(h.text_drawn(&trf("unfinished.moving", &[("names", &"m")])));
    assert!(h.text_drawn(&tr("unfinished.from")) && h.text_drawn(&src.display().to_string()), "where it was moved from");
    assert!(h.text_drawn(&tr("unfinished.unknown")), "a record not read: not known where");
    assert!(!h.text_drawn(&tr("unfinished.gone")), "not looked at yet: shown as it is");
    let _ = h.app.overlay.unfinished.as_ref().unwrap().places[1].there.set(false);
    h.step(Vec::new());
    assert!(h.text_drawn(&tr("unfinished.gone")), "gone: told so");

    // Opened in a new tab (the focus starts on the first place's "Open"),
    // the dialog staying.
    let tabs = h.app.active().tabs.len();
    h.settle_dialog();
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(h.app.active().tabs.len(), tabs + 1);
    assert_eq!(h.app.tab().path, kept, "the first place opens");
    assert!(h.dialog_shown("unfinished"), "the dialog stays for the others");
    // The others', clicked: the place gone, and where it was moved from.
    fn all(s: &egui::Shape, text: &str, out: &mut Vec<Rect>) {
        match s {
            egui::Shape::Text(t) if t.galley.text() == text => out.push(t.galley.rect.translate(t.pos.to_vec2())),
            egui::Shape::Vec(v) => v.iter().for_each(|s| all(s, text, out)),
            _ => {}
        }
    }
    let area = h.ctx.memory(|m| m.area_rect(egui::Id::new("unfinished"))).expect("the dialog's place");
    let mut opens = Vec::new();
    for c in &h.shapes {
        all(&c.shape, &tr("unfinished.open"), &mut opens);
    }
    opens.retain(|r| area.contains_rect(*r));
    assert_eq!(opens.len(), 3, "an Open for each place, and for where one was moved from");
    h.click(opens[1].center());
    assert_eq!(h.app.active().tabs.len(), tabs + 2);
    assert_eq!(h.app.tab().path, gone, "the second place opens");
    h.click(opens[2].center());
    assert_eq!(h.app.active().tabs.len(), tabs + 3);
    assert_eq!(h.app.tab().path, src, "where it was moved from opens");
    assert!(h.dialog_shown("unfinished"));
    assert!(file.exists() && broken.exists(), "not forgotten yet");

    // A drop from another program meanwhile: taken into the tab, the
    // dialog staying.
    let outside = h.dir.0.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("d.txt"), "d").unwrap();
    drop_from_another_program(&h, vec![outside.join("d.txt")], 0);
    h.step(Vec::new());
    let start = std::time::Instant::now();
    while !src.join("d.txt").exists() && start.elapsed() < std::time::Duration::from_secs(5) {
        h.step(Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(src.join("d.txt").exists(), "dropped into the tab");
    h.step(Vec::new());
    assert!(h.dialog_shown("unfinished"), "the dialog stays");

    // Closed: forgotten, and the dialog waiting shows.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.unfinished.is_none() && !h.dialog_shown("unfinished"));
    let start = std::time::Instant::now();
    while (file.exists() || broken.exists()) && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!file.exists() && !broken.exists(), "the records are forgotten, the one not read too");
    assert!(unfinished::find_in(&records, |_, _| false).is_empty(), "not told again");
    assert!(h.dialog_shown("gdrive_prompt"));
    h.key(Key::Escape, Modifiers::NONE);
}

/// Records that do not read alone: told as maybe cut short, the title as
/// the message, with nothing to open; closed, forgotten (#561). Enter (the
/// focus on "Close") or Escape just as it comes up does not forget them; a
/// moment later, Escape does (#575).
#[test]
fn the_copies_maybe_cut_short_are_told_as_maybe() {
    use crate::i18n::tr;
    use crate::ops::unfinished;
    use egui::Key;
    let mut h = Harness::new();
    let records = h.dir.0.join("records");
    std::fs::create_dir_all(&records).unwrap();
    let broken = records.join("3-4.json");
    std::fs::write(&broken, "\0\0\0\0").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(unfinished::find_in(&records, |_, _| false)).unwrap();
    h.app.overlay.unfinished_look = Some(rx);
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.dialog_shown("unfinished"));
    assert!(h.text_drawn(&tr("unfinished.title_unknown")) && !h.text_drawn(&tr("unfinished.title")), "the title says maybe too");
    assert!(h.text_drawn(&tr("unfinished.unknown_only")) && !h.text_drawn(&tr("unfinished.message")));
    assert!(!h.text_drawn(&tr("unfinished.open")) && !h.text_drawn(&tr("unfinished.unknown")), "nothing to open");
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.app.overlay.unfinished.is_some() && broken.exists(), "Enter just as it comes up does not forget them");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.unfinished.is_some() && broken.exists(), "nor does Escape");
    h.settle_dialog();
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.unfinished.is_none() && !h.dialog_shown("unfinished"));
    let start = std::time::Instant::now();
    while broken.exists() && start.elapsed() < std::time::Duration::from_secs(5) {
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(!broken.exists(), "forgotten");
}

/// Many places, more than the dialog shows at once: the list scrolls to the
/// "Open" the keys move to (#561).
#[test]
fn the_copies_cut_short_scroll_to_the_button_the_keys_move_to() {
    use crate::ops::unfinished::{self, Record};
    use egui::Key;
    let mut h = Harness::new();
    let records = h.dir.0.join("records");
    std::fs::create_dir_all(&records).unwrap();
    let long = "a folder whose name is long enough to take more than one line of the dialog ".repeat(2);
    let dests: Vec<PathBuf> = (0..20).map(|i| h.dir.0.join(format!("{long}{i}"))).collect();
    let jobs: Vec<Record> = dests.iter().map(|d| Record { dest: d.clone(), moving: false, names: vec!["x".into()], count: 1, from: Vec::new() }).collect();
    std::fs::write(records.join("1-2.json"), serde_json::json!({ "pid": 1, "started": 2, "jobs": jobs }).to_string()).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    tx.send(unfinished::find_in(&records, |_, _| false)).unwrap();
    h.app.overlay.unfinished_look = Some(rx);
    h.step(Vec::new());
    h.step(Vec::new());
    let (first, last) = (dests[0].display().to_string(), dests[19].display().to_string());
    assert!(h.text_drawn(&first) && !h.text_drawn(&last), "the last place is out of sight");
    // Back from the first "Open": "Close", then the last place's "Open".
    // (It scrolls smoothly: within half a second.)
    let settle = |h: &mut Harness| (0..30).for_each(|_| h.step(Vec::new()));
    h.key(Key::Tab, Modifiers::SHIFT);
    h.key(Key::Tab, Modifiers::SHIFT);
    settle(&mut h);
    assert!(h.text_drawn(&last) && !h.text_drawn(&first), "scrolled to the last place");
    // Round to the first again.
    h.key(Key::Tab, Modifiers::NONE);
    h.key(Key::Tab, Modifiers::NONE);
    settle(&mut h);
    assert!(h.text_drawn(&first) && !h.text_drawn(&last), "scrolled back to the first");
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.unfinished.is_none());
}

#[test]
fn a_dialog_asking_closes_the_palette_and_keeps_others_from_opening() {
    use crate::app::Popup;
    use crate::ops::{Choice, Clash, Job, OpKind, Progress};
    use egui::{Id, Key, LayerId, Order};
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    let ask = |h: &mut Harness| {
        let target = std::env::temp_dir().join("filer_dialog_palette").join("a.txt");
        let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
        let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
        h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress: progress.clone(), cancel: Default::default() });
        progress
    };
    let shown = |h: &Harness, id: &str| h.ctx.memory(|m| m.areas().visible_last_frame(&LayerId::new(Order::Foreground, Id::new(id))));
    h.key(Key::P, Modifiers::CTRL | Modifiers::SHIFT);
    assert!(matches!(h.app.overlay.popup, Some(Popup::Commands { .. })), "the palette opens");
    // A name already there, from the job in the background: the palette
    // closes, and the question takes the keys.
    let progress = ask(&mut h);
    h.step(Vec::new());
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none(), "the palette closes");
    assert!(shown(&h, "clash"));
    h.settle_dialog();
    h.key(Key::ArrowRight, Modifiers::NONE);
    h.key(Key::Enter, Modifiers::NONE);
    assert_eq!(progress.lock().unwrap().answer, Some((Choice::KeepBoth, false)));
    h.app.jobs.clear();
    h.step(Vec::new());
    // While it asks, neither the keys nor a click (a command run) open one.
    let progress = ask(&mut h);
    h.step(Vec::new());
    h.key(Key::P, Modifiers::CTRL | Modifiers::SHIFT);
    assert!(h.app.overlay.popup.is_none(), "no palette over the question");
    h.app.exec(Cmd::Commands);
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none(), "nor from a click");
    assert!(shown(&h, "clash"));
    h.settle_dialog();
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.jobs[0].cancel.load(std::sync::atomic::Ordering::Relaxed), "the question took Escape");
    assert!(progress.lock().unwrap().answer.is_none());
    h.app.jobs.clear();
}

#[test]
fn a_bookmark_being_edited_comes_back_as_typed_after_a_dialog() {
    use crate::app::{BmOp, Popup};
    use crate::bookmarks::{Bm, Link};
    use crate::ops::{Clash, Job, OpKind, Progress};
    use egui::Key;
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    h.app.bm_tree_mut().insert(0, Bm::Path(Link::new(h.dir.0.clone())));
    let ask = |h: &mut Harness| {
        let target = std::env::temp_dir().join("filer_dialog_bm_edit").join("a.txt");
        let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
        let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
        h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress, cancel: Default::default() });
    };
    let typed = |h: &mut Harness| {
        h.app.bookmark_op(BmOp::Edit(vec![0]));
        h.step(Vec::new());
        let Some(Popup::BookmarkEdit { edit, .. }) = &mut h.app.overlay.popup else { panic!("the bookmark is edited") };
        edit.name = "typed".into();
        edit.args = "--typed".into();
    };
    typed(&mut h);
    // A name already there: the editor closes, the question takes the keys.
    ask(&mut h);
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none());
    h.settle_dialog();
    h.key(Key::Enter, Modifiers::NONE);
    assert!(h.app.jobs[0].clash().is_none(), "the question answered");
    h.app.jobs.clear();
    h.step(Vec::new());
    let Some(Popup::BookmarkEdit { at, edit }) = &h.app.overlay.popup else { panic!("the editor comes back") };
    assert_eq!((at.as_slice(), edit.name.as_str(), edit.args.as_str()), (&[0][..], "typed", "--typed"));
    assert!(h.app.held_bm_edit.is_none());
    // The bookmark gone meanwhile: not opened again.
    h.key(Key::Escape, Modifiers::NONE);
    assert!(h.app.overlay.popup.is_none());
    typed(&mut h);
    ask(&mut h);
    h.step(Vec::new());
    assert!(h.app.held_bm_edit.is_some());
    h.app.bm_tree_mut().remove(0);
    h.key(Key::Enter, Modifiers::NONE);
    h.app.jobs.clear();
    h.step(Vec::new());
    assert!(h.app.overlay.popup.is_none(), "nothing to edit");
    assert!(h.app.held_bm_edit.is_none());
}

#[test]
fn a_bookmark_being_edited_is_kept_while_its_window_is_not_in_front() {
    use crate::app::{BmOp, Popup};
    use crate::bookmarks::{Bm, Link};
    use egui::ViewportId;
    let mut h = Harness::new();
    h.app.bm_tree_mut().insert(0, Bm::Path(Link::new(h.dir.0.clone())));
    h.app.bookmark_op(BmOp::Edit(vec![0]));
    h.step(Vec::new());
    let Some(Popup::BookmarkEdit { edit, .. }) = &mut h.app.overlay.popup else { panic!("the bookmark is edited") };
    edit.name = "typed".into();
    // Another app in front (to copy a path, say): the editor closes, kept.
    step_behind(&mut h);
    assert!(h.app.overlay.popup.is_none());
    step_behind(&mut h);
    assert!(h.app.overlay.popup.is_none(), "not opened again while behind");
    h.step(Vec::new());
    let Some(Popup::BookmarkEdit { edit, .. }) = &h.app.overlay.popup else { panic!("the editor comes back in front") };
    assert_eq!(edit.name, "typed");
    assert!(h.app.held_bm_edit.is_none());
    // Replaced by a popup of another window: kept for its own window.
    let other = ViewportId::from_hash_of("filer_bm_edit_other");
    let Some(Popup::BookmarkEdit { at, edit }) = h.app.overlay.popup.take() else { unreachable!() };
    let _ = h.app.overlay.open_popup(Popup::BookmarkEdit { at, edit }, other);
    h.app.wins.last_focused = ViewportId::ROOT;
    h.app.open_popup(Popup::Recents { pos: Pos2::new(100.0, 100.0), sel: 0 });
    let held = h.app.held_bm_edit.as_ref().map(|(at, _, edit, vid)| (at.clone(), edit.name.clone(), *vid));
    assert_eq!(held, Some((vec![0], "typed".to_string(), other)));
    h.app.held_bm_edit = None;
    h.app.overlay.popup = None;
}

#[test]
fn no_menu_opens_behind_a_dialog_asking() {
    use crate::bookmarks::{Bm, Link};
    use crate::ops::{Clash, Job, OpKind, Progress};
    use crate::ui_chrome::SideKey;
    use egui::{Key, Order};
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    h.app.state.sidebar.hidden_sections = vec!["storage".to_string()];
    h.app.bm_tree_mut().insert(0, Bm::Path(Link::new(h.dir.0.clone())));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    let menus = |h: &Harness| h.ctx.memory(|m| m.areas().visible_layer_ids().into_iter().filter(|l| l.order == Order::Foreground && l.id != egui::Id::new("clash")).count());
    let right_click = |h: &mut Harness| {
        let r = h.app.side_rows.iter().find(|r| r.key == SideKey::Bm(vec![0])).map(|r| r.rect).expect("the bookmark's row");
        h.move_to(r.center());
        for pressed in [true, false] {
            h.step(vec![Event::PointerButton { pos: r.center(), button: PointerButton::Secondary, pressed, modifiers: Modifiers::NONE }]);
        }
        for _ in 0..3 {
            h.step(Vec::new());
        }
    };
    // Its menu opens; a click away closes it.
    right_click(&mut h);
    assert!(menus(&h) > 0, "the bookmark's menu opens");
    h.click(Pos2::new(700.0, 600.0));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    assert_eq!(menus(&h), 0);
    // A name already there: the bookmark's menu does not open behind it.
    let target = std::env::temp_dir().join("filer_dialog_menu").join("a.txt");
    let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress: progress.clone(), cancel: Default::default() });
    h.step(Vec::new());
    h.step(Vec::new());
    right_click(&mut h);
    assert_eq!(menus(&h), 0, "no menu behind the question");
    // Nor a click on the row behind it chooses it.
    h.app.side_cursor = None;
    let r = h.app.side_rows.iter().find(|r| r.key == SideKey::Bm(vec![0])).map(|r| r.rect).unwrap();
    h.click(r.center());
    assert_eq!(h.app.side_cursor, None, "the click does not reach the sidebar");
    h.settle_dialog();
    h.key(Key::Enter, Modifiers::NONE);
    assert!(progress.lock().unwrap().answer.is_some(), "the question still takes the keys");
    h.app.jobs.clear();
}

#[test]
fn the_title_bar_takes_clicks_while_a_dialog_asks() {
    use crate::ops::{Clash, Job, OpKind, Progress};
    use egui::ViewportCommand;
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    let target = std::env::temp_dir().join("filer_dialog_title").join("a.txt");
    let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress, cancel: Default::default() });
    h.step(Vec::new());
    h.step(Vec::new());
    // The window buttons: the three on the right of the title bar.
    let mut title = h.app.title_rects.clone();
    title.sort_by(|a, b| a.left().total_cmp(&b.left()));
    let buttons = &title[title.len() - 3..];
    assert!(buttons.iter().all(|r| r.top() == 0.0 && (r.right() - 1100.0).abs() < 50.0 * 3.0), "{buttons:?}");
    let (minimize, close) = (buttons[0], buttons[2]);
    h.commands.clear();
    h.click(minimize.center());
    assert!(h.commands.iter().any(|c| matches!(c, ViewportCommand::Minimized(true))), "minimized: {:?}", h.commands);
    h.commands.clear();
    h.click(close.center());
    assert!(h.commands.iter().any(|c| matches!(c, ViewportCommand::Close)), "closing: {:?}", h.commands);
    // The empty space drags the window.
    let drag = title.iter().find(|r| r.width() > 100.0).copied().expect("the space dragging the window");
    h.commands.clear();
    h.drag(drag.center(), drag.center() + Vec2::new(40.0, 20.0));
    assert!(h.commands.iter().any(|c| matches!(c, ViewportCommand::StartDrag)), "dragged: {:?}", h.commands);
    assert!(h.app.jobs[0].clash().is_some(), "the question still asks");
    h.app.jobs.clear();
}

#[test]
fn a_bookmark_edit_opened_again_takes_the_letters_where_it_left_off() {
    use crate::app::{BmOp, Popup};
    use crate::bookmarks::{Bm, Link};
    use crate::ops::{Clash, Job, OpKind, Progress};
    use egui::Key;
    use std::sync::{Arc, Mutex};
    let mut h = Harness::new();
    h.app.bm_tree_mut().insert(0, Bm::Path(Link::new(h.dir.0.clone())));
    let name = |h: &Harness| match &h.app.overlay.popup {
        Some(Popup::BookmarkEdit { edit, .. }) => Some(edit.name.clone()),
        _ => None,
    };
    h.app.bookmark_op(BmOp::Edit(vec![0]));
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // The whole name chosen: the letters take its place.
    h.step(vec![Event::Text("ab".into())]);
    h.step(Vec::new());
    assert_eq!(name(&h).as_deref(), Some("ab"));
    let target = std::env::temp_dir().join("filer_dialog_bm_focus").join("a.txt");
    let clash = Clash { target, src_dir: false, target_dir: false, more: false, alone: false, src_file: None, target_file: None, chosen: None };
    let progress = Arc::new(Mutex::new(Progress { clash: Some(clash), ..Default::default() }));
    h.app.jobs.push(Job { id: u64::MAX, kind: OpKind::Copy, count: 2, progress, cancel: Default::default() });
    h.step(Vec::new());
    assert_eq!(name(&h), None, "closed for the question");
    h.key(Key::Enter, Modifiers::NONE);
    h.app.jobs.clear();
    for _ in 0..3 {
        h.step(Vec::new());
    }
    // Opened again, the name takes the letters typed, after those before.
    h.step(vec![Event::Text("c".into())]);
    h.step(Vec::new());
    assert_eq!(name(&h).as_deref(), Some("abc"));
    h.key(Key::Escape, Modifiers::NONE);
    assert_eq!(name(&h), None);
}

/// Makes `items` in `dir` by their exact names (`\\?\`: a name ending in a
/// dot or a space is not taken for another), each folder (ending in `\`)
/// empty, each file holding its own name.
fn make_exactly(dir: &std::path::Path, items: &[&str]) {
    for item in items {
        let at = crate::fsutil::verbatim(&dir.join(item)).into_owned();
        if item.ends_with('\\') {
            std::fs::create_dir_all(&at).unwrap();
        } else {
            std::fs::write(&at, item).unwrap();
        }
    }
}

/// The shell takes a name ending in a dot or a space (or a folder's above
/// it) for another item: `x.` for `x`, with or without `\\?\` (#592). Such
/// an item is not handed to it, but told why: its menu (that of its empty
/// area, opened in it: FileR's own items alone, #596), Properties and
/// opening it. The item without the dot is, as before.
#[test]
fn an_item_the_shell_takes_for_another_is_not_handed_to_it() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["x\\", "x.\\", "x\\in.txt", "x.\\in.txt", "f.txt."]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    let told = |h: &mut Harness, name: &str| {
        let toast = h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
        assert_eq!(toast, Some((crate::i18n::trf("error.shell_name", &[("name", &name)]), true)), "{name}");
        // A menu of FileR's own alone, if one was opened.
        if let Some(crate::app::Popup::Context { token, .. }) = h.app.overlay.popup.take() {
            assert_eq!(token, crate::app::OWN_MENU, "{name}");
        }
    };
    let choose = |h: &mut Harness, name: &str| {
        let t = h.app.tab_mut();
        t.sel.set.clear();
        t.sel.set.insert(dir.join(name));
        assert_eq!(h.app.tab().targets(), [dir.join(name)]);
    };
    choose(&mut h, "x.");
    h.app.open_context_menu(id, false);
    assert!(h.app.pending_menu.is_none(), "a menu asked for x.");
    told(&mut h, "x.");
    h.app.exec(Cmd::Properties);
    told(&mut h, "x.");
    choose(&mut h, "f.txt.");
    h.app.open_file(&dir.join("f.txt."));
    // Opened on the answer of a thread of its own (no shortcut to read).
    assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_some() || h.app.state.recents.contains(&dir.join("f.txt."))));
    told(&mut h, "f.txt.");
    assert!(!h.app.state.recents.contains(&dir.join("f.txt.")), "opened");
    // x as before.
    choose(&mut h, "x");
    h.app.open_context_menu(id, false);
    let (token, ..) = h.app.pending_menu.take().expect("the menu of x asked for");
    h.app.menus.close(token);
    assert_eq!(h.app.overlay.toast, None);
    // The empty area of x. (the item in it named as it is).
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.join("x."));
    h.wait_listed(id, 1);
    h.app.tab_mut().sel.set.clear();
    h.app.open_context_menu(id, true);
    assert!(h.app.pending_menu.is_none(), "a menu asked for x.'s empty area");
    told(&mut h, "x.");
    let name = dir.join("x.").join("in.txt");
    choose(&mut h, "x.\\in.txt");
    h.app.open_context_menu(id, false);
    assert!(h.app.pending_menu.is_none(), "a menu asked for {}", name.display());
    told(&mut h, "x.");
}

/// An item the shell takes for another (`c.`, #592) is not put on the
/// system clipboard: pasted elsewhere, the shell would paste `c` (Explorer
/// does). Copied for FileR alone, told so; pasted in FileR, it is `c.`
/// itself (as before). What was on the system clipboard is not pasted in
/// its place. Other items go on the system clipboard as before.
#[test]
fn copying_an_item_the_shell_takes_for_another_keeps_it_for_filer() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["c\\", "c.\\", "c\\in.txt", "c.\\in.txt", "dst\\", "old.txt"]);
    let on_clipboard = || crate::platform::TEST_CLIPBOARD.with(|c| c.borrow().clone());
    crate::platform::TEST_CLIPBOARD.with(|c| *c.borrow_mut() = Some((vec![dir.join("old.txt")], false)));
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 4);
    h.app.tab_mut().sel.set.insert(dir.join("c."));
    h.app.exec(Cmd::Copy);
    let toast = h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
    assert_eq!(toast, Some((crate::i18n::trf("status.copied_in_filer", &[("count", &1), ("name", &"c.")]), true)));
    assert_eq!(on_clipboard(), None, "on the system clipboard");
    assert_eq!(h.app.clipboard, Some((vec![dir.join("c.")], false)));
    let dst = dir.join("dst");
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dst.clone());
    h.wait_listed(id, 0);
    h.app.exec(Cmd::Paste);
    let pasted = crate::fsutil::verbatim(&dst.join("c.").join("in.txt")).into_owned();
    assert!(step_for(&mut h, 10.0, |h| h.app.jobs.is_empty() && pasted.exists()), "pasted");
    assert_eq!(std::fs::read_to_string(&pasted).unwrap(), "c.\\in.txt", "c. itself");
    assert_eq!(std::fs::read_dir(&dst).unwrap().count(), 1, "nothing else pasted");
    // c as before.
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 4);
    h.app.tab_mut().sel.set.clear();
    h.app.tab_mut().sel.set.insert(dir.join("c"));
    h.app.exec(Cmd::Cut);
    assert_eq!(on_clipboard(), Some((vec![dir.join("c")], true)));
    let toast = h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
    assert_eq!(toast, Some((crate::i18n::trf("status.cut", &[("count", &1)]), false)));
}

/// The items listed below a folder whose name ends in a dot are its own
/// (#592): Win32 would read `x` for `x.`.
#[test]
fn the_items_below_a_folder_named_with_a_dot_at_its_end_are_its_own() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["x\\", "x.\\", "x\\in.txt", "x.\\long name.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    h.app.tab_mut().toggle_subfolders();
    h.wait_listed(id, 4);
    let mut rows: Vec<(PathBuf, u64)> = h.app.tab().rows.iter().filter(|r| !r.e.is_dir).map(|r| (r.e.path.clone(), r.e.size)).collect();
    rows.sort();
    assert_eq!(rows, [(dir.join("x").join("in.txt"), 8), (dir.join("x.").join("long name.txt"), 16)]);
}

/// A folder of a test written with names Win32 would change (`x.`).
fn written_exactly(p: &std::path::Path, bytes: &[u8]) {
    let whole = crate::fsutil::verbatim(p);
    std::fs::create_dir_all(whole.parent().unwrap()).unwrap();
    std::fs::write(&whole, bytes).unwrap();
}

/// Items dragged out of an archive in 7-Zip are extracted into a folder of
/// its own as the drop asks for their paths, and 7-Zip removes that folder
/// as soon as the drop ends: they are held first, and all of them arrive
/// whole in the folder of the panel under the pointer (moved within the
/// volume, copied with Ctrl), the folder holding them gone once they are
/// in. Before, the job that took them found some gone (#595).
#[test]
fn what_7zip_drops_out_of_an_archive_arrives_whole() {
    use crate::fsutil::verbatim;
    use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
    use windows::Win32::System::SystemServices::MK_CONTROL;
    for keys in [0, MK_CONTROL.0] {
        let mut h = Harness::new();
        let dest = h.dir.0.join("dest");
        std::fs::create_dir_all(&dest).unwrap();
        h.app.exec(Cmd::SplitRight);
        let mut ids = Vec::new();
        h.app.root.leaves(&mut ids);
        let (a, b) = (ids[0], ids[1]);
        h.app.panel_mut(b).unwrap().tab_mut().navigate(dest.clone());
        h.app.active_panel = a;
        assert!(step_for(&mut h, 5.0, |h| h.app.panel(b).unwrap().tab().settled()), "{keys:#x}: listed");
        // 7-Zip's folder for the drag (`%TEMP%\7zE...`), as it extracted it.
        let temp = TestDir::new();
        written_exactly(&temp.0.join("small.txt"), b"small");
        written_exactly(&temp.0.join("dir1").join("a.txt"), b"a");
        written_exactly(&temp.0.join("dir1").join("sub").join("deep").join("b.bin"), &[7u8; 300_000]);
        written_exactly(&temp.0.join("x.").join("in.txt"), b"x.");
        let (data, _) = Data::of(vec![temp.0.join("small.txt"), temp.0.join("dir1"), temp.0.join("x.")], Some(SEVEN_ZIP_TEMP));
        let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
        let at = h.app.panel_rect(b).center();
        crate::shell::test_drop(&target, &data, keys, (at.x as i32, at.y as i32), 3);
        let held = h.app.os_drops.held_dirs();
        // 7-Zip removes its folder as soon as the drop ends.
        std::fs::remove_dir_all(verbatim(&temp.0)).unwrap();
        assert!(step_for(&mut h, 10.0, |h| h.app.jobs.is_empty() && held.iter().all(|d| !d.exists())), "{keys:#x}: done");
        let root = verbatim(&dest).into_owned();
        let mut arrived: Vec<String> = walkdir::WalkDir::new(&root).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| e.path().strip_prefix(&root).unwrap().display().to_string()).collect();
        arrived.sort();
        assert_eq!(arrived, [r"dir1\a.txt", r"dir1\sub\deep\b.bin", "small.txt", r"x.\in.txt"], "{keys:#x}: all arrived");
        assert_eq!(std::fs::read(dest.join("small.txt")).unwrap(), b"small", "{keys:#x}");
        assert_eq!(std::fs::read(dest.join("dir1").join("a.txt")).unwrap(), b"a", "{keys:#x}");
        assert_eq!(std::fs::read(dest.join("dir1").join("sub").join("deep").join("b.bin")).unwrap(), vec![7u8; 300_000], "{keys:#x}");
        assert_eq!(std::fs::read(verbatim(&dest.join("x.").join("in.txt"))).unwrap(), b"x.", "{keys:#x}");
        assert!(h.app.overlay.toast.as_ref().is_none_or(|t| !t.1), "{keys:#x}: no error told: {:?}", h.app.overlay.toast);
        assert_eq!(h.app.active_panel, b, "{keys:#x}: into the panel under the pointer");
        assert_eq!(held.len(), 1, "{keys:#x}: held, the folder gone once they are in");
        std::fs::remove_dir_all(verbatim(&dest.join("x."))).unwrap();
    }
}

/// A drop of 7-Zip's items that comes to nothing (the panel shows This PC)
/// lets them go: the folder holding them is removed (#595).
#[test]
fn what_7zip_drops_where_nothing_is_dropped_is_let_go() {
    use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
    let mut h = Harness::new();
    h.app.tab_mut().navigate(PathBuf::new());
    h.step(Vec::new());
    let temp = TestDir::new();
    written_exactly(&temp.0.join("small.txt"), b"small");
    let (data, _) = Data::of(vec![temp.0.join("small.txt")], Some(SEVEN_ZIP_TEMP));
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let at = h.app.panel_rect(h.app.active_panel).center();
    crate::shell::test_drop(&target, &data, 0, (at.x as i32, at.y as i32), 3);
    let held = h.app.os_drops.held_dirs();
    assert_eq!(held.len(), 1, "held");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && !held[0].exists()), "let go");
}

/// The keys held as files from another program (Explorer) are let go over
/// the window count, as they do for a drag within FileR: Ctrl copies, Alt
/// makes a shortcut, none moves within the volume. egui saw none: the
/// window did not have the focus. Before, a drop moved them whatever the
/// keys (#595).
#[test]
fn the_keys_of_a_drop_from_another_program_count() {
    use crate::shell::fake::Data;
    use windows::Win32::System::SystemServices::MK_CONTROL;
    let mut h = Harness::new();
    let from = TestDir::new();
    for name in ["copied.txt", "moved.txt", "linked.txt"] {
        std::fs::write(from.0.join(name), name).unwrap();
    }
    let dest = h.dir.0.clone();
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let at = h.app.panel_rect(h.app.active_panel).center();
    let links = |dest: &std::path::Path| std::fs::read_dir(dest).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".lnk")).count();
    for (name, keys) in [("copied.txt", MK_CONTROL.0), ("moved.txt", 0), ("linked.txt", 0x20)] {
        let (data, _) = Data::of(vec![from.0.join(name)], None);
        crate::shell::test_drop(&target, &data, keys, (at.x as i32, at.y as i32), 7);
        let done = |h: &Harness| h.app.jobs.is_empty() && (dest.join(name).exists() || links(&dest) > 0);
        assert!(step_for(&mut h, 5.0, done), "{name}: dropped");
        h.step(Vec::new());
    }
    assert!(dest.join("copied.txt").exists() && from.0.join("copied.txt").exists(), "Ctrl copies");
    assert!(dest.join("moved.txt").exists() && !from.0.join("moved.txt").exists(), "none moves");
    assert!(!dest.join("linked.txt").exists() && from.0.join("linked.txt").exists(), "Alt does not move");
    assert_eq!(links(&dest), 1, "Alt makes a shortcut");
}

/// A drag from another program shows over a panel what letting it go
/// there does, as a drag in FileR shows it, and the drop does it: into the
/// folder of the panel under the pointer, moved within the volume, copied
/// with Ctrl, linked with Alt; nothing into the folder the items are in,
/// nor into This PC. 7-Zip's temporary files are not linked to: with Alt,
/// shown and dropped as with none. Before, a copy whatever the keys and the
/// place (#599).
#[test]
fn a_drag_from_another_program_shows_what_its_drop_does() {
    use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    use windows::Win32::System::SystemServices::MK_CONTROL;
    const MK_ALT: u32 = 0x20;
    let mut h = Harness::new();
    let from = TestDir::new();
    for name in ["copied.txt", "moved.txt", "linked.txt", "kept.txt"] {
        std::fs::write(from.0.join(name), name).unwrap();
    }
    let dest = h.dir.0.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    h.app.exec(Cmd::SplitRight);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.panel_mut(a).unwrap().tab_mut().navigate(from.0.clone());
    h.app.panel_mut(b).unwrap().tab_mut().navigate(dest.clone());
    assert!(step_for(&mut h, 5.0, |h| h.app.panel(a).unwrap().tab().settled() && h.app.panel(b).unwrap().tab().settled()), "listed");
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let over = |h: &Harness, id: u64| {
        let c = h.app.panel_rect(id).center();
        (c.x as i32, c.y as i32)
    };
    let links = |dest: &std::path::Path| std::fs::read_dir(dest).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".lnk")).count();
    for (name, keys, effect) in [("copied.txt", MK_CONTROL.0, DROPEFFECT_COPY), ("moved.txt", 0, DROPEFFECT_MOVE), ("linked.txt", MK_ALT, DROPEFFECT_LINK)] {
        let (data, _) = Data::of(vec![from.0.join(name)], None);
        let (shown, _) = crate::shell::test_drop(&target, &data, keys, over(&h, b), 7);
        assert_eq!(shown, effect.0, "{name}: shown");
        let done = |h: &Harness| h.app.jobs.is_empty() && (dest.join(name).exists() || links(&dest) > 0);
        assert!(step_for(&mut h, 5.0, done), "{name}: dropped");
        h.step(Vec::new());
    }
    assert!(dest.join("copied.txt").exists() && from.0.join("copied.txt").exists(), "copied, as shown");
    assert!(dest.join("moved.txt").exists() && !from.0.join("moved.txt").exists(), "moved, as shown");
    assert!(!dest.join("linked.txt").exists() && links(&dest) == 1, "linked, as shown");
    // Into the folder it is in, and into This PC: nothing shown, nothing done.
    let (data, _) = Data::of(vec![from.0.join("kept.txt")], None);
    assert_eq!(crate::shell::test_drop(&target, &data, 0, over(&h, a), 7).0, DROPEFFECT_NONE.0, "the folder it is in");
    h.app.panel_mut(a).unwrap().tab_mut().navigate(PathBuf::new());
    h.step(Vec::new());
    assert_eq!(crate::shell::test_drop(&target, &data, MK_CONTROL.0, over(&h, a), 7).0, DROPEFFECT_NONE.0, "This PC");
    for _ in 0..5 {
        h.step(Vec::new());
    }
    assert!(h.app.jobs.is_empty() && from.0.join("kept.txt").exists() && !dest.join("kept.txt").exists(), "nothing done");
    // 7-Zip's with Alt: as with none, moved within the volume.
    let temp = TestDir::new();
    std::fs::write(temp.0.join("small.txt"), "small").unwrap();
    let (data, _) = Data::of(vec![temp.0.join("small.txt")], Some(SEVEN_ZIP_TEMP));
    let (shown, _) = crate::shell::test_drop(&target, &data, MK_ALT, over(&h, b), 3);
    assert_eq!(shown, DROPEFFECT_MOVE.0, "7-Zip's with Alt: shown as with none");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dest.join("small.txt").exists()), "7-Zip's dropped");
    assert_eq!(links(&dest), 1, "not linked");
}

/// A move or a link the source does not allow is a copy, as the drag over
/// the window shows it: from a program allowing a copy alone, dropped with
/// no keys or with Shift within the volume, copied, left where it was;
/// from one allowing no link, with Alt or Ctrl+Shift, copied, no shortcut
/// made, and into the folder it is in, a copy made beside it, as with
/// Ctrl. What the source allows is done as the keys have it. 7-Zip's
/// temporary files, held, are FileR's own: moved out of its folder were
/// 7-Zip to allow a copy alone, shown as a copy then (its own are not
/// touched). Before, moved or linked as the keys had it, whatever the
/// source allowed (#602).
#[test]
fn what_the_source_does_not_allow_is_dropped_as_a_copy() {
    use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE};
    use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
    const MK_ALT: u32 = 0x20;
    let mut h = Harness::new();
    let from = TestDir::new();
    for name in ["none.txt", "shift.txt", "alt.txt", "ctrl_shift.txt", "allowed.txt", "beside.txt"] {
        std::fs::write(from.0.join(name), name).unwrap();
    }
    let dest = h.dir.0.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    h.app.exec(Cmd::SplitRight);
    let mut ids = Vec::new();
    h.app.root.leaves(&mut ids);
    let (a, b) = (ids[0], ids[1]);
    h.app.panel_mut(a).unwrap().tab_mut().navigate(from.0.clone());
    h.app.panel_mut(b).unwrap().tab_mut().navigate(dest.clone());
    assert!(step_for(&mut h, 5.0, |h| h.app.panel(a).unwrap().tab().settled() && h.app.panel(b).unwrap().tab().settled()), "listed");
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let over = |h: &Harness, id: u64| {
        let c = h.app.panel_rect(id).center();
        (c.x as i32, c.y as i32)
    };
    let links = |dir: &std::path::Path| std::fs::read_dir(dir).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().ends_with(".lnk")).count();
    let (copy, copy_move) = (DROPEFFECT_COPY.0, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0);
    for (name, keys, allowed, effect, moved) in [
        ("none.txt", 0, copy, DROPEFFECT_COPY, false),
        ("shift.txt", MK_SHIFT.0, copy, DROPEFFECT_COPY, false),
        ("alt.txt", MK_ALT, copy_move, DROPEFFECT_COPY, false),
        ("ctrl_shift.txt", MK_CONTROL.0 | MK_SHIFT.0, copy_move, DROPEFFECT_COPY, false),
        ("allowed.txt", 0, copy_move, DROPEFFECT_MOVE, true),
    ] {
        let (data, _) = Data::of(vec![from.0.join(name)], None);
        let (shown, _) = crate::shell::test_drop(&target, &data, keys, over(&h, b), allowed);
        assert_eq!(shown, effect.0, "{name}: shown");
        let done = |h: &Harness| h.app.jobs.is_empty() && (dest.join(name).exists() || links(&dest) > 0);
        assert!(step_for(&mut h, 5.0, done), "{name}: dropped");
        h.step(Vec::new());
        assert!(dest.join(name).exists(), "{name}: dropped as shown, not linked");
        assert_eq!(from.0.join(name).exists(), !moved, "{name}: {}", if moved { "moved, as allowed" } else { "copied, left where it was" });
    }
    assert_eq!(links(&dest), 0, "no shortcut made");
    // Into the folder it is in, with Alt (a link not allowed): a copy made
    // beside it, as with Ctrl, as shown.
    let (data, _) = Data::of(vec![from.0.join("beside.txt")], None);
    let (shown, _) = crate::shell::test_drop(&target, &data, MK_ALT, over(&h, a), copy_move);
    assert_eq!(shown, DROPEFFECT_COPY.0, "beside: shown");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && (from.0.join("beside (2).txt").exists() || links(&from.0) > 0)), "beside: dropped");
    assert!(from.0.join("beside (2).txt").exists() && links(&from.0) == 0, "a copy made beside it, no shortcut");
    // 7-Zip's, held, a copy alone allowed: moved out of FileR's folder,
    // the same file as 7-Zip extracted, shown as a copy.
    let temp = TestDir::new();
    std::fs::write(temp.0.join("small.txt"), "small").unwrap();
    let extracted = crate::shell::file_id(&temp.0.join("small.txt"));
    let (data, _) = Data::of(vec![temp.0.join("small.txt")], Some(SEVEN_ZIP_TEMP));
    let (shown, _) = crate::shell::test_drop(&target, &data, 0, over(&h, b), copy);
    assert_eq!(shown, DROPEFFECT_COPY.0, "7-Zip's: shown as a copy");
    let held = h.app.os_drops.held_dirs();
    assert_eq!(held.len(), 1, "held");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dest.join("small.txt").exists() && !held[0].exists()), "7-Zip's dropped");
    assert_eq!(crate::shell::file_id(&dest.join("small.txt")), extracted, "moved out of FileR's folder, not copied");
}

/// A move the source does not allow is a copy as with the keys held, as
/// shown: of what is not in the folder already, those there left out, as a
/// copy to another volume has them. Before, as with Ctrl: those copied
/// beside themselves (#602).
#[test]
fn a_move_not_allowed_copies_what_is_not_there_already() {
    use crate::shell::fake::Data;
    use windows::Win32::System::Ole::DROPEFFECT_COPY;
    let mut h = Harness::new();
    let from = TestDir::new();
    std::fs::write(from.0.join("new.txt"), "new").unwrap();
    let dest = h.dir.0.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    std::fs::write(dest.join("there.txt"), "there").unwrap();
    let id = h.app.active_panel;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dest.clone());
    assert!(step_for(&mut h, 5.0, |h| h.app.panel(id).unwrap().tab().settled()), "listed");
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let c = h.app.panel_rect(id).center();
    let (data, _) = Data::of(vec![dest.join("there.txt"), from.0.join("new.txt")], None);
    let (shown, _) = crate::shell::test_drop(&target, &data, 0, (c.x as i32, c.y as i32), DROPEFFECT_COPY.0);
    assert_eq!(shown, DROPEFFECT_COPY.0, "shown as a copy");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dest.join("new.txt").exists()), "dropped");
    for _ in 0..5 {
        h.step(Vec::new());
    }
    assert!(from.0.join("new.txt").exists(), "copied, left where it was");
    assert!(!dest.join("there (2).txt").exists(), "what is there already not copied beside itself");
}

/// What could not be held of a folder 7-Zip dropped (a link in it, passed
/// over as the folder is taken apart, a file in it held open) is told as an
/// error of the job the rest drops into, by its path in 7-Zip's folder, as
/// that ends (not given way to by its being done). Before, the job ended as
/// if all were there (#602).
#[test]
fn what_could_not_be_held_of_7zips_folder_is_told() {
    use crate::shell::fake::{Data, SEVEN_ZIP_TEMP};
    use std::os::windows::fs::OpenOptionsExt;
    let mut h = Harness::new();
    let (temp, elsewhere) = (TestDir::new(), TestDir::new());
    let top = temp.0.join("top");
    std::fs::create_dir_all(top.join("a")).unwrap();
    std::fs::write(top.join("a").join("f.txt"), "f").unwrap();
    std::fs::write(top.join("open.txt"), "open").unwrap();
    crate::fsutil::make_junction(&top.join("j"), &elsewhere.0);
    let dest = h.dir.0.join("dest");
    std::fs::create_dir_all(&dest).unwrap();
    let id = h.app.active_panel;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dest.clone());
    assert!(step_for(&mut h, 5.0, |h| h.app.panel(id).unwrap().tab().settled()), "listed");
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let c = h.app.panel_rect(id).center();
    let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(top.join("open.txt")).unwrap();
    let (data, _) = Data::of(vec![top.clone()], Some(SEVEN_ZIP_TEMP));
    crate::shell::test_drop(&target, &data, 0, (c.x as i32, c.y as i32), 3);
    drop(open);
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dest.join(r"top\a\f.txt").exists() && dest.join("top").join("open.txt").exists()), "the rest dropped");
    assert!(!dest.join("top").join("j").exists(), "the link not");
    let first = format!(r"top\j: {}", crate::i18n::tr("drag.not_held"));
    let told = crate::i18n::trf("job.errors", &[("count", &1), ("first", &first)]);
    assert_eq!(h.app.overlay.toast.as_ref().map(|t| (t.0.clone(), t.1)), Some((told, true)), "told as the job ended");
}

/// Where the last frame stepped drew the item named `name` of a listing (its
/// name), in the pixels a drop target is told of (one a point here).
fn item_at(h: &Harness, name: &str) -> (i32, i32) {
    let c = h.text_rect(name).unwrap_or_else(|| panic!("{name} not drawn")).center();
    (c.x as i32, c.y as i32)
}

/// Whether the last frame stepped filled a rectangle holding `at` with
/// `fill` (a tint).
fn filled_at(h: &Harness, fill: egui::Color32, at: (i32, i32)) -> bool {
    fn rects(s: &egui::Shape, out: &mut Vec<egui::epaint::RectShape>) {
        match s {
            egui::Shape::Rect(r) => out.push(r.clone()),
            egui::Shape::Vec(v) => v.iter().for_each(|s| rects(s, out)),
            _ => {}
        }
    }
    let mut all = Vec::new();
    for c in &h.shapes {
        rects(&c.shape, &mut all);
    }
    all.iter().any(|s| s.fill == fill && s.rect.contains(Pos2::new(at.0 as f32, at.1 as f32)))
}

/// Files dragged by another program (Explorer) over a folder's item of a
/// listing go into that folder, as a drag in FileR has it: the drag shows
/// so over it (a move within the volume, a copy with Ctrl), the item tinted
/// while it is over it, and the drop moves them in; `d.` (#592) as any
/// other. Over a file, and past the items, into the listing's folder as
/// before. Over the folder dragged itself, or one being worked on, nothing
/// shown and nothing done. Before, into the listing's folder over any item
/// (#604).
#[test]
fn a_drop_from_another_program_on_a_folders_item_goes_into_it() {
    use crate::fsutil::verbatim;
    use crate::shell::fake::Data;
    use crate::shell::{test_step, Step};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    use windows::Win32::System::SystemServices::MK_CONTROL;
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["d.\\", "sub\\", "w.txt", "y.txt", "z.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 5);
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let (tint, lit) = (h.app.pal.accent.gamma_multiply(0.35), h.app.pal.accent.gamma_multiply(0.5));
    let r = h.app.panel_rect(id);
    let past = (item_at(&h, "sub").0, (r.bottom() - 80.0) as i32);
    let all = 7;
    // z.txt over sub, coming in past the items (where it is already).
    let (data, _) = Data::of(vec![dir.join("z.txt")], None);
    assert_eq!(test_step(&target, &data, Step::Enter(0, past), all), DROPEFFECT_NONE.0, "past the items: the folder it is in");
    h.step(Vec::new());
    h.step(Vec::new());
    let sub = item_at(&h, "sub");
    assert_eq!(test_step(&target, &data, Step::Over(0, sub), all), DROPEFFECT_MOVE.0, "over sub: moved into it");
    h.step(Vec::new());
    assert!(filled_at(&h, tint, sub) && filled_at(&h, lit, sub), "sub tinted");
    let file = item_at(&h, "w.txt");
    assert_eq!(test_step(&target, &data, Step::Over(0, file), all), DROPEFFECT_NONE.0, "over a file: the folder it is in");
    h.step(Vec::new());
    assert!(!filled_at(&h, tint, sub) && !filled_at(&h, tint, file), "nothing tinted");
    assert_eq!(test_step(&target, &data, Step::Over(MK_CONTROL.0, file), all), DROPEFFECT_COPY.0, "over a file, Ctrl");
    assert_eq!(test_step(&target, &data, Step::Over(MK_CONTROL.0, sub), all), DROPEFFECT_COPY.0, "over sub, Ctrl");
    h.step(Vec::new());
    assert_eq!(test_step(&target, &data, Step::Drop(0, sub), all), DROPEFFECT_COPY.0, "dropped");
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dir.join("sub").join("z.txt").exists()), "moved into sub");
    assert!(!dir.join("z.txt").exists(), "moved, not copied");
    assert!(!filled_at(&h, tint, sub), "no longer tinted");
    // Into d., by its exact name.
    let (data, _) = Data::of(vec![dir.join("y.txt")], None);
    test_step(&target, &data, Step::Enter(0, past), all);
    h.step(Vec::new());
    h.step(Vec::new());
    let dot = item_at(&h, "d.");
    assert_eq!(test_step(&target, &data, Step::Over(0, dot), all), DROPEFFECT_MOVE.0, "over d.");
    assert_eq!(test_step(&target, &data, Step::Drop(0, dot), all), DROPEFFECT_COPY.0);
    let moved = verbatim(&dir.join("d.").join("y.txt")).into_owned();
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && moved.exists()), "moved into d.");
    assert!(!dir.join("y.txt").exists() && !dir.join("d").exists(), "not into d");
    // sub over itself, and w.txt over sub being worked on: nothing.
    let (data, _) = Data::of(vec![dir.join("sub")], None);
    assert_eq!(test_step(&target, &data, Step::Enter(MK_CONTROL.0, past), all), DROPEFFECT_COPY.0, "past the items, Ctrl");
    h.step(Vec::new());
    h.step(Vec::new());
    let sub = item_at(&h, "sub");
    assert_eq!(test_step(&target, &data, Step::Over(MK_CONTROL.0, sub), all), DROPEFFECT_NONE.0, "sub over itself");
    h.step(Vec::new());
    assert!(!filled_at(&h, tint, sub), "sub over itself: not tinted");
    assert_eq!(test_step(&target, &data, Step::Drop(MK_CONTROL.0, sub), all), DROPEFFECT_NONE.0);
    crate::ops::set_busy_here(Some(vec![(dir.join("sub"), 0.5, crate::ops::Role::Target)]));
    let (data, _) = Data::of(vec![dir.join("w.txt")], None);
    test_step(&target, &data, Step::Enter(MK_CONTROL.0, past), all);
    h.step(Vec::new());
    h.step(Vec::new());
    let busy = test_step(&target, &data, Step::Over(MK_CONTROL.0, sub), all);
    let dropped = test_step(&target, &data, Step::Drop(MK_CONTROL.0, sub), all);
    for _ in 0..5 {
        h.step(Vec::new());
    }
    crate::ops::set_busy_here(None);
    assert_eq!((busy, dropped), (DROPEFFECT_NONE.0, DROPEFFECT_NONE.0), "sub being worked on");
    for _ in 0..5 {
        h.step(Vec::new());
    }
    let mut left: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
    left.sort();
    assert_eq!(left, ["d.", "sub", "w.txt"], "nothing done");
    assert_eq!(std::fs::read_dir(dir.join("sub")).unwrap().count(), 1, "nothing into sub but z.txt");
    std::fs::remove_dir_all(verbatim(&dir.join("d."))).unwrap();
}

/// While a dialog asks, no item under it takes a drag from another program
/// (as a drag in FileR has it): not tinted, the drop going into the
/// listing's folder as before #604, not into a folder unseen.
#[test]
fn a_drop_from_another_program_goes_into_no_item_under_a_dialog() {
    use crate::app::Confirm;
    use crate::shell::fake::Data;
    use crate::shell::{test_step, Step};
    use windows::Win32::System::Ole::DROPEFFECT_MOVE;
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["from\\", "from\\a.txt", "sub\\", "w.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let tint = h.app.pal.accent.gamma_multiply(0.35);
    let sub = item_at(&h, "sub");
    h.app.open_confirm(Confirm { paths: vec![dir.join("w.txt")], permanent: false, bookmark: None, not_trashed: None });
    h.settle_dialog();
    let (data, _) = Data::of(vec![dir.join("from").join("a.txt")], None);
    test_step(&target, &data, Step::Enter(0, sub), 7);
    h.step(Vec::new());
    h.step(Vec::new());
    assert_eq!(test_step(&target, &data, Step::Over(0, sub), 7), DROPEFFECT_MOVE.0, "into the listing's folder");
    h.step(Vec::new());
    assert!(!filled_at(&h, tint, sub), "not tinted");
    test_step(&target, &data, Step::Drop(0, sub), 7);
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dir.join("a.txt").exists()), "moved into the listing's folder");
    assert!(!dir.join("sub").join("a.txt").exists(), "not into sub");
}

/// As in the details, files dragged by another program over a folder's
/// tile go into that folder, the tile tinted meanwhile (#604).
#[test]
fn a_drop_from_another_program_on_a_folders_tile_goes_into_it() {
    use crate::shell::fake::Data;
    use crate::shell::{test_step, Step};
    use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_MOVE, DROPEFFECT_NONE};
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["sub\\", "z.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().set_view(crate::settings::ViewMode::LargeIcons);
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let target = crate::shell::test_target(&h.app.os_drops, &h.ctx);
    let tint = h.app.pal.accent.gamma_multiply(0.35);
    let r = h.app.panel_rect(id);
    let past = (item_at(&h, "sub").0, (r.bottom() - 80.0) as i32);
    let (data, _) = Data::of(vec![dir.join("z.txt")], None);
    assert_eq!(test_step(&target, &data, Step::Enter(0, past), 7), DROPEFFECT_NONE.0, "past the tiles: the folder it is in");
    h.step(Vec::new());
    h.step(Vec::new());
    let sub = item_at(&h, "sub");
    assert_eq!(test_step(&target, &data, Step::Over(0, sub), 7), DROPEFFECT_MOVE.0, "over sub: moved into it");
    h.step(Vec::new());
    assert!(filled_at(&h, tint, sub), "sub tinted");
    let file = item_at(&h, "z.txt");
    assert_eq!(test_step(&target, &data, Step::Over(0, file), 7), DROPEFFECT_NONE.0, "over a file: the folder it is in");
    assert_eq!(test_step(&target, &data, Step::Over(0, sub), 7), DROPEFFECT_MOVE.0);
    assert_eq!(test_step(&target, &data, Step::Drop(0, sub), 7), DROPEFFECT_COPY.0);
    assert!(step_for(&mut h, 5.0, |h| h.app.jobs.is_empty() && dir.join("sub").join("z.txt").exists()), "moved into sub");
    assert!(!dir.join("z.txt").exists(), "moved");
}

/// The menu of an item the shell would take for another (`x.`, #592) is
/// FileR's own items alone: cutting, copying, copying the path, renaming
/// (as the user is told to do first), deleting; that of the empty area in
/// it, pasting, a new folder and copying the path (#596). Before, no menu
/// came. They run as FileR's commands. `x` has the shell's, as before.
#[test]
fn the_menu_of_an_item_the_shell_takes_for_another_has_filers_own_items() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["x\\", "x.\\", "x.\\in.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    let menu = |h: &Harness| match &h.app.overlay.popup {
        Some(crate::app::Popup::Context { token, items, .. }) => Some((*token, items.iter().map(|i| i.verb.clone()).collect::<Vec<_>>())),
        _ => None,
    };
    let own = |ids: &[&str]| -> Option<(u64, Vec<String>)> {
        Some((crate::app::OWN_MENU, ids.iter().map(|id| if id.is_empty() { String::new() } else { format!("{}{id}", crate::ui_popups::OWN_VERB) }).collect()))
    };
    let choose = |h: &mut Harness, name: &str| {
        let t = h.app.tab_mut();
        t.sel.set.clear();
        t.sel.set.insert(dir.join(name));
    };
    choose(&mut h, "x.");
    h.app.exec(Cmd::ContextMenu);
    assert!(h.app.pending_menu.is_none(), "the shell asked for a menu of x.");
    assert_eq!(menu(&h), own(&["cut", "copy", "copy_path", "", "rename", "delete"]));
    // The first item, run as FileR's: x. cut for FileR alone (#592).
    h.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(menu(&h), None, "still open");
    assert_eq!(h.app.clipboard, Some((vec![dir.join("x.")], true)));
    // Renaming, found by its name.
    h.app.exec(Cmd::ContextMenu);
    h.step(Vec::new());
    h.step(vec![Event::Text(crate::i18n::tr("cmd.rename"))]);
    h.key(egui::Key::Enter, Modifiers::NONE);
    assert_eq!(menu(&h), None, "still open");
    assert_eq!(h.app.tab().renaming.as_ref().map(|r| r.path.clone()), Some(dir.join("x.")), "not renaming x.");
    h.app.tab_mut().renaming = None;
    // The empty area of x.
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.join("x."));
    h.wait_listed(id, 1);
    h.app.tab_mut().sel.set.clear();
    h.app.exec(Cmd::ContextMenu);
    assert!(h.app.pending_menu.is_none(), "the shell asked for a menu of x.'s empty area");
    assert_eq!(menu(&h), own(&["paste", "new_folder", "", "copy_path"]));
    h.key(egui::Key::Escape, Modifiers::NONE);
    assert_eq!(menu(&h), None);
    // x as before.
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    choose(&mut h, "x");
    h.app.exec(Cmd::ContextMenu);
    assert_eq!(menu(&h), None);
    let (token, ..) = h.app.pending_menu.take().expect("the menu of x asked for");
    h.app.menus.close(token);
}

/// A path typed with a name ending in a dot that is not there (`w.` where
/// `w` is) is told as not found, not as one to rename first: there is
/// nothing to rename (#596). One that is there is told to be renamed
/// first, as before (#592).
#[test]
fn a_typed_name_ending_in_a_dot_that_is_not_there_is_told_as_not_found() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["w\\", "w\\in.txt", "f.txt."]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    // As the address bar (the GoTo palette) goes to what was typed.
    let told = |h: &mut Harness, typed: PathBuf| {
        h.app.when_folder(typed, |s, p| s.tab_mut().navigate(p), |s, p| s.open_file(&p));
        assert!(step_for(h, 5.0, |h| h.app.overlay.toast.is_some()), "nothing told");
        h.app.overlay.toast.take().map(|(m, e, _)| (m, e))
    };
    let w = dir.join("w.");
    assert_eq!(told(&mut h, w.clone()), Some((crate::i18n::trf("error.missing_as_named", &[("path", &w.display())]), true)));
    assert_eq!(h.app.tab().path, dir, "gone into w");
    let f = dir.join("f.txt.");
    assert_eq!(told(&mut h, f), Some((crate::i18n::trf("error.shell_name", &[("name", &"f.txt.")]), true)));
}

/// An item named as a device alone (`nul`, `CON`, made otherwise) is not
/// handed to the shell, nor one in a folder so named (#608): the shell takes
/// no item by such a name (its menu does not come, Properties of `nul` show
/// the device's), and other programs take `nul` for the device NUL. As for
/// a name ending in a dot (#592, #596): FileR's own menu, told why, copied
/// for FileR alone and pasted itself. A folder so named typed is gone into
/// (Win32 took `nul` for the device, no folder); one not there is told as
/// not found. One with an extension (`CON.txt`) is handed as before.
#[test]
fn an_item_named_as_a_device_is_not_handed_to_the_shell() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["CON\\", "CON\\in.txt", "nul", "CON.txt", "q\\", "q\\nul\\", "q\\nul\\in.txt", "e\\", "old.txt"]);
    let on_clipboard = || crate::platform::TEST_CLIPBOARD.with(|c| c.borrow().clone());
    crate::platform::TEST_CLIPBOARD.with(|c| *c.borrow_mut() = Some((vec![dir.join("old.txt")], false)));
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 6);
    let device = |name: &str| Some((crate::i18n::trf("error.shell_device_name", &[("name", &name)]), true));
    let toast = |h: &mut Harness| h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
    let own_menu = |h: &mut Harness| matches!(h.app.overlay.popup.take(), Some(crate::app::Popup::Context { token: crate::app::OWN_MENU, .. }));
    let choose = |h: &mut Harness, name: &str| {
        let t = h.app.tab_mut();
        t.sel.set.clear();
        t.sel.set.insert(dir.join(name));
        assert_eq!(h.app.tab().targets(), [dir.join(name)]);
    };
    choose(&mut h, "nul");
    h.app.open_context_menu(id, false);
    assert!(h.app.pending_menu.is_none(), "a menu asked for nul");
    assert_eq!(toast(&mut h), device("nul"));
    assert!(own_menu(&mut h), "FileR's own menu");
    h.app.exec(Cmd::Properties);
    assert_eq!(toast(&mut h), device("nul"), "Properties");
    h.app.open_file(&dir.join("nul"));
    assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_some() || h.app.state.recents.contains(&dir.join("nul"))));
    assert_eq!(toast(&mut h), device("nul"), "opened");
    // Copied for FileR alone, pasted itself; the system clipboard emptied.
    h.app.exec(Cmd::Copy);
    assert_eq!(toast(&mut h), Some((crate::i18n::trf("status.copied_in_filer_device", &[("count", &1), ("name", &"nul")]), true)));
    assert_eq!(on_clipboard(), None, "on the system clipboard");
    assert_eq!(h.app.clipboard, Some((vec![dir.join("nul")], false)));
    // CON.txt as before.
    choose(&mut h, "CON.txt");
    h.app.open_context_menu(id, false);
    let (token, ..) = h.app.pending_menu.take().expect("the menu of CON.txt asked for");
    h.app.menus.close(token);
    assert_eq!(toast(&mut h), None);
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.join("e"));
    h.wait_listed(id, 0);
    h.app.exec(Cmd::Paste);
    let pasted = crate::fsutil::verbatim(&dir.join("e").join("nul")).into_owned();
    assert!(step_for(&mut h, 10.0, |h| h.app.jobs.is_empty() && pasted.exists()), "pasted");
    assert_eq!(std::fs::read_to_string(&pasted).unwrap(), "nul", "nul itself");
    // In CON: its empty area, an item in it, cut for FileR alone.
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.join("CON"));
    h.wait_listed(id, 1);
    h.app.tab_mut().sel.set.clear();
    h.app.open_context_menu(id, true);
    assert!(h.app.pending_menu.is_none(), "a menu asked for CON's empty area");
    assert_eq!(toast(&mut h), device("CON"));
    assert!(own_menu(&mut h), "FileR's own menu of CON's empty area");
    choose(&mut h, "CON\\in.txt");
    h.app.open_context_menu(id, false);
    assert!(h.app.pending_menu.is_none(), "a menu asked for an item in CON");
    assert_eq!(toast(&mut h), device("CON"));
    assert!(own_menu(&mut h));
    h.app.exec(Cmd::Cut);
    assert_eq!(toast(&mut h), Some((crate::i18n::trf("status.cut_in_filer_device", &[("count", &1), ("name", &"CON")]), true)));
    // Typed, as the address bar goes to it.
    let q_nul = dir.join("q").join("nul");
    h.app.when_folder(q_nul.clone(), |s, p| s.tab_mut().navigate(p), |s, p| s.open_file(&p));
    assert!(step_for(&mut h, 5.0, |h| h.app.tab().path == q_nul || h.app.overlay.toast.is_some()), "nothing done");
    let told = toast(&mut h);
    assert_eq!(h.app.tab().path, q_nul, "not gone into the folder nul: {told:?}");
    h.wait_listed(id, 1);
    let missing = dir.join("q").join("con");
    h.app.when_folder(missing.clone(), |s, p| s.tab_mut().navigate(p), |s, p| s.open_file(&p));
    assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_some()), "nothing told");
    assert_eq!(toast(&mut h), Some((crate::i18n::trf("error.missing_device_named", &[("path", &missing.display())]), true)));
    assert_eq!(h.app.tab().path, q_nul);
}

/// An item in a folder named as a device alone (`AUX\in.txt`) is opened
/// by the shell, and a terminal started in a folder in it (#610), where
/// Win32 takes `nul` alone ending a path for a device (Windows 11): the
/// shell opens it by its path, as in any folder. Not in the folder itself,
/// nor an item in `nul`; elsewhere (Windows of before), as before. Its menu
/// stays FileR's own (the shell takes no item by such a name).
#[test]
fn an_item_in_a_folder_named_as_a_device_is_opened() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["AUX\\", "AUX\\in.txt", "AUX\\sub\\", "q\\", "q\\nul\\", "q\\nul\\in.txt"]);
    let opened = !crate::platform::devices_end_paths();
    let device = |name: &str| Some((crate::i18n::trf("error.shell_device_name", &[("name", &name)]), true));
    let toast = |h: &mut Harness| h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
    let id = h.app.panels[0].id;
    let aux = dir.join("AUX");
    h.app.panel_mut(id).unwrap().tab_mut().navigate(aux.clone());
    h.wait_listed(id, 2);
    let in_aux = aux.join("in.txt");
    h.app.open_file(&in_aux);
    assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_some() || h.app.state.recents.contains(&in_aux)));
    assert_eq!(toast(&mut h), if opened { None } else { device("AUX") }, "opened");
    assert_eq!(h.app.state.recents.contains(&in_aux), opened);
    let t = h.app.tab_mut();
    t.sel.set.clear();
    t.sel.set.insert(in_aux.clone());
    h.app.open_context_menu(id, false);
    assert!(h.app.pending_menu.is_none(), "a menu asked for an item in AUX");
    assert_eq!(toast(&mut h), device("AUX"));
    h.app.overlay.popup = None;
    // A terminal: in AUX itself not, in a folder in it.
    h.app.exec(Cmd::OpenConsole);
    assert_eq!(toast(&mut h), device("AUX"), "a terminal in AUX");
    h.app.panel_mut(id).unwrap().tab_mut().navigate(aux.join("sub"));
    h.wait_listed(id, 0);
    h.app.exec(Cmd::OpenConsole);
    assert_eq!(toast(&mut h), if opened { None } else { device("AUX") }, "a terminal in AUX\\sub");
    // In nul, not.
    let in_nul = dir.join("q").join("nul").join("in.txt");
    h.app.open_file(&in_nul);
    assert!(step_for(&mut h, 5.0, |h| h.app.overlay.toast.is_some() || h.app.state.recents.contains(&in_nul)));
    assert_eq!(toast(&mut h), device("nul"), "opened in nul");
}

/// Items other programs would take for others (`dragme.`, #592) are not
/// handed to them as the drag leaves the window: the drag stays FileR's,
/// told why, and goes on back in the window, as one handed and brought back
/// does (#596). Before, it ended as soon as the pointer left the window.
/// The button is held for the test (`TEST_PRIMARY_DOWN`): the user's mouse
/// is not pressed, nor anything handed to Windows' drag and drop. So too
/// one named as a device alone (`nul`): other programs take the device NUL
/// for it, and the shell no item (#608); before, the drag failed as it left
/// the window. Moved, as within a volume: the volume of `nul` was asked of
/// Win32 as the device NUL's, and it was copied.
#[test]
fn a_drag_of_an_item_other_programs_would_take_for_another_stays_in_filer() {
    for (name, why) in [("dragme.", "error.shell_name"), ("nul", "error.shell_device_name")] {
        drag_stays_in_filer(name, why);
    }
}

/// A drag of the file `name` out of the window and back onto a folder (see
/// `a_drag_of_an_item_other_programs_would_take_for_another_stays_in_filer`),
/// told why with the text `why`.
fn drag_stays_in_filer(name: &str, why: &str) {
    use crate::app::{HEADER_H, TITLE_H, TOOLBAR_H};
    let win = crate::platform::ButtonTestWindow::new();
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["into\\", name]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 2);
    h.app.hwnd = win.0;
    crate::platform::TEST_PRIMARY_DOWN.with(|d| d.set(Some(true)));
    let r = h.app.panel_rect(id);
    let top = r.top() + TITLE_H + TOOLBAR_H + HEADER_H;
    let row_h = h.app.row_h(16.0);
    let pitch = row_h + h.ctx.style().spacing.item_spacing.y;
    // The folder first, then the file.
    let folder = Pos2::new(r.left() + 120.0, top + row_h / 2.0);
    let file = Pos2::new(r.left() + 120.0, top + pitch + row_h / 2.0);
    h.move_to(file);
    h.button(true);
    for k in 1..=12 {
        h.move_to(file + Vec2::new(0.0, 6.0 * k as f32));
    }
    let dragged = egui::DragAndDrop::has_any_payload(&h.ctx);
    let outside = Pos2::new(r.left() + 120.0, 760.0);
    for _ in 0..4 {
        h.move_to(outside);
    }
    let kept = egui::DragAndDrop::has_any_payload(&h.ctx);
    let toast = h.app.overlay.toast.take().map(|(m, e, _)| (m, e));
    for k in 1..=12 {
        h.move_to(outside + (folder - outside) * (k as f32 / 12.0));
    }
    let back = egui::DragAndDrop::has_any_payload(&h.ctx);
    h.button(false);
    crate::platform::TEST_PRIMARY_DOWN.with(|d| d.set(None));
    let moved = crate::fsutil::verbatim(&dir.join("into").join(name)).into_owned();
    let dropped = step_for(&mut h, 10.0, |h| h.app.jobs.is_empty() && moved.exists());
    let left = crate::fsutil::verbatim(&dir.join(name)).exists();
    h.app.hwnd = 0;
    drop(h);
    drop(win);
    assert!(dragged, "{name}: not dragged");
    assert!(kept, "{name}: the drag ended as it left the window");
    assert_eq!(toast, Some((crate::i18n::trf(why, &[("name", &name)]), true)), "{name}");
    assert!(back, "{name}: the drag did not go on back in the window");
    assert!(dropped, "{name}: not moved into the folder");
    assert!(!left, "{name}: copied, not moved: left where it was");
}

/// The extensions are probed on an item the shell is handed: of `x.` it
/// gives no menu (#592), so the next file (`y.txt`); in a folder it is not
/// handed (`d.`), the temporary folder's empty area (#596). Before, the
/// probe was of `x.` and found nothing.
#[test]
fn extensions_are_probed_on_an_item_the_shell_is_handed() {
    let mut h = Harness::new();
    let dir = h.dir.0.clone();
    make_exactly(&dir, &["d.\\", "d.\\in.txt", "x.", "y.txt"]);
    let id = h.app.panels[0].id;
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.clone());
    h.wait_listed(id, 3);
    h.app.ext_scan = Some(std::sync::Arc::new(Vec::new()));
    h.app.tab_mut().sel.set.insert(dir.join("x."));
    h.app.probe_extensions();
    assert_eq!(h.app.ext_sample.as_deref(), Some("y.txt"));
    h.app.panel_mut(id).unwrap().tab_mut().navigate(dir.join("d."));
    h.wait_listed(id, 1);
    h.app.probe_extensions();
    let temp: PathBuf = std::env::temp_dir().components().collect();
    assert_eq!(h.app.ext_sample, Some(crate::fsutil::display_name(&temp)));
}
