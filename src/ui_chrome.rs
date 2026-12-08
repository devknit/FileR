//! Window chrome: title row with per-panel tab strips, window buttons,
//! splitters, resize borders and the Quick Access sidebar.

use crate::app::{Act, App, Popup, TITLE_H};
use crate::commands::Cmd;
use crate::fsutil::{self, Entry};
use crate::i18n::tr;
use crate::icons;
use crate::layout::Splitter;
use crate::tab::DragPaths;
use crate::theme::glyph;
use crate::widgets::{self, paint_glyph, paint_icon_button};
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, PointerButton, Pos2, Rect, ResizeDirection, Sense, Stroke, TextureId, Ui, Vec2};
use std::path::{Path, PathBuf};

const CONTROL_W: f32 = 46.0;
/// Tab widths: tabs narrow to fit their strip, down to an icon alone.
const TAB_MAX_W: f32 = 190.0;
const TAB_MIN_W: f32 = 36.0;
/// Narrower than this, a tab shows its icon only (its name as a tooltip).
const TAB_NARROW_W: f32 = 64.0;
const TAB_GAP: f32 = 2.0;
const UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));

fn image(ui: &Ui, tex: Option<TextureId>, center: Pos2, side: f32) {
    if let Some(t) = tex {
        ui.painter().image(t, Rect::from_center_size(center, Vec2::splat(side)), UV, Color32::WHITE);
    }
}

impl App {
    pub fn draw(&mut self, ui: &mut Ui) {
        let full = ui.max_rect();
        let side_w = if self.sidebar_visible { self.sidebar_w } else { 0.0 };
        let side = Rect::from_min_size(full.min, Vec2::new(side_w, full.height()));
        let content = Rect::from_min_max(Pos2::new(full.left() + side_w, full.top()), full.max);

        let mut panels = Vec::new();
        let mut splitters = Vec::new();
        self.root.layout(content, &mut Vec::new(), &mut panels, &mut splitters);
        self.panel_rects = panels.clone();

        for (id, r) in &panels {
            let top = r.top() <= content.top() + 0.5;
            let left_reserve = top && !self.sidebar_visible && r.left() <= content.left() + 0.5;
            let controls = top && r.right() >= content.right() - 0.5;
            // Each panel in a Ui of its own (by the panel's id): the widgets
            // of one panel (the status bar shown only on the active one)
            // must not shift the automatic ids of the next, or a drag that
            // activates a panel would lose its widget at once.
            let mut pui = ui.new_child(egui::UiBuilder::new().max_rect(*r).id_salt(("panel", *id)));
            self.draw_panel(&mut pui, *id, *r, left_reserve, controls);
        }
        if self.sidebar_visible {
            self.draw_sidebar(ui, side);
            self.sidebar_resizer(ui, side);
        }
        self.draw_splitters(ui, &splitters);
        self.tab_drop_targets(ui);
        self.resize_borders(ui, full);
    }

    /// While a tab is dragged: show the guides of the panel under the
    /// pointer, highlight where the tab would land and apply the drop when
    /// the button is released. Elsewhere in the window the tab joins the
    /// strip of the panel under the pointer (the nearest one over the
    /// sidebar); only outside every window does it open in a window of its
    /// own.
    fn tab_drop_targets(&mut self, ui: &mut Ui) {
        use crate::tab::TabZone;
        let ctx = ui.ctx().clone();
        let Some(drag) = self.wins.tab_drag.map(|d| d.drag) else { return };
        // Only the window under the pointer shows where the tab would land.
        let Some(pos) = self.tab_drag_local(&ctx) else { return };
        let p = self.pal;
        let target = self.panel_rects.iter().find(|(_, r)| r.contains(pos)).copied().or_else(|| {
            self.panel_rects.iter().copied().min_by(|(_, a), (_, b)| a.distance_sq_to_pos(pos).total_cmp(&b.distance_sq_to_pos(pos)))
        });
        let mut zone_rect = None;
        let mut strip_mark = None;
        let mut drop = None;
        let mut shown: Vec<Guide> = Vec::new();
        let mut hit = None;
        let title_h = self.title_h();
        if let Some((pid, r)) = target {
            if pos.y < r.top() + title_h {
                let (start, w, n) = self.strips.get(&pid).copied().unwrap_or((r.left(), 150.0, 0));
                let i = (((pos.x - start) / (w + 2.0)) + 0.5).floor().clamp(0.0, n as f32) as usize;
                let x = start + i as f32 * (w + 2.0) - 1.0;
                zone_rect = Some(Rect::from_min_max(Pos2::new(x - 1.5, r.top() + 6.0), Pos2::new(x + 1.5, r.top() + title_h)));
                drop = Some((pid, TabZone::Strip(i)));
            }
            shown = self.tab_guides_of(pid);
            if drop.is_none() {
                if let Some(g) = shown.iter().find(|g| g.rect.contains(pos)) {
                    hit = Some(g.zone);
                    let content = self.content_rect();
                    let body = Rect::from_min_max(Pos2::new(r.left(), r.top() + title_h), r.max);
                    let half = |area: Rect, zone: TabZone| match zone {
                        TabZone::Left | TabZone::WindowLeft => Rect::from_min_max(area.min, Pos2::new(area.center().x, area.bottom())),
                        TabZone::Right | TabZone::WindowRight => Rect::from_min_max(Pos2::new(area.center().x, area.top()), area.max),
                        TabZone::Top | TabZone::WindowTop => Rect::from_min_max(area.min, Pos2::new(area.right(), area.center().y)),
                        TabZone::Bottom | TabZone::WindowBottom => Rect::from_min_max(Pos2::new(area.left(), area.center().y), area.max),
                        _ => area,
                    };
                    let area = if matches!(g.zone, TabZone::WindowLeft | TabZone::WindowRight | TabZone::WindowTop | TabZone::WindowBottom) { content } else { body };
                    zone_rect = Some(half(area, g.zone).shrink(4.0));
                    drop = Some((pid, g.zone));
                }
            }
            if drop.is_none() {
                // Away from the guides: the whole panel is lit, and the tab
                // goes at the end of its strip, or stays where it is in its
                // own panel.
                let (start, w, n) = self.strips.get(&pid).copied().unwrap_or((r.left(), 150.0, 0));
                let i = if pid == drag.panel { drag.index } else { n };
                let x = start + i as f32 * (w + 2.0) - 1.0;
                strip_mark = Some(Rect::from_min_max(Pos2::new(x - 1.5, r.top() + 6.0), Pos2::new(x + 1.5, r.top() + title_h)));
                zone_rect = Some(Rect::from_min_max(Pos2::new(r.left(), r.top() + title_h), r.max).shrink(4.0));
                drop = Some((pid, TabZone::Strip(i)));
            }
        }
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("tab_drop")));
        for zr in [zone_rect, strip_mark].into_iter().flatten() {
            painter.rect_filled(zr, widgets::radius(self.opts.round_corners, 6), p.accent.gamma_multiply(0.35));
            painter.rect_stroke(zr, widgets::radius(self.opts.round_corners, 6), Stroke::new(1.5_f32, p.accent), egui::StrokeKind::Inside);
        }
        self.draw_tab_guides(&ctx, &shown, hit);
        // Over this window the dragged tab is drawn as a tab (a window that
        // followed the pointer turns see-through meanwhile).
        self.draw_dragged_tab(&ctx, drag, pos);
        // A strip that leaves out the dragged tab counts its places without
        // it; `drop_tab` counts them with it.
        if let (Some((pid, TabZone::Strip(i))), Some((hp, hi))) = (drop, self.dragged_tab_hidden(&ctx)) {
            if pid == hp && i > hi {
                drop = Some((pid, TabZone::Strip(i + 1)));
            }
        }
        // Applied on release (see `tab_drag_tick`).
        self.wins.tab_drop = drop;
    }

    /// The tab left out of its strip while it is dragged (panel, index):
    /// the strip shows where it would go, as for a tab from another window.
    /// Kept while it is copied, or while its window follows the pointer.
    fn dragged_tab_hidden(&self, ctx: &egui::Context) -> Option<(u64, usize)> {
        let td = self.wins.tab_drag?;
        let copy = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
        (td.floating.is_none() && !copy).then_some((td.drag.panel, td.drag.index))
    }

    /// The area all panels share.
    fn content_rect(&self) -> Rect {
        self.panel_rects.iter().map(|(_, r)| *r).reduce(|a, b| a.union(b)).unwrap_or(Rect::NOTHING)
    }

    /// The drop guides of a panel (see `tab_guides`), the upper ones below
    /// a strip taller with a larger font (#544).
    pub(crate) fn tab_guides_of(&self, panel: u64) -> Vec<Guide> {
        let r = self.panel_rect(panel);
        tab_guides(r, self.content_rect(), self.root.parent_vertical(panel), matches!(self.root, crate::layout::Node::Leaf(_)), self.title_h() - TITLE_H)
    }

    /// The drop guides while a tab is dragged; the hovered one is lit.
    fn draw_tab_guides(&self, ctx: &egui::Context, guides: &[Guide], hit: Option<crate::tab::TabZone>) {
        use crate::tab::TabZone;
        let p = self.pal;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("tab_guides")));
        let round = self.opts.round_corners;
        for g in guides {
            let (zone, rect) = (g.zone, g.rect);
            let lit = hit == Some(zone);
            painter.rect_filled(rect, widgets::radius(round, 8), p.bg);
            let border = if lit { p.accent } else { p.border };
            painter.add(egui::Shape::dashed_line(&rounded_outline(rect, if round { 8.0 } else { 0.0 }), Stroke::new(1.0_f32, border), 4.0, 3.0));
            let inner = rect.shrink(6.0);
            let gap = 6.0;
            let across = matches!(zone, TabZone::Left | TabZone::Right | TabZone::WindowLeft | TabZone::WindowRight);
            // Along a line: the parts in the order they sit, and which one is
            // where the tab goes.
            let sizes: Vec<(f32, bool)> = if g.between {
                vec![(0.25, false), (0.5, true), (0.25, false)]
            } else {
                let first = matches!(zone, TabZone::Left | TabZone::Top | TabZone::WindowLeft | TabZone::WindowTop);
                vec![(0.5, first), (0.5, !first)]
            };
            let total = if across { inner.width() } else { inner.height() } - gap * (sizes.len() as f32 - 1.0);
            let mut at = if across { inner.left() } else { inner.top() };
            for (share, target) in sizes {
                let len = total * share;
                let r = if across {
                    Rect::from_min_size(Pos2::new(at, inner.top()), Vec2::new(len, inner.height()))
                } else {
                    Rect::from_min_size(Pos2::new(inner.left(), at), Vec2::new(inner.width(), len))
                };
                at += len + gap;
                let fill = if target { p.accent.gamma_multiply(if lit { 0.55 } else { 0.3 }) } else { Color32::TRANSPARENT };
                let stroke = if target { p.accent } else { p.border };
                painter.rect(r, widgets::radius(round, 4), fill, Stroke::new(1.0_f32, stroke), egui::StrokeKind::Inside);
            }
        }
    }

    /// The dragged tab, drawn like a tab under the pointer, with what the
    /// drop does below it.
    fn draw_dragged_tab(&mut self, ctx: &egui::Context, drag: crate::tab::TabDrag, pos: Pos2) {
        let Some((title, path)) = self.panel(drag.panel).and_then(|pn| pn.tabs.get(drag.index)).map(|t| (t.title(), t.path.clone())) else { return };
        let p = self.pal;
        let round = self.opts.round_corners;
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("tab_drag_card")));
        let font = FontId::proportional(self.font_px());
        // Its name and what the drop does, each a line of the font: taller
        // with a larger one (#544).
        let grow = self.line_growth();
        let card = Rect::from_min_size(pos + Vec2::new(-95.0, 6.0), Vec2::new(190.0, 50.0 + grow * 2.0));
        let head = Rect::from_min_max(card.min, Pos2::new(card.right(), card.top() + 26.0 + grow));
        painter.rect(card, widgets::radius(round, 4), p.bg, Stroke::new(1.0_f32, p.border), egui::StrokeKind::Inside);
        painter.rect_filled(head.shrink(1.0), widgets::radius(round, 4), p.chrome);
        if let Some(t) = self.icons.item_icon(&icon_source(&path), small_icon_px(ctx.pixels_per_point())) {
            painter.image(t, Rect::from_center_size(Pos2::new(head.left() + 18.0, head.center().y), Vec2::splat(16.0)), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        }
        let text_r = Rect::from_min_max(Pos2::new(head.left() + 32.0, head.top()), Pos2::new(head.right() - 26.0, head.bottom()));
        let galley = painter.layout_no_wrap(title, font.clone(), p.text);
        painter.with_clip_rect(text_r).galley(Pos2::new(text_r.left(), head.center().y - galley.size().y / 2.0), galley, p.text);
        painter.text(Pos2::new(head.right() - 14.0, head.center().y), Align2::CENTER_CENTER, glyph::CLOSE, crate::theme::icon_font(10.0), p.text_dim);
        let copy = ctx.input(|i| i.modifiers.ctrl || i.modifiers.command);
        let label = if copy { tr("drag.copy") } else { tr("drag.move") };
        painter.text(Pos2::new(card.center().x, (head.bottom() + card.bottom()) / 2.0), Align2::CENTER_CENTER, label, FontId::proportional(self.font_px() - 1.0), p.text);
    }

    /// Tab strip of a panel (in the title row when the panel touches the top).
    /// Returns the active tab's rectangle when it is drawn.
    pub fn draw_tab_strip(&mut self, ui: &mut Ui, id: u64, rect: Rect, left_reserve: bool, controls: bool) -> Option<Rect> {
        let p = self.pal;
        let round = self.opts.round_corners;
        ui.painter().rect_filled(rect, 0.0, p.chrome);
        // A strip taller than at the default font size keeps its buttons in
        // its middle (the window's buttons stay at the top), and their menus
        // open as far above its bottom as there.
        let lower = (rect.height() - TITLE_H) / 2.0;
        let mut x = rect.left() + 4.0;
        if left_reserve {
            self.chrome_buttons(ui, Pos2::new(x, rect.top()), true);
            x += 70.0;
        }
        let right_reserved = if controls { CONTROL_W * 3.0 } else { 0.0 } + 34.0;
        let Some(panel) = self.panel(id) else { return None };
        let hidden = self.dragged_tab_hidden(ui.ctx()).filter(|(pid, _)| *pid == id).map(|(_, i)| i);
        let n = panel.tabs.len() - usize::from(hidden.is_some());
        // The tabs keep clear of the new-tab button, the tab list and the
        // window buttons: too many to fit, they scroll (the wheel over them,
        // or to the active tab when it changes).
        let strip_left = x;
        let avail = (rect.right() - right_reserved - x - 40.0).max(TAB_MIN_W);
        let tab_w = ((avail + TAB_GAP) / n.max(1) as f32 - TAB_GAP).clamp(TAB_MIN_W, TAB_MAX_W);
        let step = tab_w + TAB_GAP;
        let overflow = (n as f32 * step - TAB_GAP - avail).max(0.0);
        let titles: Vec<(String, PathBuf, bool, u64)> = panel.tabs.iter().map(|t| (t.title(), t.path.clone(), t.locked, t.id)).collect();
        let active_tab = panel.active;
        // Where the active tab sits among the tabs shown.
        let active_place = active_tab - usize::from(hidden.is_some_and(|h| h < active_tab));
        let clip = Rect::from_min_max(Pos2::new(strip_left, rect.top()), Pos2::new(strip_left + avail, rect.bottom()));
        let (mut scroll, last_active, last_n) = self.tab_scroll.get(&id).copied().unwrap_or((0.0, usize::MAX, 0));
        if overflow > 0.0 {
            if ui.rect_contains_pointer(clip) {
                let d = ui.input(|i| i.smooth_scroll_delta);
                scroll -= if d.x != 0.0 { d.x } else { d.y };
            }
            if active_tab != last_active || n != last_n {
                let at = active_place as f32 * step;
                scroll = scroll.min(at).max(at + tab_w - avail);
            }
        }
        let scroll = scroll.clamp(0.0, overflow);
        self.tab_scroll.insert(id, (scroll, active_tab, n));
        x -= scroll;
        let is_active_panel = id == self.active_panel;
        let mods = ui.input(|i| i.modifiers);
        let tab_top = rect.top() + 6.0;
        self.strips.insert(id, (x, tab_w, n));
        let mut active_rect = None;
        let narrow = tab_w < TAB_NARROW_W;
        // Tabs scrolled partly out of sight are cut at the strip's ends.
        let outer = ui;
        let mut sui = outer.new_child(egui::UiBuilder::new().max_rect(clip).id_salt(("tabs", id)));
        sui.set_clip_rect(clip.intersect(outer.clip_rect()));
        let ui = &mut sui;

        for (i, (title, path, locked, tab_id)) in titles.iter().enumerate() {
            if hidden == Some(i) {
                continue;
            }
            let tr_rect = Rect::from_min_size(Pos2::new(x, tab_top), Vec2::new(tab_w, rect.bottom() - tab_top));
            if !clip.intersects(tr_rect) {
                x += step;
                continue;
            }
            let resp = ui.interact(tr_rect, ui.id().with(("tab", id, i)), Sense::click_and_drag());
            let active = i == active_tab;
            if active {
                active_rect = Some(tr_rect);
                let r = if round { CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 } } else { CornerRadius::ZERO };
                ui.painter().rect_filled(tr_rect, r, p.bg);
            } else if resp.hovered() {
                ui.painter().rect_filled(tr_rect.shrink2(Vec2::new(1.0, 3.0)), widgets::radius(round, 6), p.hover);
            }
            let tex = self.icons.item_icon(&icon_source(path), small_icon_px(ui.ctx().pixels_per_point()));
            let icon_x = if narrow { tr_rect.center().x } else { tr_rect.left() + 18.0 };
            image(ui, tex, Pos2::new(icon_x, tr_rect.center().y), 16.0);
            let color = if active || resp.hovered() { p.text } else { p.text.gamma_multiply(0.75) };
            // A narrow tab has no room for its name or close button (Ctrl+W
            // or the middle button closes it); a locked one marks its icon.
            let close_resp = if narrow {
                if *locked {
                    let at = Pos2::new(icon_x + 8.0, tr_rect.center().y + 6.0);
                    let under = if active {
                        p.bg
                    } else if resp.hovered() {
                        p.hover
                    } else {
                        p.chrome
                    };
                    ui.painter().circle_filled(at, 6.0, under);
                    paint_glyph(ui, at, glyph::LOCK, 9.0, color);
                }
                None
            } else {
                let close_rect = Rect::from_center_size(Pos2::new(tr_rect.right() - 16.0, tr_rect.center().y), Vec2::splat(20.0));
                let text_rect = Rect::from_min_max(Pos2::new(tr_rect.left() + 32.0, tr_rect.top()), Pos2::new(close_rect.left() - 4.0, tr_rect.bottom()));
                widgets::paint_truncated(ui, text_rect, widgets::simple_job(title, FontId::proportional(self.font_px()), color), false);
                // A locked tab shows a lock where the close button would be.
                let close_resp = (!locked).then(|| ui.interact(close_rect, ui.id().with(("tabclose", id, i)), Sense::click()));
                match &close_resp {
                    None => paint_glyph(ui, close_rect.center(), glyph::LOCK, 11.0, color),
                    Some(c) if active || resp.hovered() || c.hovered() => {
                        if c.hovered() {
                            ui.painter().rect_filled(close_rect, widgets::radius(round, 4), p.hover);
                        }
                        paint_glyph(ui, close_rect.center(), glyph::CLOSE, 10.0, p.text);
                    }
                    Some(_) => {}
                }
                close_resp
            };
            let resp = if narrow { resp.on_hover_text(title) } else { resp };
            if resp.drag_started_by(PointerButton::Primary) && self.wins.tab_drag.is_none() {
                // From the window's top-left corner, for a window that follows the pointer.
                // Where the tab was pressed: the drag starts only once the
                // pointer has moved on from there.
                let pressed = ui.input(|inp| inp.pointer.press_origin()).or(resp.interact_pointer_pos());
                let grab = pressed.map_or(Vec2::new(120.0, 20.0), |p| p.to_vec2());
                let in_tab = pressed.map_or(Vec2::new(40.0, 14.0), |p| p - tr_rect.min);
                self.wins.tab_drag = Some(crate::wins::TabDragState { drag: crate::tab::TabDrag { panel: id, index: i }, grab, floating: None, in_tab });
            }
            if close_resp.is_some_and(|c| c.clicked()) || resp.middle_clicked() {
                self.acts.push(Act::CloseTab(id, i));
            } else if resp.clicked() {
                // A double click once the click before it is used up, so
                // that quick double clicks each toggle the lock.
                let double = self.tab_last_click.take() == Some(*tab_id) && widgets::double_clicked(&resp);
                self.tab_last_click = (!double).then_some(*tab_id);
                self.acts.push(Act::ActivateTab(id, i));
                if double {
                    self.acts.push(Act::Cmd(Cmd::ToggleTabLock));
                }
            } else if resp.secondary_clicked() {
                let pos = resp.interact_pointer_pos().unwrap_or(tr_rect.left_bottom());
                self.acts.push(Act::ActivateTab(id, i));
                self.acts.push(Act::Popup(Popup::TabMenu { panel: id, tab: i, pos, sel: 0, subs: Vec::new() }));
            }
            if resp.dnd_hover_payload::<DragPaths>().is_some() {
                crate::tab::set_drop_hint(ui.ctx(), Some(path.clone()));
                ui.painter().rect_filled(tr_rect, widgets::radius(round, 6), p.accent.gamma_multiply(0.35));
                if !active {
                    self.acts.push(Act::ActivateTab(id, i));
                }
            }
            if let Some(payload) = crate::tab::take_dropped_paths(&resp) {
                self.acts.push(Act::Drop(payload.0.clone(), path.clone(), mods));
            }
            if active && is_active_panel {
                ui.painter().hline(tr_rect.x_range().shrink(8.0), tr_rect.top() + 0.5, Stroke::new(1.5_f32, p.accent.gamma_multiply(0.0)));
            }
            x += step;
        }
        let ui = outer;
        // New tab: after the last tab, or at the strip's end while it scrolls.
        let plus = Rect::from_min_size(Pos2::new(x.min(strip_left + avail + TAB_GAP) + 4.0, tab_top + 2.0 + lower), Vec2::new(28.0, 26.0));
        let plus_resp = ui.interact(plus, ui.id().with(("plus", id)), Sense::click());
        paint_icon_button(ui, &p, plus, &plus_resp, glyph::ADD, true, false, round);
        if plus_resp.on_hover_text(tr("cmd.new_tab")).clicked() {
            self.acts.push(Act::NewTabIn(id));
        }

        // Right side: tab list and window controls
        let mut rx = rect.right();
        if controls {
            rx -= CONTROL_W * 3.0;
            self.window_controls(ui, Rect::from_min_max(Pos2::new(rx, rect.top()), Pos2::new(rect.right(), rect.top() + 32.0)));
        }
        let list_btn = Rect::from_min_size(Pos2::new(rx - 34.0, rect.top() + 5.0 + lower), Vec2::new(28.0, 26.0));
        let lr = ui.interact(list_btn, ui.id().with(("tablist", id)), Sense::click());
        paint_icon_button(ui, &p, list_btn, &lr, glyph::CHEVRON_DOWN, true, false, round);
        if lr.clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::TabList { panel: id, pos: list_btn.left_bottom() + Vec2::new(0.0, lower), sel: 0 }));
        }

        // Empty space drags the window.
        let drag = Rect::from_min_max(Pos2::new(plus.right() + 4.0, rect.top()), Pos2::new(list_btn.left() - 4.0, rect.bottom()));
        if drag.width() > 4.0 {
            let dr = ui.interact(drag, ui.id().with(("drag", id)), Sense::click_and_drag());
            self.title_rects.push(drag);
            if dr.drag_started_by(PointerButton::Primary) {
                self.acts.push(Act::StartDrag);
            }
            if widgets::double_clicked(&dr) {
                self.acts.push(Act::ToggleMaximize);
            }
            if dr.secondary_clicked() {
                let pos = dr.interact_pointer_pos().unwrap_or(drag.left_bottom());
                self.acts.push(Act::Popup(Popup::StripMenu { panel: id, pos, sel: 0, subs: Vec::new() }));
            }
        }
        active_rect
    }

    /// ≡ and sidebar toggle buttons.
    fn chrome_buttons(&mut self, ui: &mut Ui, origin: Pos2, compact: bool) {
        let p = self.pal;
        let round = self.opts.round_corners;
        // In the middle of the strip, as its other buttons (see `draw_tab_strip`).
        let lower = (self.title_h() - TITLE_H) / 2.0;
        let menu = Rect::from_min_size(origin + Vec2::new(4.0, 5.0 + lower), Vec2::new(28.0, 26.0));
        let mr = ui.interact(menu, ui.id().with("hamburger"), Sense::click());
        let open = matches!(self.overlay.popup, Some(Popup::Hamburger { .. }));
        paint_icon_button(ui, &p, menu, &mr, glyph::MENU, true, open, round);
        if mr.clicked() {
            self.acts.push(Act::Popup(Popup::Hamburger { pos: menu.left_bottom() + Vec2::new(0.0, 2.0 + lower), sel: 0, sub: None }));
        }
        let px = if compact { origin.x + 36.0 } else { origin.x + self.sidebar_w - 40.0 };
        let pane = Rect::from_min_size(Pos2::new(px, origin.y + 5.0 + lower), Vec2::new(28.0, 26.0));
        let pr = ui.interact(pane, ui.id().with("pane_toggle"), Sense::click());
        paint_icon_button(ui, &p, pane, &pr, glyph::PANE, true, false, round);
        if pr.on_hover_text(tr("cmd.toggle_quick_access")).clicked() {
            self.acts.push(Act::Cmd(Cmd::ToggleQuickAccess));
        }
    }

    fn window_controls(&mut self, ui: &mut Ui, rect: Rect) {
        let p = self.pal;
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        let items = [
            (glyph::MINIMIZE, 0),
            (if maximized { glyph::RESTORE } else { glyph::MAXIMIZE }, 1),
            (glyph::WINDOW_CLOSE, 2),
        ];
        for (g, k) in items {
            let r = Rect::from_min_size(Pos2::new(rect.left() + CONTROL_W * k as f32, rect.top()), Vec2::new(CONTROL_W, rect.height()));
            let resp = ui.interact(r, ui.id().with(("wc", k)), Sense::click());
            self.title_rects.push(r);
            if resp.hovered() {
                let fill = if k == 2 { Color32::from_rgb(0xC4, 0x2B, 0x1C) } else { p.hover };
                ui.painter().rect_filled(r, 0.0, fill);
            }
            let color = if k == 2 && resp.hovered() { Color32::WHITE } else { p.text };
            paint_glyph(ui, r.center(), g, 10.0, color);
            if resp.clicked() {
                match k {
                    0 => self.acts.push(Act::Cmd(Cmd::MinimizeWindow)),
                    1 => self.acts.push(Act::ToggleMaximize),
                    _ => self.acts.push(Act::Cmd(Cmd::CloseWindow)),
                }
            }
        }
    }

    fn draw_splitters(&mut self, ui: &mut Ui, splitters: &[Splitter]) {
        for s in splitters {
            ui.painter().rect_filled(s.rect.shrink2(if s.vertical { Vec2::new(0.0, 2.0) } else { Vec2::new(2.0, 0.0) }), 0.0, self.pal.chrome);
            let resp = ui.interact(s.rect, ui.id().with(("split", s.path.clone())), Sense::drag());
            if resp.dragged_by(PointerButton::Primary) || (resp.hovered() && !resp.dragged()) {
                ui.ctx().set_cursor_icon(if s.vertical { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal });
            }
            if resp.dragged_by(PointerButton::Primary) {
                if let Some(pos) = resp.interact_pointer_pos() {
                    let ratio = if s.vertical {
                        (pos.y - s.parent.top()) / s.parent.height()
                    } else {
                        (pos.x - s.parent.left()) / s.parent.width()
                    };
                    if let Some(r) = self.root.ratio_mut(&s.path) {
                        *r = ratio.clamp(0.1, 0.9);
                    }
                }
            }
        }
    }

    fn sidebar_resizer(&mut self, ui: &mut Ui, side: Rect) {
        let r = Rect::from_min_max(Pos2::new(side.right() - 2.0, side.top() + self.title_h()), Pos2::new(side.right() + 3.0, side.bottom()));
        let resp = ui.interact(r, ui.id().with("side_resize"), Sense::drag());
        if resp.dragged_by(PointerButton::Primary) || (resp.hovered() && !resp.dragged()) {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.dragged_by(PointerButton::Primary) {
            if let Some(pos) = resp.interact_pointer_pos() {
                self.sidebar_w = (pos.x - side.left()).clamp(140.0, 480.0);
            }
        }
    }

    fn resize_borders(&mut self, ui: &mut Ui, full: Rect) {
        let maximized = ui.ctx().input(|i| i.viewport().maximized.unwrap_or(false));
        if maximized || self.fullscreen {
            return;
        }
        let b = 5.0;
        let zones = [
            (Rect::from_min_max(full.min, Pos2::new(full.left() + b, full.bottom())), ResizeDirection::West, CursorIcon::ResizeWest),
            (Rect::from_min_max(Pos2::new(full.right() - b, full.top()), full.max), ResizeDirection::East, CursorIcon::ResizeEast),
            (Rect::from_min_max(full.min, Pos2::new(full.right(), full.top() + 3.0)), ResizeDirection::North, CursorIcon::ResizeNorth),
            (Rect::from_min_max(Pos2::new(full.left(), full.bottom() - b), full.max), ResizeDirection::South, CursorIcon::ResizeSouth),
            (Rect::from_min_size(full.min, Vec2::splat(8.0)), ResizeDirection::NorthWest, CursorIcon::ResizeNorthWest),
            (Rect::from_min_size(Pos2::new(full.right() - 8.0, full.top()), Vec2::splat(8.0)), ResizeDirection::NorthEast, CursorIcon::ResizeNorthEast),
            (Rect::from_min_size(Pos2::new(full.left(), full.bottom() - 8.0), Vec2::splat(8.0)), ResizeDirection::SouthWest, CursorIcon::ResizeSouthWest),
            (Rect::from_min_size(full.max - Vec2::splat(8.0), Vec2::splat(8.0)), ResizeDirection::SouthEast, CursorIcon::ResizeSouthEast),
        ];
        for (k, (r, dir, cursor)) in zones.into_iter().enumerate() {
            let resp = ui.interact(r, ui.id().with(("border", k)), Sense::drag());
            if resp.dragged_by(PointerButton::Primary) || (resp.hovered() && !resp.dragged()) {
                ui.ctx().set_cursor_icon(cursor);
            }
            if resp.drag_started_by(PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(dir));
            }
        }
    }

    // ------------------------------------------------------------ sidebar

    fn draw_sidebar(&mut self, ui: &mut Ui, side: Rect) {
        let p = self.pal;
        let round = self.opts.round_corners;
        ui.painter().rect_filled(side, 0.0, p.chrome);
        self.chrome_buttons(ui, side.min, false);
        let title_h = self.title_h();
        let drag = Rect::from_min_max(Pos2::new(side.left() + 36.0, side.top()), Pos2::new(side.right() - 44.0, side.top() + title_h));
        let dr = ui.interact(drag, ui.id().with("side_drag"), Sense::click_and_drag());
        self.title_rects.push(drag);
        if dr.drag_started_by(PointerButton::Primary) {
            self.acts.push(Act::StartDrag);
        }
        if widgets::double_clicked(&dr) {
            self.acts.push(Act::ToggleMaximize);
        }

        // Filter box: its line of the font in it at any font size (#544).
        let fb = Rect::from_min_size(Pos2::new(side.left() + 8.0, side.top() + title_h), Vec2::new(side.width() - 16.0, 26.0 + self.line_growth()));
        ui.painter().rect_filled(fb, widgets::radius(round, 5), p.bg);
        paint_glyph(ui, Pos2::new(fb.left() + 14.0, fb.center().y), glyph::SEARCH, 12.0, p.text_dim);
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(fb.left() + 26.0, fb.top() + 4.0), fb.max - Vec2::new(4.0, 2.0))));
        let te = fui.add(
            egui::TextEdit::singleline(&mut self.sidebar_filter)
                .frame(false)
                .hint_text(egui::RichText::new(tr("sidebar.filter")).color(p.text_dim))
                .desired_width(fb.width() - 34.0),
        );
        widgets::edit_menu(&te, &mut self.sidebar_filter, true);
        // Down goes from the filter to the first item it leaves.
        if te.has_focus() && ui.input_mut(|i| take_key(i, false, egui::Key::ArrowDown)) {
            te.surrender_focus();
            let first = self.side_rows.iter().find(|r| !matches!(r.key, SideKey::Header(_))).map(|r| r.key.clone());
            self.side_cursor = first.or_else(|| self.side_rows.first().map(|r| r.key.clone()));
            self.side_focus = true;
            self.side_scroll = true;
        }

        let body = Rect::from_min_max(Pos2::new(side.left(), fb.bottom() + 8.0), side.max);
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        bui.set_clip_rect(body);
        let q = self.sidebar_filter.trim().to_lowercase();
        let current = self.tab().path.clone();
        let mods = ui.input(|i| i.modifiers);
        // The list's row height: font size and the spacing option (File Pilot
        // applies spacing to the sidebar too).
        let row_h = (self.font_px() + 9.0 + self.opts.spacing * 8.0).round();
        let area_id = bui.make_persistent_id(egui::Id::new("sidebar"));
        let wheel = self.side_wheel(&bui, area_id, body, row_h);
        self.side_rows.clear();
        self.side_page = (body.height() / row_h).floor().max(1.0) as usize;
        // The scroll bar floats over the rows: with it, the rows (inset by
        // 6) end 2 before it.
        bui.spacing_mut().scroll.floating_allocated_width = bui.spacing().scroll.bar_width - 4.0;

        let mut area = egui::ScrollArea::vertical().id_salt("sidebar").auto_shrink([false, false]);
        if let Some(y) = wheel {
            area = area.vertical_scroll_offset(y);
        }
        let out = area.show(&mut bui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            self.side_origin = ui.max_rect().top();
            for sec in self.state.sidebar.sections() {
                if self.state.sidebar.hidden_sections.iter().any(|h| h == sec) {
                    continue;
                }
                match sec {
                    "recents" => self.side_recents(ui, row_h),
                    "bookmarks" => self.side_bookmarks(ui, row_h, &q, &current, mods),
                    _ => self.side_items(ui, sec, row_h, &q, &current, mods),
                }
                ui.add_space(6.0);
            }
            // Below the sections: right click for the sidebar's menu (also
            // when every section is hidden).
            let rest = ui.available_rect_before_wrap();
            let rest = Rect::from_min_size(rest.min, Vec2::new(rest.width(), rest.height().max(40.0)));
            let resp = ui.interact(rest, ui.id().with("side_rest"), Sense::click());
            if resp.secondary_clicked() {
                let pos = resp.interact_pointer_pos().unwrap_or(rest.min);
                self.acts.push(Act::Popup(Popup::SidebarMenu { section: None, pos, sel: 0 }));
            }
        });
        crate::ui_panel::remember_wheel_max(&bui, &out, 1);
        self.side_scroll = false;
    }

    /// The wheel over the sidebar by whole rows, as in the listing, with its
    /// own smooth scrolling off: each notch moves the rows Windows is set to,
    /// to the top of a row (of the last frame: they differ in height).
    /// Returns the offset to scroll to, when it moves.
    fn side_wheel(&self, ui: &Ui, id: egui::Id, body: Rect, row_h: f32) -> Option<f32> {
        if self.opts.sidebar_smooth_scroll || self.side_rows.is_empty() {
            return None;
        }
        let steps = crate::ui_panel::wheel_steps(ui, id, 1, body, crate::ui_panel::wheel_lines(row_h, body.height()))?;
        let off = egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.offset.y);
        let tops: Vec<f32> = self.side_rows.iter().map(|r| r.rect.top() - self.side_origin).collect();
        Some(side_wheel_target(&tops, off, steps, crate::ui_panel::wheel_max(ui, id)))
    }

    /// The header of a sidebar section: open to fold (as an item, see
    /// `side_open`; a click opens the recent items), drag to move the
    /// section, right click for its menu.
    fn side_header(&mut self, ui: &mut Ui, sec: &'static str, g: char, title: &str, row_h: f32, expanded: Option<bool>) -> egui::Response {
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, row_h + 4.0), Sense::click_and_drag());
        self.section_header(ui, r, &resp, g, title, expanded);
        let act = if expanded.is_some() { SideAct::Fold(sec) } else { SideAct::Recents };
        self.side_row(ui, SideRow { key: SideKey::Header(sec), rect: r, depth: 0, open: expanded, current: false, act });
        if resp.clicked() || resp.secondary_clicked() {
            self.side_choose(SideKey::Header(sec));
        }
        if resp.drag_started_by(PointerButton::Primary) {
            resp.dnd_set_drag_payload(SideSection(sec));
        }
        if egui::DragAndDrop::has_payload_of_type::<SideSection>(ui.ctx()) {
            if let Some(from) = resp.dnd_hover_payload::<SideSection>() {
                let after = ui.input(|i| i.pointer.latest_pos()).is_some_and(|p| p.y > r.center().y);
                if from.0 != sec {
                    insertion_line(ui, r, after, self.pal.accent);
                }
                if let Some(from) = crate::tab::take_dropped::<SideSection>(&resp) {
                    if from.0 != sec {
                        self.acts.push(Act::SidebarSectionMove { from: from.0.to_string(), to: sec.to_string(), after });
                    }
                }
            }
        }
        if resp.secondary_clicked() {
            let pos = resp.interact_pointer_pos().unwrap_or(r.left_bottom());
            self.acts.push(Act::Popup(Popup::SidebarMenu { section: Some(sec), pos, sel: 0 }));
        }
        resp
    }

    fn side_recents(&mut self, ui: &mut Ui, row_h: f32) {
        let resp = self.side_header(ui, "recents", glyph::RECENT, &tr("sidebar.recents"), row_h, None);
        if resp.clicked() {
            let r = resp.rect;
            self.acts.push(Act::Popup(Popup::Recents { pos: Pos2::new(r.right() - 4.0, r.top()), sel: 0 }));
        }
    }

    /// Whether a folded section is open (and folds it when opened as an
    /// item, see `side_open`).
    fn side_fold(&mut self, resp: &egui::Response, sec: &str, empty: bool) -> bool {
        if self.side_open(resp) && !empty && !self.collapsed.remove(sec) {
            self.collapsed.insert(sec.to_string());
        }
        !self.collapsed.contains(sec) && !empty
    }

    /// The storage and places sections: their items in the saved order,
    /// without the hidden ones; an item is dragged to move it.
    fn side_items(&mut self, ui: &mut Ui, sec: &'static str, row_h: f32, q: &str, current: &Path, mods: egui::Modifiers) {
        let (g, title) = if sec == "storage" { (glyph::DRIVE, tr("sidebar.storage")) } else { (glyph::FOLDER, tr("sidebar.places")) };
        let open_now = !self.collapsed.contains(sec);
        let resp = self.side_header(ui, sec, g, &title, row_h, Some(open_now));
        if !self.side_fold(&resp, sec, false) {
            return;
        }
        for item in self.sidebar_items(sec) {
            if self.state.sidebar.hidden_items.contains(&item.key) {
                continue;
            }
            if !q.is_empty() && !item.label.to_lowercase().contains(q) {
                continue;
            }
            let tex = self.icons.item_icon(&item.icon, small_icon_px(ui.ctx().pixels_per_point()));
            // A drive's usage bar below its name: its row also grows by as
            // much as the name's line has grown more than the font (#544).
            let h = if item.used.is_some() { row_h + 8.0 + (self.line_growth() - self.bar_growth()).max(0.0) } else { row_h };
            let resp = self.place_row(ui, h, tex, &item.label, current == item.path, item.used, 0.0, true);
            let resp = match &item.tip {
                Some(t) => resp.on_hover_text(t),
                None => resp,
            };
            let no_drive = crate::gdrive_desktop::is_no_drive(&item.path);
            let act = if no_drive { SideAct::Gdrive } else { SideAct::Place(item.path.clone()) };
            let key = SideKey::Item(item.key.clone());
            self.side_row(ui, SideRow { key: key.clone(), rect: resp.rect, depth: 1, open: None, current: current == item.path, act });
            if resp.clicked() || resp.secondary_clicked() {
                self.side_choose(key);
            }
            if resp.drag_started_by(PointerButton::Primary) {
                resp.dnd_set_drag_payload(SideItem(sec, item.key.clone()));
            }
            if egui::DragAndDrop::has_payload_of_type::<SideItem>(ui.ctx()) {
                if let Some(from) = resp.dnd_hover_payload::<SideItem>() {
                    let after = ui.input(|i| i.pointer.latest_pos()).is_some_and(|p| p.y > resp.rect.center().y);
                    if from.0 == sec && from.1 != item.key {
                        insertion_line(ui, resp.rect, after, self.pal.accent);
                    }
                    if let Some(from) = crate::tab::take_dropped::<SideItem>(&resp) {
                        if from.0 == sec && from.1 != item.key {
                            self.acts.push(Act::SidebarMove { section: sec.to_string(), from: from.1.clone(), to: item.key.clone(), after });
                        }
                    }
                }
            }
            if resp.secondary_clicked() {
                let pos = resp.interact_pointer_pos().unwrap_or(resp.rect.left_bottom());
                self.acts.push(Act::Popup(Popup::SidebarMenu { section: Some(sec), pos, sel: 0 }));
            }
            if no_drive {
                if self.side_open(&resp) {
                    self.open_gdrive_prompt();
                }
            } else {
                self.place_actions(&resp, &item.path, mods);
            }
        }
    }

    /// The items a section can show, in their saved order (hidden ones too).
    pub fn sidebar_items(&self, sec: &str) -> Vec<SideEntry> {
        let mut all: Vec<SideEntry> = Vec::new();
        if sec == "storage" {
            for d in self.drives.lock().unwrap_or_else(|e| e.into_inner()).iter() {
                let e = Entry::drive(d);
                all.push(SideEntry {
                    key: format!("drive:{}", d.root.to_string_lossy().to_lowercase()),
                    label: e.name.clone(),
                    path: d.root.clone(),
                    icon: d.root.to_string_lossy().into_owned(),
                    used: (d.total > 0).then(|| 1.0 - d.free as f32 / d.total as f32),
                    tip: Some(crate::i18n::trf("drive.space", &[("free", &fsutil::format_size(d.free)), ("total", &fsutil::format_size(d.total))])),
                });
            }
            // Without the drive of Google Drive for desktop (which is listed
            // above once the app runs): an item that offers to install or
            // start the app.
            if self.gdrive_status.lock().unwrap_or_else(|e| e.into_inner()).drives.is_empty() {
                let exe = self.gdrive_status.lock().unwrap_or_else(|e| e.into_inner()).exe.clone();
                let icon = exe.map_or_else(|| crate::shell::NETWORK.to_string(), |e| e.to_string_lossy().into_owned());
                all.push(SideEntry {
                    key: crate::gdrive_desktop::SIDEBAR_KEY.into(),
                    label: tr("place.gdrive"),
                    path: PathBuf::from(crate::gdrive_desktop::NO_DRIVE),
                    icon,
                    used: None,
                    tip: None,
                });
            }
        } else {
            all.push(SideEntry {
                key: "place:this_pc".into(),
                label: tr("place.this_pc"),
                path: PathBuf::new(),
                icon: icons::this_pc_parsing_name().to_string(),
                used: None,
                tip: None,
            });
            let net = PathBuf::from(crate::shell::NETWORK);
            all.push(SideEntry { key: "place:network".into(), label: tr("place.network"), icon: crate::shell::NETWORK.into(), path: net, used: None, tip: None });
            if crate::platform::wsl_installed() {
                let path = PathBuf::from(r"\\wsl.localhost");
                all.push(SideEntry { key: "place:linux".into(), label: tr("place.linux"), icon: path.to_string_lossy().into_owned(), path, used: None, tip: None });
            }
            for (key, path) in fsutil::known_folders().into_iter().filter(|(_, p)| self.probe.may_exist(p)) {
                let label = key.map(tr).unwrap_or_else(|| fsutil::display_name(&path));
                let icon = if key == Some("place.recycle_bin") { icons::recycle_bin_parsing_name().to_string() } else { path.to_string_lossy().into_owned() };
                let k = format!("place:{}", key.map(str::to_string).unwrap_or_else(|| "home".into()));
                all.push(SideEntry { key: k, label, path, icon, used: None, tip: None });
            }
        }
        let keys: Vec<String> = all.iter().map(|e| e.key.clone()).collect();
        self.state
            .sidebar
            .arrange(sec, keys)
            .into_iter()
            .filter_map(|k| all.iter().position(|e| e.key == k).map(|i| all[i].clone()))
            .collect()
    }

    fn side_bookmarks(&mut self, ui: &mut Ui, row_h: f32, q: &str, current: &Path, mods: egui::Modifiers) {
        let tree = self.bm_tree().to_vec();
        let open_now = !self.collapsed.contains("bookmarks") && !tree.is_empty();
        let resp = self.side_header(ui, "bookmarks", glyph::STAR, &tr("sidebar.bookmarks"), row_h, Some(open_now));
        if tree.is_empty() {
            ui.painter().rect_filled(resp.rect, 0.0, self.pal.chrome.gamma_multiply(0.5));
        }
        // Folders and files dragged in from a listing become bookmarks (at
        // the end).
        if let Some(paths) = crate::tab::take_dropped_paths(&resp) {
            self.acts.push(Act::Bookmarks(crate::app::BmOp::AddPaths(paths.0.clone(), None, crate::bookmarks::Place::After)));
        } else if resp.dnd_hover_payload::<DragPaths>().is_some() {
            let r = resp.rect.shrink2(Vec2::new(6.0, 1.0));
            ui.painter().rect_stroke(r, widgets::radius(self.opts.round_corners, 5), Stroke::new(1.0_f32, self.pal.accent), egui::StrokeKind::Inside);
        }
        if !self.side_fold(&resp, "bookmarks", tree.is_empty()) {
            return;
        }
        if !q.is_empty() {
            // While filtering: the matching bookmarks, without folders.
            for (at, b) in flat_with_paths(&tree, &mut Vec::new()) {
                if b.label().to_lowercase().contains(q) {
                    self.bm_path_row(ui, row_h, &at, &b, 0.0, current, mods, false);
                }
            }
            return;
        }
        self.bm_nodes(ui, &tree, &mut Vec::new(), 0.0, row_h, current, mods);
    }

    #[allow(clippy::too_many_arguments)]
    fn bm_nodes(&mut self, ui: &mut Ui, nodes: &[crate::bookmarks::Bm], base: &mut Vec<usize>, indent: f32, row_h: f32, current: &Path, mods: egui::Modifiers) {
        use crate::bookmarks::Bm;
        for (i, node) in nodes.iter().enumerate() {
            base.push(i);
            match node {
                Bm::Path(p) => self.bm_path_row(ui, row_h, base, p, indent, current, mods, true),
                Bm::Folder { name, items, open } => {
                    self.bm_folder_row(ui, row_h, base, name, *open, indent);
                    if *open {
                        self.bm_nodes(ui, items, base, indent + 14.0, row_h, current, mods);
                    }
                }
            }
            base.pop();
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn bm_path_row(&mut self, ui: &mut Ui, row_h: f32, at: &[usize], link: &crate::bookmarks::Link, indent: f32, current: &Path, mods: egui::Modifiers, movable: bool) {
        use crate::app::BmOp;
        let p = link.path.as_path();
        let tex = self.icons.item_icon(&icon_source(p), small_icon_px(ui.ctx().pixels_per_point()));
        let renaming = self.bm_renaming.as_ref().is_some_and(|(a, _, _)| a == at);
        let label = if renaming { String::new() } else { link.label() };
        let resp = self.place_row(ui, row_h, tex, &label, current == p, None, indent, movable && !renaming);
        let depth = if movable { at.len() } else { 1 };
        let row = SideRow { key: SideKey::Bm(at.to_vec()), rect: resp.rect, depth, open: None, current: current == p, act: SideAct::BmOpen(link.clone()) };
        self.side_row(ui, row);
        if renaming {
            let r = resp.rect;
            let text_r = Rect::from_min_max(Pos2::new(r.left() + 42.0 + indent, r.top() + 2.0), Pos2::new(r.right() - 8.0, r.bottom() - 2.0));
            self.bm_rename_field(ui, at, text_r);
        }
        if movable {
            self.bm_drag_and_drop(ui, &resp, at, false);
        }
        // A click (or right click) chooses the bookmark: Delete removes it,
        // F2 renames it.
        if resp.clicked() || resp.secondary_clicked() {
            self.side_choose(SideKey::Bm(at.to_vec()));
        }
        // Opened (see `side_open`), a folder is shown (in a new tab with Ctrl
        // or the middle button), a file opened with its arguments.
        if self.side_open(&resp) {
            self.acts.push(Act::Bookmarks(BmOp::Open(link.clone(), mods.ctrl || mods.command)));
        }
        if resp.middle_clicked() {
            self.acts.push(Act::Bookmarks(BmOp::Open(link.clone(), true)));
        }
        // Items dropped on a bookmarked folder go into it (asked only while
        // something is dragged over it).
        if resp.dnd_hover_payload::<DragPaths>().is_some() && self.probe.kind(p) == Some(crate::probe::Kind::Folder) {
            self.place_drop(&resp, p, mods);
        }
        // Not while a dialog asks (it takes the keys; what is chosen here
        // would act behind it).
        if self.dialog_open() {
            return;
        }
        let (acts, at) = (&mut self.acts, at.to_vec());
        resp.context_menu(|ui| {
            if ui.button(tr("bookmarks.rename")).clicked() {
                acts.push(Act::Bookmarks(BmOp::StartRename(at.clone())));
                ui.close_menu();
            }
            if ui.button(tr("bookmarks.edit")).clicked() {
                acts.push(Act::Bookmarks(BmOp::Edit(at.clone())));
                ui.close_menu();
            }
            ui.separator();
            if ui.button(tr("sidebar.remove_bookmark")).clicked() {
                acts.push(Act::Bookmarks(crate::app::BmOp::Remove(at.clone())));
                ui.close_menu();
            }
            if ui.button(tr("bookmarks.new_folder")).clicked() {
                let parent = (at.len() > 1).then(|| at[..at.len() - 1].to_vec());
                acts.push(Act::Bookmarks(crate::app::BmOp::NewFolder(parent)));
                ui.close_menu();
            }
        });
    }

    fn bm_folder_row(&mut self, ui: &mut Ui, row_h: f32, at: &[usize], name: &str, open: bool, indent: f32) {
        use crate::app::BmOp;
        let p = self.pal;
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, row_h), Sense::click_and_drag());
        let inner = r.shrink2(Vec2::new(6.0, 1.0));
        self.side_row(ui, SideRow { key: SideKey::Bm(at.to_vec()), rect: r, depth: at.len(), open: Some(open), current: false, act: SideAct::BmToggle(at.to_vec()) });
        if resp.hovered() {
            ui.painter().rect_filled(inner, widgets::radius(self.opts.round_corners, 5), p.hover.gamma_multiply(0.7));
        }
        let x = r.left() + 22.0 + indent;
        paint_glyph(ui, Pos2::new(x - 10.0, r.center().y), if open { glyph::CHEVRON_DOWN_SMALL } else { glyph::CHEVRON_RIGHT_SMALL }, 9.0, p.text_dim);
        paint_glyph(ui, Pos2::new(x + 8.0, r.center().y), glyph::FOLDER, 13.0, p.section);
        // 2 in from the row, or the whole line of a large font (#544).
        let font = FontId::proportional(self.font_px());
        let half = crate::app::line_h(ui.ctx(), &font).max(r.height() - 4.0) / 2.0;
        let text_r = Rect::from_min_max(Pos2::new(x + 24.0, r.center().y - half), Pos2::new(r.right() - 8.0, r.center().y + half));
        let renaming = self.bm_renaming.as_ref().is_some_and(|(a, _, _)| a == at);
        if renaming {
            self.bm_rename_field(ui, at, text_r);
        } else {
            widgets::paint_truncated(ui, text_r, widgets::simple_job(name, font, p.text), false);
            // A click chooses the folder (F2 renames it); it opens or closes
            // as an item opens (see `side_open`), as a section's header does.
            if resp.clicked() || resp.secondary_clicked() {
                self.side_choose(SideKey::Bm(at.to_vec()));
            }
            if self.side_open(&resp) {
                self.acts.push(Act::Bookmarks(BmOp::Toggle(at.to_vec())));
            }
        }
        self.bm_drag_and_drop(ui, &resp, at, true);
        // Folders and files dragged in from a listing become bookmarks in
        // this folder.
        if let Some(paths) = crate::tab::take_dropped_paths(&resp) {
            self.acts.push(Act::Bookmarks(BmOp::AddPaths(paths.0.clone(), Some(at.to_vec()), crate::bookmarks::Place::Into)));
        } else if resp.dnd_hover_payload::<DragPaths>().is_some() {
            ui.painter().rect_stroke(inner, widgets::radius(self.opts.round_corners, 5), Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Inside);
        }
        // Not while a dialog asks (it takes the keys; what is chosen here
        // would act behind it).
        if self.dialog_open() {
            return;
        }
        let (acts, at) = (&mut self.acts, at.to_vec());
        resp.context_menu(|ui| {
            if ui.button(tr("bookmarks.new_folder")).clicked() {
                acts.push(Act::Bookmarks(BmOp::NewFolder(Some(at.clone()))));
                ui.close_menu();
            }
            if ui.button(tr("bookmarks.rename_folder")).clicked() {
                acts.push(Act::Bookmarks(BmOp::StartRename(at.clone())));
                ui.close_menu();
            }
            ui.separator();
            if ui.button(tr("bookmarks.unwrap_folder")).clicked() {
                acts.push(Act::Bookmarks(BmOp::Unwrap(at.clone())));
                ui.close_menu();
            }
            if ui.button(tr("bookmarks.remove_folder")).clicked() {
                acts.push(Act::Bookmarks(BmOp::Remove(at.clone())));
                ui.close_menu();
            }
        });
    }

    /// The field renaming a bookmark or bookmark folder (Enter or leaving it
    /// keeps the name, Escape drops it).
    fn bm_rename_field(&mut self, ui: &mut Ui, at: &[usize], text_r: Rect) {
        use crate::app::BmOp;
        let Some((mut text, mut focus)) = self.bm_renaming.as_ref().map(|(_, t, f)| (t.clone(), *f)) else { return };
        self.bm_field_drawn = true;
        let id = ui.id().with(("bm_rename", at));
        let mut child = ui.new_child(egui::UiBuilder::new().max_rect(text_r));
        let te = child.add(egui::TextEdit::singleline(&mut text).id(id).desired_width(text_r.width()));
        widgets::edit_menu(&te, &mut text, true);
        // The focus is given in a frame without an arrow (see
        // `widgets::give_focus`), the sidebar taking no keys meanwhile (see
        // `handle_keys`).
        let pending = focus.pending();
        // Drawn without the focus, the field took none of the letters typed.
        let unfocused = !te.has_focus();
        if widgets::give_focus(&te, &mut focus) {
            // The whole name is chosen, as when renaming a file.
            if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                let n = text.chars().count();
                state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                state.store(ui.ctx(), id);
            }
        }
        if pending && unfocused {
            widgets::take_typed(&te, &mut text);
        }
        let enter = ui.input(|i| i.key_pressed(egui::Key::Enter));
        let esc = ui.input(|i| i.key_pressed(egui::Key::Escape));
        if esc {
            self.bm_renaming = None;
        } else if enter || (te.lost_focus() && !widgets::edit_menu_open(ui.ctx())) {
            self.bm_renaming = None;
            self.acts.push(Act::Bookmarks(BmOp::Rename(at.to_vec(), text)));
        } else {
            self.bm_renaming = Some((at.to_vec(), text, focus));
        }
    }

    /// Dragging bookmarks and folders: before or after a row, or into a
    /// folder (its middle).
    fn bm_drag_and_drop(&mut self, ui: &Ui, resp: &egui::Response, at: &[usize], folder: bool) {
        use crate::bookmarks::Place;
        if resp.drag_started_by(PointerButton::Primary) {
            resp.dnd_set_drag_payload(BmDrag(at.to_vec()));
        }
        if !egui::DragAndDrop::has_payload_of_type::<BmDrag>(ui.ctx()) {
            return;
        }
        let Some(from) = resp.dnd_hover_payload::<BmDrag>() else { return };
        if from.0 == at || at.starts_with(&from.0) {
            return;
        }
        let r = resp.rect;
        let y = ui.input(|i| i.pointer.latest_pos()).map_or(r.center().y, |p| p.y);
        let place = if folder && (y - r.center().y).abs() < r.height() / 4.0 {
            Place::Into
        } else if y > r.center().y {
            Place::After
        } else {
            Place::Before
        };
        if place == Place::Into {
            ui.painter().rect_stroke(r.shrink2(Vec2::new(6.0, 1.0)), widgets::radius(self.opts.round_corners, 5), Stroke::new(1.5_f32, self.pal.accent), egui::StrokeKind::Inside);
        } else {
            insertion_line(ui, r, place == Place::After, self.pal.accent);
        }
        if let Some(from) = crate::tab::take_dropped::<BmDrag>(resp) {
            self.acts.push(Act::Bookmarks(crate::app::BmOp::Move(from.0.clone(), at.to_vec(), place)));
        }
    }

    /// Notes a sidebar row for the keys and outlines it when it has the
    /// cursor.
    fn side_row(&mut self, ui: &Ui, row: SideRow) {
        if self.side_focus && self.side_cursor.as_ref() == Some(&row.key) {
            let r = row.rect.shrink2(Vec2::new(6.0, 1.0));
            ui.painter().rect_stroke(r, widgets::radius(self.opts.round_corners, 5), Stroke::new(1.0_f32, self.pal.accent), egui::StrokeKind::Inside);
            if self.side_scroll {
                ui.scroll_to_rect(row.rect, None);
                self.side_scroll = false;
            }
        }
        self.side_rows.push(row);
    }

    /// Whether an item of the sidebar (a place, drive, bookmark, bookmark
    /// folder or section header) is opened: by a click with the sidebar's
    /// own "single-click to open" (apart from the panels'), else by a double
    /// click on it (a click only chooses it). The recent items' header opens
    /// with a click either way.
    fn side_open(&self, resp: &egui::Response) -> bool {
        if self.opts.sidebar_single_click_open {
            resp.clicked()
        } else {
            widgets::double_clicked(resp)
        }
    }

    fn side_choose(&mut self, key: SideKey) {
        self.side_cursor = Some(key);
        self.side_focus = true;
    }

    /// The bookmark or bookmark folder the sidebar's cursor is on.
    pub fn bm_selected(&self) -> Option<crate::bookmarks::BmPath> {
        match &self.side_cursor {
            Some(SideKey::Bm(at)) => Some(at.clone()),
            _ => None,
        }
    }

    /// Gives the sidebar the keys: on the row chosen last, or else on the
    /// folder shown, or else on the first row.
    pub fn focus_sidebar(&mut self) {
        self.side_focus = true;
        self.side_scroll = true;
        if self.side_cursor.as_ref().is_some_and(|k| self.side_rows.iter().any(|r| &r.key == k)) {
            return;
        }
        self.side_cursor = self.side_rows.iter().find(|r| r.current).or(self.side_rows.first()).map(|r| r.key.clone());
    }

    /// The keys of the sidebar, as in a listing: Up and Down move, Right
    /// opens (or goes to the first child), Left closes (or goes to the
    /// parent), Enter acts as a click, Ctrl+Enter opens in a new tab.
    pub fn side_keys(&mut self, ctx: &egui::Context) {
        use egui::Key;
        let take = |ctrl: bool, k: Key| ctx.input_mut(|i| take_key(i, ctrl, k));
        // The sidebar chooses one row at a time: Shift and Ctrl move as the
        // plain keys do (Ctrl with the page keys still switches tabs).
        let mv = |ctrl_too: bool, k: Key| ctx.input_mut(|i| take_move(i, ctrl_too, k));
        let down = mv(true, Key::ArrowDown);
        let up = mv(true, Key::ArrowUp);
        let right = mv(true, Key::ArrowRight);
        let left = mv(true, Key::ArrowLeft);
        let home = mv(true, Key::Home);
        let end = mv(true, Key::End);
        let page_down = mv(false, Key::PageDown);
        let page_up = mv(false, Key::PageUp);
        let ctrl_enter = take(true, Key::Enter);
        let enter = take(false, Key::Enter);
        take(false, Key::Escape);
        if !(down || up || right || left || home || end || page_down || page_up || ctrl_enter || enter) || self.side_rows.is_empty() {
            return;
        }
        let Some(i) = self.side_cursor.as_ref().and_then(|k| self.side_rows.iter().position(|r| &r.key == k)) else {
            self.side_cursor = None;
            self.focus_sidebar();
            return;
        };
        let last = self.side_rows.len() - 1;
        let row = self.side_rows[i].clone();
        let mut to = i;
        if down {
            to = (i + 1).min(last);
        }
        if up {
            to = i.saturating_sub(1);
        }
        if home {
            to = 0;
        }
        if end {
            to = last;
        }
        if page_down {
            to = (i + self.side_page).min(last);
        }
        if page_up {
            to = i.saturating_sub(self.side_page);
        }
        if right {
            match row.open {
                Some(false) => self.side_run(&row, false),
                Some(true) if self.side_rows.get(i + 1).is_some_and(|r| r.depth > row.depth) => to = i + 1,
                _ => {}
            }
        }
        if left {
            if row.open == Some(true) {
                self.side_run(&row, false);
            } else if let Some(p) = self.side_rows[..i].iter().rposition(|r| r.depth < row.depth) {
                to = p;
            }
        }
        if ctrl_enter || enter {
            self.side_run(&row, ctrl_enter);
        }
        if to != i {
            self.side_cursor = Some(self.side_rows[to].key.clone());
            self.side_scroll = true;
        }
    }

    /// What opening the row does (`new_tab`: as with Ctrl).
    fn side_run(&mut self, row: &SideRow, new_tab: bool) {
        use crate::app::BmOp;
        match &row.act {
            SideAct::Fold(sec) => {
                if *sec == "bookmarks" && self.bm_tree().is_empty() {
                    return;
                }
                if !self.collapsed.remove(*sec) {
                    self.collapsed.insert(sec.to_string());
                }
            }
            SideAct::Recents => self.acts.push(Act::Popup(Popup::Recents { pos: Pos2::new(row.rect.right() - 4.0, row.rect.top()), sel: 0 })),
            SideAct::Place(p) if new_tab => self.acts.push(Act::NewTabAt(p.clone())),
            SideAct::Place(p) => self.acts.push(Act::NavigateActive(p.clone())),
            SideAct::Gdrive => self.open_gdrive_prompt(),
            SideAct::BmToggle(at) => self.acts.push(Act::Bookmarks(BmOp::Toggle(at.clone()))),
            SideAct::BmOpen(link) => self.acts.push(Act::Bookmarks(BmOp::Open(link.clone(), new_tab))),
        }
    }

    fn section_header(&self, ui: &Ui, r: Rect, resp: &egui::Response, g: char, title: &str, expanded: Option<bool>) {
        let p = &self.pal;
        if resp.hovered() {
            ui.painter().rect_filled(r.shrink2(Vec2::new(6.0, 1.0)), widgets::radius(self.opts.round_corners, 5), p.hover);
        }
        paint_glyph(ui, Pos2::new(r.left() + 20.0, r.center().y), g, 13.0, p.section);
        ui.painter().text(Pos2::new(r.left() + 36.0, r.center().y), Align2::LEFT_CENTER, title, FontId::proportional(self.font_px()), p.section);
        let chevron = match expanded {
            None => glyph::CHEVRON_RIGHT,
            Some(true) => glyph::CHEVRON_DOWN,
            Some(false) => glyph::CHEVRON_RIGHT,
        };
        paint_glyph(ui, Pos2::new(r.right() - 22.0, r.center().y), chevron, 11.0, p.section);
    }

    #[allow(clippy::too_many_arguments)]
    fn place_row(&self, ui: &mut Ui, h: f32, tex: Option<TextureId>, label: &str, current: bool, bar: Option<f32>, indent: f32, movable: bool) -> egui::Response {
        let p = &self.pal;
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), if movable { Sense::click_and_drag() } else { Sense::click() });
        let inner = r.shrink2(Vec2::new(6.0, 1.0));
        if current {
            ui.painter().rect_filled(inner, widgets::radius(self.opts.round_corners, 5), p.hover);
        } else if resp.hovered() {
            ui.painter().rect_filled(inner, widgets::radius(self.opts.round_corners, 5), p.hover.gamma_multiply(0.7));
        }
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            ui.painter().rect_stroke(inner, widgets::radius(self.opts.round_corners, 5), Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Inside);
        }
        // The name: 18 high, or the whole line of a large font (#544), not
        // above the row (over a drive's usage bar).
        let font = FontId::proportional(self.font_px());
        let line = crate::app::line_h(ui.ctx(), &font).max(18.0);
        let cy = if bar.is_some() { r.top() + (h * 0.4).max(line / 2.0) } else { r.center().y };
        image(ui, tex, Pos2::new(r.left() + 30.0 + indent, cy), 16.0);
        let tr_ = Rect::from_min_max(Pos2::new(r.left() + 46.0 + indent, cy - line / 2.0), Pos2::new(r.right() - 8.0, cy + line / 2.0));
        widgets::paint_truncated(ui, tr_, widgets::simple_job(label, font, p.text), false);
        if let Some(frac) = bar {
            let br = Rect::from_min_size(Pos2::new(r.left() + 46.0 + indent, r.bottom() - 9.0), Vec2::new((r.width() - 80.0).clamp(40.0, 110.0), 4.0));
            ui.painter().rect_filled(br, CornerRadius::same(1), p.control);
            let fill = if frac > 0.9 { p.danger } else { p.accent };
            ui.painter().rect_filled(Rect::from_min_size(br.min, Vec2::new(br.width() * frac.clamp(0.0, 1.0), br.height())), CornerRadius::same(1), fill);
        }
        resp
    }

    fn place_actions(&mut self, resp: &egui::Response, path: &Path, mods: egui::Modifiers) {
        self.place_drop(resp, path, mods);
        if self.side_open(resp) {
            if mods.ctrl || mods.command {
                self.acts.push(Act::NewTabAt(path.to_path_buf()));
            } else {
                self.acts.push(Act::NavigateActive(path.to_path_buf()));
            }
        }
        if resp.middle_clicked() {
            self.acts.push(Act::NewTabAt(path.to_path_buf()));
        }
    }

    /// Items dragged onto a place go into it.
    fn place_drop(&mut self, resp: &egui::Response, path: &Path, mods: egui::Modifiers) {
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            crate::tab::set_drop_hint(&resp.ctx, (!fsutil::is_this_pc(path)).then(|| path.to_path_buf()));
        }
        if let Some(payload) = crate::tab::take_dropped_paths(resp) {
            if !fsutil::is_this_pc(path) {
                self.acts.push(Act::Drop(payload.0.clone(), path.to_path_buf(), mods));
            }
        }
    }
}

/// Where a wheel step of `steps` rows takes the sidebar from `off`: from the
/// row nearest to it, to the top of a row (`tops`, in the content), within
/// the area's range `max`.
fn side_wheel_target(tops: &[f32], off: f32, steps: f32, max: f32) -> f32 {
    let Some(at) = (0..tops.len()).min_by(|a, b| (tops[*a] - off).abs().total_cmp(&(tops[*b] - off).abs())) else { return off };
    let to = (at as f32 + steps).clamp(0.0, (tops.len() - 1) as f32) as usize;
    tops[to].min(max).max(0.0)
}

/// Parsing name used to fetch the icon of a location.
pub fn icon_source(path: &Path) -> String {
    if fsutil::is_this_pc(path) {
        icons::this_pc_parsing_name().to_string()
    } else {
        path.to_string_lossy().into_owned()
    }
}

/// Pixels to make a 16 pt location icon in at `ppp` pixels per point: 32,
/// as the tabs, menus and sidebar ask for (so they share one image), up to
/// 200 %; above that, as many as it is drawn in.
pub(crate) fn small_icon_px(ppp: f32) -> u32 {
    ((16.0 * ppp).ceil() as u32).max(32)
}


/// A drop guide shown while a tab is dragged.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Guide {
    pub zone: crate::tab::TabZone,
    pub rect: Rect,
    /// Drawn as a slot between two panels (three bars).
    pub between: bool,
}

/// The guides of the panel `panel` inside `content` (all panels), as File
/// Pilot places them:
/// - in the middle, a split on either side across the way its row or column
///   runs (`parent_vertical`), side by side when it is alone (anywhere else
///   in the panel merges into it, so it needs no guide of its own);
/// - on each side at the edge of the window, a guide for a new panel along
///   that whole side of the window;
/// - on each side next to another panel, a slot on the border between them.
///
/// Those at the top are `grow` lower, as far below the strip (taller by
/// `grow` with a larger font) as at the default font size: a point over the
/// strip drops the tab in the strip, not on the guide (#544).
pub(crate) fn tab_guides(panel: Rect, content: Rect, parent_vertical: Option<bool>, alone: bool, grow: f32) -> Vec<Guide> {
    use crate::tab::TabZone;
    let g = |zone, rect| Guide { zone, rect, between: false };
    let c = panel.center();
    let side = Vec2::new(70.0, 93.0);
    let edge = Vec2::new(118.0, 70.0);
    let mut out = Vec::new();
    if alone {
        let off = 6.0 + side.x / 2.0;
        out.push(g(TabZone::Left, Rect::from_center_size(Pos2::new(c.x - off, c.y), side)));
        out.push(g(TabZone::Right, Rect::from_center_size(Pos2::new(c.x + off, c.y), side)));
        out.push(g(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, panel.top() + grow + 26.0 + edge.y / 2.0), edge)));
        out.push(g(TabZone::Bottom, Rect::from_center_size(Pos2::new(c.x, panel.bottom() - 8.0 - edge.y / 2.0), edge)));
        return out;
    }
    if parent_vertical == Some(false) {
        // In a row: stacked top / bottom.
        let tall = Vec2::new(96.0, 70.0);
        let off = 6.0 + tall.y / 2.0;
        out.push(g(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, c.y - off), tall)));
        out.push(g(TabZone::Bottom, Rect::from_center_size(Pos2::new(c.x, c.y + off), tall)));
    } else {
        let off = 6.0 + side.x / 2.0;
        out.push(g(TabZone::Left, Rect::from_center_size(Pos2::new(c.x - off, c.y), side)));
        out.push(g(TabZone::Right, Rect::from_center_size(Pos2::new(c.x + off, c.y), side)));
    }
    let near = |a: f32, b: f32| (a - b).abs() < 3.0;
    let cc = content.center();
    let slot_v = Vec2::new(90.0, 117.0);
    let slot_h = Vec2::new(120.0, 96.0);
    let between = |zone, rect| Guide { zone, rect, between: true };
    if near(panel.left(), content.left()) {
        out.push(g(TabZone::WindowLeft, Rect::from_center_size(Pos2::new(content.left() + 6.0 + side.x / 2.0, cc.y), side)));
    } else {
        out.push(between(TabZone::Left, Rect::from_center_size(Pos2::new(panel.left(), c.y), slot_v)));
    }
    if near(panel.right(), content.right()) {
        out.push(g(TabZone::WindowRight, Rect::from_center_size(Pos2::new(content.right() - 6.0 - side.x / 2.0, cc.y), side)));
    } else {
        out.push(between(TabZone::Right, Rect::from_center_size(Pos2::new(panel.right(), c.y), slot_v)));
    }
    if near(panel.top(), content.top()) {
        out.push(g(TabZone::WindowTop, Rect::from_center_size(Pos2::new(cc.x, content.top() + grow + 20.0 + edge.y / 2.0), edge)));
    } else {
        out.push(between(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, panel.top() + grow), slot_h)));
    }
    if near(panel.bottom(), content.bottom()) {
        out.push(g(TabZone::WindowBottom, Rect::from_center_size(Pos2::new(cc.x, content.bottom() - 8.0 - edge.y / 2.0), edge)));
    } else {
        out.push(between(TabZone::Bottom, Rect::from_center_size(Pos2::new(c.x, panel.bottom()), slot_h)));
    }
    out
}

/// Points around a rounded rectangle (closed), for a dashed outline.
fn rounded_outline(r: Rect, radius: f32) -> Vec<Pos2> {
    let rad = radius.min(r.width() / 2.0).min(r.height() / 2.0);
    let mut pts = Vec::new();
    let corners = [
        (Pos2::new(r.right() - rad, r.top() + rad), -90.0_f32),
        (Pos2::new(r.right() - rad, r.bottom() - rad), 0.0),
        (Pos2::new(r.left() + rad, r.bottom() - rad), 90.0),
        (Pos2::new(r.left() + rad, r.top() + rad), 180.0),
    ];
    for (c, start) in corners {
        for k in 0..=6 {
            let a = (start + 15.0 * k as f32).to_radians();
            pts.push(c + Vec2::new(a.cos(), a.sin()) * rad);
        }
    }
    if let Some(first) = pts.first().copied() {
        pts.push(first);
    }
    pts
}

/// Drag payload: a sidebar section being moved.
#[derive(Clone, Copy, Debug)]
pub struct SideSection(pub &'static str);

/// Drag payload: an item of a sidebar section (section, key) being moved.
#[derive(Clone, Debug)]
pub struct SideItem(pub &'static str, pub String);

/// Drag payload: a bookmark or bookmark folder being moved.
#[derive(Clone, Debug)]
pub struct BmDrag(pub crate::bookmarks::BmPath);

/// Takes the presses of `key` with Ctrl (or without), and without Shift
/// and Alt: egui's `consume_key` also takes them with Shift or Alt (as
/// Alt+Left, Back).
pub(crate) fn take_key(i: &mut egui::InputState, ctrl: bool, key: egui::Key) -> bool {
    let before = i.events.len();
    i.events.retain(|e| !matches!(e, egui::Event::Key { key: k, pressed: true, modifiers: m, .. } if *k == key && (m.ctrl || m.command) == ctrl && !m.shift && !m.alt));
    i.events.len() != before
}

/// Takes the presses of `key` without Alt (Alt+Left is Back), with or
/// without Shift, and with or without Ctrl when `ctrl_too`.
pub(crate) fn take_move(i: &mut egui::InputState, ctrl_too: bool, key: egui::Key) -> bool {
    let before = i.events.len();
    i.events.retain(|e| !matches!(e, egui::Event::Key { key: k, pressed: true, modifiers: m, .. } if *k == key && !m.alt && (ctrl_too || !(m.ctrl || m.command))));
    i.events.len() != before
}

/// A row of the sidebar, as the keys move through it.
#[derive(Clone, Debug, PartialEq)]
pub enum SideKey {
    Header(&'static str),
    Item(String),
    Bm(crate::bookmarks::BmPath),
}

/// What opening a sidebar row (a click or double click, or Enter) does.
#[derive(Clone, Debug)]
pub enum SideAct {
    Fold(&'static str),
    Recents,
    Place(PathBuf),
    Gdrive,
    BmToggle(crate::bookmarks::BmPath),
    BmOpen(crate::bookmarks::Link),
}

#[derive(Clone, Debug)]
pub struct SideRow {
    pub key: SideKey,
    pub rect: Rect,
    /// Headers 0, their items 1, items in bookmark folders deeper.
    pub depth: usize,
    /// Open or closed (headers and bookmark folders).
    pub open: Option<bool>,
    /// The folder shown in the active tab.
    pub current: bool,
    pub act: SideAct,
}

/// An item of the storage or places section.
#[derive(Clone, Debug)]
pub struct SideEntry {
    pub key: String,
    pub label: String,
    pub path: PathBuf,
    pub icon: String,
    pub used: Option<f32>,
    pub tip: Option<String>,
}

/// Where a dragged row would go: a line above or below `r`.
fn insertion_line(ui: &Ui, r: Rect, after: bool, color: Color32) {
    let y = if after { r.bottom() } else { r.top() };
    ui.painter().hline((r.left() + 8.0)..=(r.right() - 8.0), y, Stroke::new(2.0_f32, color));
}

/// Every bookmark with where it is.
fn flat_with_paths(nodes: &[crate::bookmarks::Bm], base: &mut Vec<usize>) -> Vec<(Vec<usize>, crate::bookmarks::Link)> {
    let mut out = Vec::new();
    for (i, n) in nodes.iter().enumerate() {
        base.push(i);
        match n {
            crate::bookmarks::Bm::Path(l) => out.push((base.clone(), l.clone())),
            crate::bookmarks::Bm::Folder { items, .. } => out.extend(flat_with_paths(items, base)),
        }
        base.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_sidebar_wheel_goes_to_a_row_top_within_the_range() {
        // A header, two items, a drive with its bar, the next header after
        // the space between sections.
        let tops = [0.0, 30.0, 56.0, 82.0, 122.0, 152.0];
        assert_eq!(side_wheel_target(&tops, 0.0, 3.0, 1000.0), 82.0);
        assert_eq!(side_wheel_target(&tops, 60.0, 1.0, 1000.0), 82.0, "from the nearest row");
        assert_eq!(side_wheel_target(&tops, 82.0, 2.0, 1000.0), 152.0, "rows of other heights");
        assert_eq!(side_wheel_target(&tops, 56.0, -3.0, 1000.0), 0.0, "not before the first row");
        assert_eq!(side_wheel_target(&tops, 82.0, 9.0, 1000.0), 152.0, "not after the last row");
        assert_eq!(side_wheel_target(&tops, 30.0, 3.0, 100.0), 100.0, "not beyond the range");
        assert_eq!(side_wheel_target(&[], 40.0, 3.0, 100.0), 40.0, "no rows: stays");
    }

    #[test]
    fn a_small_location_icon_is_made_for_the_scale_and_shared_with_the_tabs() {
        // Not drawn larger than made (16 px drawn at 20 px at 125 %).
        for ppp in [1.0, 1.25, 1.5, 2.0, 2.5, 3.0] {
            assert!(small_icon_px(ppp) as f32 >= 16.0 * ppp, "at {ppp}");
        }
        // The same image the tab strip asks for (32) up to 200 %.
        assert_eq!([1.0, 1.25, 2.0, 2.5].map(small_icon_px), [32, 32, 32, 40]);
    }
}
