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
use egui::{Align2, Color32, CornerRadius, CursorIcon, FontId, Pos2, Rect, ResizeDirection, Sense, Stroke, TextureId, Ui, Vec2};
use std::path::{Path, PathBuf};

const CONTROL_W: f32 = 46.0;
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
            self.draw_panel(ui, *id, *r, left_reserve, controls);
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
    /// the button is released. Away from the guides and the tab strips the
    /// tab opens in a window of its own (as in File Pilot).
    fn tab_drop_targets(&mut self, ui: &mut Ui) {
        use crate::tab::TabZone;
        let ctx = ui.ctx().clone();
        let Some(drag) = self.tab_drag.map(|d| d.drag) else { return };
        // Only the window under the pointer shows where the tab would land.
        let Some(pos) = self.tab_drag_local(&ctx) else { return };
        let p = self.pal;
        let target = self.panel_rects.iter().find(|(_, r)| r.contains(pos)).copied();
        let mut zone_rect = None;
        let mut drop = None;
        let mut shown: Vec<Guide> = Vec::new();
        let mut hit = None;
        if let Some((pid, r)) = target {
            if pos.y < r.top() + TITLE_H {
                let (start, w, n) = self.strips.get(&pid).copied().unwrap_or((r.left(), 150.0, 0));
                let i = (((pos.x - start) / (w + 2.0)) + 0.5).floor().clamp(0.0, n as f32) as usize;
                let x = start + i as f32 * (w + 2.0) - 1.0;
                zone_rect = Some(Rect::from_min_max(Pos2::new(x - 1.5, r.top() + 6.0), Pos2::new(x + 1.5, r.top() + TITLE_H)));
                drop = Some((pid, TabZone::Strip(i)));
            }
            shown = self.tab_guides_of(pid);
            if drop.is_none() {
                if let Some(g) = shown.iter().find(|g| g.rect.contains(pos)) {
                    hit = Some(g.zone);
                    let content = self.content_rect();
                    let body = Rect::from_min_max(Pos2::new(r.left(), r.top() + TITLE_H), r.max);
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
        }
        let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Foreground, egui::Id::new("tab_drop")));
        if let Some(zr) = zone_rect {
            painter.rect_filled(zr, widgets::radius(self.opts.round_corners, 6), p.accent.gamma_multiply(0.35));
            painter.rect_stroke(zr, widgets::radius(self.opts.round_corners, 6), Stroke::new(1.5_f32, p.accent), egui::StrokeKind::Inside);
        }
        self.draw_tab_guides(&ctx, &shown, hit);
        // A window following the pointer is the dragged tab's picture itself.
        if self.tab_drag.is_some_and(|d| d.floating.is_none()) {
            self.draw_dragged_tab(&ctx, drag, pos);
        }
        // Applied on release (see `tab_drag_tick`).
        self.tab_drop = drop;
    }

    /// The area all panels share.
    fn content_rect(&self) -> Rect {
        self.panel_rects.iter().map(|(_, r)| *r).reduce(|a, b| a.union(b)).unwrap_or(Rect::NOTHING)
    }

    /// The drop guides of a panel (see `tab_guides`).
    pub(crate) fn tab_guides_of(&self, panel: u64) -> Vec<Guide> {
        let r = self.panel_rect(panel);
        tab_guides(r, self.content_rect(), self.root.parent_vertical(panel), self.panels.len() == 1)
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
            } else if zone == TabZone::Center {
                vec![(1.0, true)]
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
        let card = Rect::from_min_size(pos + Vec2::new(-95.0, 6.0), Vec2::new(190.0, 50.0));
        let head = Rect::from_min_max(card.min, Pos2::new(card.right(), card.top() + 26.0));
        painter.rect(card, widgets::radius(round, 4), p.bg, Stroke::new(1.0_f32, p.border), egui::StrokeKind::Inside);
        painter.rect_filled(head.shrink(1.0), widgets::radius(round, 4), p.chrome);
        if let Some(t) = self.icons.item_icon(&icon_source(&path), 16) {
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
    pub fn draw_tab_strip(&mut self, ui: &mut Ui, id: u64, rect: Rect, left_reserve: bool, controls: bool) {
        let p = self.pal;
        let round = self.opts.round_corners;
        ui.painter().rect_filled(rect, 0.0, p.chrome);
        let mut x = rect.left() + 4.0;
        if left_reserve {
            self.chrome_buttons(ui, Pos2::new(x, rect.top()), true);
            x += 70.0;
        }
        let right_reserved = if controls { CONTROL_W * 3.0 } else { 0.0 } + 34.0;
        let Some(panel) = self.panel(id) else { return };
        let n = panel.tabs.len();
        let avail = (rect.right() - right_reserved - x - 40.0).max(60.0);
        let tab_w = (avail / n as f32).clamp(70.0, 190.0);
        let titles: Vec<(String, PathBuf)> = panel.tabs.iter().map(|t| (t.title(), t.path.clone())).collect();
        let active_tab = panel.active;
        let is_active_panel = id == self.active_panel;
        let mods = ui.input(|i| i.modifiers);
        let tab_top = rect.top() + 6.0;
        self.strips.insert(id, (x, tab_w, n));

        for (i, (title, path)) in titles.iter().enumerate() {
            let tr_rect = Rect::from_min_size(Pos2::new(x, tab_top), Vec2::new(tab_w, rect.bottom() - tab_top));
            let resp = ui.interact(tr_rect, ui.id().with(("tab", id, i)), Sense::click_and_drag());
            let active = i == active_tab;
            if active {
                let r = if round { CornerRadius { nw: 7, ne: 7, sw: 0, se: 0 } } else { CornerRadius::ZERO };
                ui.painter().rect_filled(tr_rect, r, p.bg);
            } else if resp.hovered() {
                ui.painter().rect_filled(tr_rect.shrink2(Vec2::new(1.0, 3.0)), widgets::radius(round, 6), p.hover);
            }
            let tex = self.icons.item_icon(&icon_source(path), 32);
            image(ui, tex, Pos2::new(tr_rect.left() + 18.0, tr_rect.center().y), 16.0);
            let close_rect = Rect::from_center_size(Pos2::new(tr_rect.right() - 16.0, tr_rect.center().y), Vec2::splat(20.0));
            let text_rect = Rect::from_min_max(Pos2::new(tr_rect.left() + 32.0, tr_rect.top()), Pos2::new(close_rect.left() - 4.0, tr_rect.bottom()));
            let color = if active || resp.hovered() { p.text } else { p.text.gamma_multiply(0.75) };
            widgets::paint_truncated(ui, text_rect, widgets::simple_job(title, FontId::proportional(self.font_px()), color), false);
            let close_resp = ui.interact(close_rect, ui.id().with(("tabclose", id, i)), Sense::click());
            if active || resp.hovered() || close_resp.hovered() {
                if close_resp.hovered() {
                    ui.painter().rect_filled(close_rect, widgets::radius(round, 4), p.hover);
                }
                paint_glyph(ui, close_rect.center(), glyph::CLOSE, 10.0, p.text);
            }
            if resp.drag_started() && self.tab_drag.is_none() {
                // From the window's top-left corner, for a window that follows the pointer.
                let grab = resp.interact_pointer_pos().map_or(Vec2::new(120.0, 20.0), |p| p.to_vec2());
                self.tab_drag = Some(crate::wins::TabDragState { drag: crate::tab::TabDrag { panel: id, index: i }, grab, floating: None });
            }
            if close_resp.clicked() || resp.middle_clicked() {
                self.acts.push(Act::CloseTab(id, i));
            } else if resp.clicked() {
                self.acts.push(Act::ActivateTab(id, i));
            } else if resp.secondary_clicked() {
                let pos = resp.interact_pointer_pos().unwrap_or(tr_rect.left_bottom());
                self.acts.push(Act::ActivateTab(id, i));
                self.acts.push(Act::Popup(Popup::TabMenu { panel: id, tab: i, pos, sel: 0 }));
            }
            if let Some(payload) = resp.dnd_hover_payload::<DragPaths>() {
                let _ = payload;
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
            x += tab_w + 2.0;
        }
        // New tab
        let plus = Rect::from_min_size(Pos2::new(x + 4.0, tab_top + 2.0), Vec2::new(28.0, 26.0));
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
        let list_btn = Rect::from_min_size(Pos2::new(rx - 34.0, rect.top() + 5.0), Vec2::new(28.0, 26.0));
        let lr = ui.interact(list_btn, ui.id().with(("tablist", id)), Sense::click());
        paint_icon_button(ui, &p, list_btn, &lr, glyph::CHEVRON_DOWN, true, false, round);
        if lr.clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::TabList { panel: id, pos: list_btn.left_bottom(), sel: 0 }));
        }

        // Empty space drags the window.
        let drag = Rect::from_min_max(Pos2::new(plus.right() + 4.0, rect.top()), Pos2::new(list_btn.left() - 4.0, rect.bottom()));
        if drag.width() > 4.0 {
            let dr = ui.interact(drag, ui.id().with(("drag", id)), Sense::click_and_drag());
            if dr.drag_started() {
                self.acts.push(Act::StartDrag);
            }
            if dr.double_clicked() {
                self.acts.push(Act::ToggleMaximize);
            }
        }
    }

    /// ≡ and sidebar toggle buttons.
    fn chrome_buttons(&mut self, ui: &mut Ui, origin: Pos2, compact: bool) {
        let p = self.pal;
        let round = self.opts.round_corners;
        let menu = Rect::from_min_size(origin + Vec2::new(4.0, 5.0), Vec2::new(28.0, 26.0));
        let mr = ui.interact(menu, ui.id().with("hamburger"), Sense::click());
        let open = matches!(self.popup, Some(Popup::Hamburger { .. }));
        paint_icon_button(ui, &p, menu, &mr, glyph::MENU, true, open, round);
        if mr.clicked() {
            self.acts.push(Act::Popup(Popup::Hamburger { pos: menu.left_bottom() + Vec2::new(0.0, 2.0), sel: 0 }));
        }
        let px = if compact { origin.x + 36.0 } else { origin.x + self.sidebar_w - 40.0 };
        let pane = Rect::from_min_size(Pos2::new(px, origin.y + 5.0), Vec2::new(28.0, 26.0));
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
            if resp.hovered() || resp.dragged() {
                ui.ctx().set_cursor_icon(if s.vertical { CursorIcon::ResizeVertical } else { CursorIcon::ResizeHorizontal });
            }
            if resp.dragged() {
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
        let r = Rect::from_min_max(Pos2::new(side.right() - 2.0, side.top() + TITLE_H), Pos2::new(side.right() + 3.0, side.bottom()));
        let resp = ui.interact(r, ui.id().with("side_resize"), Sense::drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(CursorIcon::ResizeHorizontal);
        }
        if resp.dragged() {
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
            if resp.hovered() {
                ui.ctx().set_cursor_icon(cursor);
            }
            if resp.drag_started() {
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
        let drag = Rect::from_min_max(Pos2::new(side.left() + 36.0, side.top()), Pos2::new(side.right() - 44.0, side.top() + TITLE_H));
        let dr = ui.interact(drag, ui.id().with("side_drag"), Sense::click_and_drag());
        if dr.drag_started() {
            self.acts.push(Act::StartDrag);
        }
        if dr.double_clicked() {
            self.acts.push(Act::ToggleMaximize);
        }

        // Filter box
        let fb = Rect::from_min_size(Pos2::new(side.left() + 8.0, side.top() + TITLE_H), Vec2::new(side.width() - 16.0, 26.0));
        ui.painter().rect_filled(fb, widgets::radius(round, 5), p.bg);
        paint_glyph(ui, Pos2::new(fb.left() + 14.0, fb.center().y), glyph::SEARCH, 12.0, p.text_dim);
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(fb.left() + 26.0, fb.top() + 4.0), fb.max - Vec2::new(4.0, 2.0))));
        fui.add(
            egui::TextEdit::singleline(&mut self.sidebar_filter)
                .frame(false)
                .hint_text(egui::RichText::new(tr("sidebar.filter")).color(p.text_dim))
                .desired_width(fb.width() - 34.0),
        );

        let body = Rect::from_min_max(Pos2::new(side.left(), fb.bottom() + 8.0), side.max);
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        bui.set_clip_rect(body);
        let q = self.sidebar_filter.trim().to_lowercase();
        let current = self.tab().path.clone();
        let mods = ui.input(|i| i.modifiers);
        let row_h = (self.font_px() + 13.0).round();

        egui::ScrollArea::vertical().id_salt("sidebar").auto_shrink([false, false]).show(&mut bui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            let w = ui.available_width();

            // Recents (opens a flyout)
            let (hr, hresp) = ui.allocate_exact_size(Vec2::new(w, row_h + 4.0), Sense::click());
            self.section_header(ui, hr, &hresp, glyph::RECENT, &tr("sidebar.recents"), None);
            if hresp.clicked() {
                self.acts.push(Act::Popup(Popup::Recents { pos: Pos2::new(hr.right() - 4.0, hr.top()), sel: 0 }));
            }
            ui.add_space(6.0);

            // Bookmarks
            let open = self.section(ui, "bookmarks", glyph::STAR, &tr("sidebar.bookmarks"), row_h, self.state.bookmarks.is_empty());
            if open {
                let list = self.state.bookmarks.clone();
                for b in list {
                    let name = fsutil::display_name(&b);
                    if !q.is_empty() && !name.to_lowercase().contains(&q) {
                        continue;
                    }
                    let tex = self.icons.item_icon(&icon_source(&b), 32);
                    let resp = self.place_row(ui, row_h, tex, &name, current == b, None);
                    self.place_actions(&resp, &b, mods);
                    let bb = b.clone();
                    let acts = &mut self.acts;
                    resp.context_menu(|ui| {
                        if ui.button(tr("sidebar.remove_bookmark")).clicked() {
                            acts.push(Act::RemoveBookmark(bb.clone()));
                            ui.close_menu();
                        }
                    });
                }
            }
            ui.add_space(6.0);

            // Storage
            let open = self.section(ui, "storage", glyph::DRIVE, &tr("sidebar.storage"), row_h, false);
            if open {
                let drives = self.drives.lock().unwrap().clone();
                for d in drives {
                    let e = Entry::drive(&d);
                    if !q.is_empty() && !e.name.to_lowercase().contains(&q) {
                        continue;
                    }
                    let tex = self.icons.item_icon(&d.root.to_string_lossy(), 32);
                    let used = if d.total > 0 { Some(1.0 - d.free as f32 / d.total as f32) } else { None };
                    let resp = self.place_row(ui, row_h + 8.0, tex, &e.name, current == d.root, used);
                    let resp = resp.on_hover_text(crate::i18n::trf(
                        "drive.space",
                        &[("free", &fsutil::format_size(d.free)), ("total", &fsutil::format_size(d.total))],
                    ));
                    self.place_actions(&resp, &d.root, mods);
                }
            }
            ui.add_space(6.0);

            // Places
            let open = self.section(ui, "places", glyph::FOLDER, &tr("sidebar.places"), row_h, false);
            if open {
                let mut places: Vec<(String, PathBuf, String)> = vec![(
                    tr("place.this_pc"),
                    PathBuf::new(),
                    icons::this_pc_parsing_name().to_string(),
                )];
                for (key, path) in fsutil::known_folders() {
                    let label = key.map(tr).unwrap_or_else(|| fsutil::display_name(&path));
                    let src = if key == Some("place.recycle_bin") {
                        icons::recycle_bin_parsing_name().to_string()
                    } else {
                        path.to_string_lossy().into_owned()
                    };
                    places.push((label, path, src));
                }
                for (label, path, src) in places {
                    if !q.is_empty() && !label.to_lowercase().contains(&q) {
                        continue;
                    }
                    let tex = self.icons.item_icon(&src, 32);
                    let resp = self.place_row(ui, row_h, tex, &label, current == path, None);
                    self.place_actions(&resp, &path, mods);
                }
            }
            ui.add_space(12.0);
        });
        let _ = round;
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

    /// Collapsible section header; returns whether it is expanded.
    fn section(&mut self, ui: &mut Ui, key: &str, g: char, title: &str, row_h: f32, empty: bool) -> bool {
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, row_h + 4.0), Sense::click());
        let open = !self.collapsed.contains(key) && !empty;
        self.section_header(ui, r, &resp, g, title, Some(open));
        if empty {
            ui.painter().rect_filled(r, 0.0, self.pal.chrome.gamma_multiply(0.5));
        }
        if resp.clicked() && !empty {
            if !self.collapsed.remove(key) {
                self.collapsed.insert(key.to_string());
            }
        }
        open
    }

    fn place_row(&self, ui: &mut Ui, h: f32, tex: Option<TextureId>, label: &str, current: bool, bar: Option<f32>) -> egui::Response {
        let p = &self.pal;
        let w = ui.available_width();
        let (r, resp) = ui.allocate_exact_size(Vec2::new(w, h), Sense::click());
        let inner = r.shrink2(Vec2::new(6.0, 1.0));
        if current {
            ui.painter().rect_filled(inner, widgets::radius(self.opts.round_corners, 5), p.hover);
        } else if resp.hovered() {
            ui.painter().rect_filled(inner, widgets::radius(self.opts.round_corners, 5), p.hover.gamma_multiply(0.7));
        }
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            ui.painter().rect_stroke(inner, widgets::radius(self.opts.round_corners, 5), Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Inside);
        }
        let cy = if bar.is_some() { r.top() + h * 0.4 } else { r.center().y };
        image(ui, tex, Pos2::new(r.left() + 30.0, cy), 16.0);
        let tr_ = Rect::from_min_max(Pos2::new(r.left() + 46.0, cy - 9.0), Pos2::new(r.right() - 8.0, cy + 9.0));
        widgets::paint_truncated(ui, tr_, widgets::simple_job(label, FontId::proportional(self.font_px()), p.text), false);
        if let Some(frac) = bar {
            let br = Rect::from_min_size(Pos2::new(r.left() + 46.0, r.bottom() - 9.0), Vec2::new((r.width() - 80.0).clamp(40.0, 110.0), 4.0));
            ui.painter().rect_filled(br, CornerRadius::same(1), p.control);
            let fill = if frac > 0.9 { p.danger } else { p.accent };
            ui.painter().rect_filled(Rect::from_min_size(br.min, Vec2::new(br.width() * frac.clamp(0.0, 1.0), br.height())), CornerRadius::same(1), fill);
        }
        resp
    }

    fn place_actions(&mut self, resp: &egui::Response, path: &Path, mods: egui::Modifiers) {
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            crate::tab::set_drop_hint(&resp.ctx, (!fsutil::is_this_pc(path)).then(|| path.to_path_buf()));
        }
        if resp.clicked() {
            if mods.ctrl || mods.command {
                self.acts.push(Act::NewTabAt(path.to_path_buf()));
            } else {
                self.acts.push(Act::NavigateActive(path.to_path_buf()));
            }
        }
        if resp.middle_clicked() {
            self.acts.push(Act::NewTabAt(path.to_path_buf()));
        }
        if let Some(payload) = crate::tab::take_dropped_paths(&resp) {
            if !fsutil::is_this_pc(path) {
                self.acts.push(Act::Drop(payload.0.clone(), path.to_path_buf(), mods));
            }
        }
    }
}

/// Parsing name used to fetch the icon of a location.
pub fn icon_source(path: &Path) -> String {
    if fsutil::is_this_pc(path) {
        icons::this_pc_parsing_name().to_string()
    } else {
        path.to_string_lossy().into_owned()
    }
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
/// - in the middle, split / merge / split across the way its row or column
///   runs (`parent_vertical`), side by side when it is alone;
/// - on each side at the edge of the window, a guide for a new panel along
///   that whole side of the window;
/// - on each side next to another panel, a slot on the border between them.
pub(crate) fn tab_guides(panel: Rect, content: Rect, parent_vertical: Option<bool>, alone: bool) -> Vec<Guide> {
    use crate::tab::TabZone;
    let g = |zone, rect| Guide { zone, rect, between: false };
    let c = panel.center();
    let side = Vec2::new(70.0, 93.0);
    let mid = Vec2::new(96.0, 93.0);
    let edge = Vec2::new(118.0, 70.0);
    let mut out = Vec::new();
    if alone {
        let off = mid.x / 2.0 + 12.0 + side.x / 2.0;
        out.push(g(TabZone::Left, Rect::from_center_size(Pos2::new(c.x - off, c.y), side)));
        out.push(g(TabZone::Center, Rect::from_center_size(c, mid)));
        out.push(g(TabZone::Right, Rect::from_center_size(Pos2::new(c.x + off, c.y), side)));
        out.push(g(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, panel.top() + 26.0 + edge.y / 2.0), edge)));
        out.push(g(TabZone::Bottom, Rect::from_center_size(Pos2::new(c.x, panel.bottom() - 8.0 - edge.y / 2.0), edge)));
        return out;
    }
    if parent_vertical == Some(false) {
        // In a row: stacked top / merge / bottom.
        let tall = Vec2::new(96.0, 70.0);
        let big = Vec2::new(96.0, 96.0);
        let off = big.y / 2.0 + 12.0 + tall.y / 2.0;
        out.push(g(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, c.y - off), tall)));
        out.push(g(TabZone::Center, Rect::from_center_size(c, big)));
        out.push(g(TabZone::Bottom, Rect::from_center_size(Pos2::new(c.x, c.y + off), tall)));
    } else {
        let off = mid.x / 2.0 + 12.0 + side.x / 2.0;
        out.push(g(TabZone::Left, Rect::from_center_size(Pos2::new(c.x - off, c.y), side)));
        out.push(g(TabZone::Center, Rect::from_center_size(c, mid)));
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
        out.push(g(TabZone::WindowTop, Rect::from_center_size(Pos2::new(cc.x, content.top() + 20.0 + edge.y / 2.0), edge)));
    } else {
        out.push(between(TabZone::Top, Rect::from_center_size(Pos2::new(c.x, panel.top()), slot_h)));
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
