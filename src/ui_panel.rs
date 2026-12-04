//! A panel: tab strip, toolbar with breadcrumbs, the listing (details, tree,
//! list, icons), the bottom bar and the inspector.

use crate::app::{Act, App, Panel, Popup, BOTTOM_H, HEADER_H, TITLE_H, TOOLBAR_H};
use crate::columns::{self, COUNT, NAME};
use crate::commands::Cmd;
use crate::folder_stats::FolderStats;
use crate::fsutil::{self, Entry};
use crate::i18n::{tr, trf};
use crate::icons::IconCache;
use crate::settings::{Options, ViewMode};
use crate::tab::{DragPaths, Tab};
use crate::theme::{glyph, Palette};
use crate::widgets::{self, highlighted, paint_glyph, paint_icon_button};
use egui::{Align2, Color32, CornerRadius, FontId, Modifiers, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

const UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
const PAD: f32 = 12.0;

/// Icon edge in points for a content zoom percentage.
pub fn zoom_px(zoom: u32) -> f32 {
    let z = zoom.min(100) as f32 / 100.0;
    (16.0 + 240.0 * z * z).round()
}

struct Ctx<'a> {
    pal: Palette,
    opts: &'a Options,
    icons: &'a mut IconCache,
    stats: &'a mut FolderStats,
    acts: &'a mut Vec<Act>,
    cut: &'a HashSet<PathBuf>,
    col_w: &'a mut [f32; crate::columns::COUNT],
    col_order: &'a mut Vec<usize>,
    /// Size of the drive the folder is on (for the volume usage column).
    volume_total: u64,
    /// The column menu of this panel is open.
    menu_open: bool,
    font_px: f32,
    row_h: f32,
    panel: u64,
    active: bool,
    /// The keys go to this listing (not to the sidebar).
    keys: bool,
    mods: Modifiers,
    ppp: f32,
}

impl App {
    pub fn draw_panel(&mut self, ui: &mut Ui, id: u64, rect: Rect, left_reserve: bool, controls: bool) {
        let active = id == self.active_panel;
        let press = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        let pressed_here = press.is_some_and(|p| rect.contains(p));
        if pressed_here {
            self.side_focus = false;
        }
        if pressed_here && !active && self.popup.is_none() {
            self.acts.push(Act::ActivatePanel(id));
        }
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), TITLE_H));
        let tab_rect = self.draw_tab_strip(ui, id, header, left_reserve, controls);

        let below = Rect::from_min_max(Pos2::new(rect.left(), header.bottom()), rect.max);
        ui.painter().rect_filled(below, 0.0, self.pal.bg);
        let Some(pi) = self.panels.iter().position(|p| p.id == id) else { return };

        // Inspector placement
        let (main, insp_rect) = match &self.panels[pi].inspector {
            Some(i) if i.below => {
                let h = crate::app::inspector_extent(below.height(), self.inspector_h, crate::app::INSPECTOR_MIN_H);
                (
                    Rect::from_min_max(below.min, Pos2::new(below.right(), below.bottom() - h)),
                    Some(Rect::from_min_max(Pos2::new(below.left(), below.bottom() - h), below.max)),
                )
            }
            Some(_) => {
                let w = crate::app::inspector_extent(below.width(), self.inspector_w, crate::app::INSPECTOR_MIN_W);
                (
                    Rect::from_min_max(below.min, Pos2::new(below.right() - w, below.bottom())),
                    Some(Rect::from_min_max(Pos2::new(below.right() - w, below.top()), below.max)),
                )
            }
            None => (below, None),
        };
        if pressed_here {
            self.insp_focus = press.zip(insp_rect).is_some_and(|(p, r)| r.contains(p));
        }

        let toolbar = Rect::from_min_size(main.min, Vec2::new(main.width(), TOOLBAR_H));
        let bottom_h = if active { BOTTOM_H } else { 0.0 };
        let list = Rect::from_min_max(Pos2::new(main.left(), toolbar.bottom()), Pos2::new(main.right(), main.bottom() - bottom_h));
        let bottom = Rect::from_min_max(Pos2::new(main.left(), list.bottom()), main.max);

        self.draw_toolbar(ui, pi, toolbar);
        self.draw_listing(ui, pi, list);
        if active {
            self.draw_bottom_bar(ui, pi, bottom);
        }
        if !active && self.opts.inactive_dim > 0.0 {
            // Premultiplied in gamma space as egui blends: an unmultiplied
            // light color would brighten to white instead of fading.
            let a = self.opts.inactive_dim * 200.0 / 255.0;
            ui.painter().rect_filled(Rect::from_min_max(toolbar.min, main.max), 0.0, self.pal.bg.gamma_multiply(a));
        }

        if let Some(ir) = insp_rect {
            let entry = self.panels[pi].tab().cursor_entry().cloned();
            let font = self.opts.inspector_font_size;
            let round = self.opts.round_corners;
            let pal = self.pal;
            let md_id = self.opts.markdown_theme.clone();
            let md = crate::inspector::MarkdownLook { theme: crate::markdown::theme(&md_id, self.dark), id: &md_id, serif: self.serif_fonts };
            let App { panels, icons, .. } = self;
            let insp = panels[pi].inspector.as_mut().unwrap();
            let mut iui = ui.new_child(egui::UiBuilder::new().max_rect(ir).id_salt(("insp", id)));
            iui.set_clip_rect(ir);
            let ev = insp.ui(&mut iui, &pal, ir, entry.as_ref(), font, round, icons, &md);
            if md.theme.serif && !self.serif_fonts && panels[pi].inspector.as_ref().is_some_and(|i| i.shows_markdown()) {
                self.serif_fonts = true;
                crate::theme::install_fonts(&self.ctx, &crate::i18n::current(), true);
            }
            let insp = panels[pi].inspector.as_mut().unwrap();
            match ev {
                crate::inspector::Event::Close => panels[pi].close_inspector(),
                crate::inspector::Event::ToggleLayout => insp.below = !insp.below,
                crate::inspector::Event::FilterMenu(anchor) => {
                    let sel = usize::from(!insp.nearest);
                    self.acts.push(Act::Popup(Popup::InspectorFilter { panel: id, anchor, sel }));
                }
                crate::inspector::Event::ChannelMenu(anchor) => {
                    self.acts.push(Act::Popup(Popup::InspectorChannels { panel: id, anchor, sel: 0 }));
                }
                crate::inspector::Event::ThemeMenu(anchor) => {
                    self.acts.push(Act::Popup(Popup::MarkdownTheme { anchor, sel: 0 }));
                }
                crate::inspector::Event::Reveal(target) => {
                    let tab = panels[pi].tab_mut();
                    if target.is_dir() {
                        tab.navigate(target);
                    } else if let Some(dir) = target.parent() {
                        tab.navigate_select(dir.to_path_buf(), target);
                    }
                }
                crate::inspector::Event::None => {}
            }
            let layout = panels[pi].inspector.as_ref().map(|i| i.below);
            if let Some(insp_below) = layout {
                self.inspector_resizer(ui, id, below, ir, insp_below);
            }
        }
        if active && !self.side_focus {
            let mut ids = Vec::new();
            self.root.leaves(&mut ids);
            match insp_rect {
                Some(ir) if self.insp_focus => focus_outline(ui, self.pal.accent, ir, None, self.opts.round_corners),
                Some(_) => focus_outline(ui, self.pal.accent, main, tab_rect, self.opts.round_corners),
                None if ids.len() > 1 => focus_outline(ui, self.pal.accent, below, tab_rect, self.opts.round_corners),
                None => {}
            }
        }
    }

    /// Drag handle on the edge between the listing and the inspector `ir`
    /// in `area`; a double click puts back the default size.
    fn inspector_resizer(&mut self, ui: &mut Ui, id: u64, area: Rect, ir: Rect, below: bool) {
        let r = if below {
            Rect::from_min_max(Pos2::new(ir.left(), ir.top() - 3.0), Pos2::new(ir.right(), ir.top() + 2.0))
        } else {
            Rect::from_min_max(Pos2::new(ir.left() - 2.0, ir.top()), Pos2::new(ir.left() + 3.0, ir.bottom()))
        };
        let resp = ui.interact(r, ui.id().with(("insp_resize", id)), Sense::click_and_drag());
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(if below { egui::CursorIcon::ResizeVertical } else { egui::CursorIcon::ResizeHorizontal });
            let line = if below {
                Rect::from_min_max(Pos2::new(ir.left(), ir.top() - 1.0), Pos2::new(ir.right(), ir.top() + 1.0))
            } else {
                Rect::from_min_max(Pos2::new(ir.left() - 1.0, ir.top()), Pos2::new(ir.left() + 1.0, ir.bottom()))
            };
            ui.painter().rect_filled(line, 0.0, self.pal.accent);
        }
        if widgets::double_clicked(&resp) {
            if below {
                self.inspector_h = crate::app::INSPECTOR_H;
            } else {
                self.inspector_w = crate::app::INSPECTOR_W;
            }
        } else if resp.dragged() {
            if let Some(pos) = resp.interact_pointer_pos() {
                let (min, max) = (crate::app::INSPECTOR_MIN, crate::app::INSPECTOR_MAX);
                if below && area.height() > 0.0 {
                    let h = crate::app::inspector_extent(area.height(), (area.bottom() - pos.y) / area.height(), crate::app::INSPECTOR_MIN_H);
                    self.inspector_h = (h / area.height()).clamp(min, max);
                } else if !below && area.width() > 0.0 {
                    let w = crate::app::inspector_extent(area.width(), (area.right() - pos.x) / area.width(), crate::app::INSPECTOR_MIN_W);
                    self.inspector_w = (w / area.width()).clamp(min, max);
                }
            }
        }
    }

    // ------------------------------------------------------------ toolbar

    fn draw_toolbar(&mut self, ui: &mut Ui, pi: usize, r: Rect) {
        let p = self.pal;
        let round = self.opts.round_corners;
        let id = self.panels[pi].id;
        let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(6.0, 1.0))).layout(egui::Layout::left_to_right(egui::Align::Center)).id_salt(("toolbar", id)));
        tui.spacing_mut().item_spacing.x = 2.0;
        let (can_back, can_fwd, can_up, subfolders, path, tab_id) = {
            let t = self.panels[pi].tab();
            (!t.back.is_empty(), !t.forward.is_empty(), !fsutil::is_this_pc(&t.path), t.subfolders, t.path.clone(), t.id)
        };
        let s = 28.0;
        if widgets::icon_button(&mut tui, &p, glyph::BACK, s, can_back, false, round).on_hover_text(tr("cmd.back")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Back));
        }
        if widgets::icon_button(&mut tui, &p, glyph::FORWARD, s, can_fwd, false, round).on_hover_text(tr("cmd.forward")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Forward));
        }
        if widgets::icon_button(&mut tui, &p, glyph::UP, s, can_up, false, round).on_hover_text(tr("cmd.up")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Up));
        }
        let hist = widgets::icon_button(&mut tui, &p, glyph::CHEVRON_DOWN, s, can_back || can_fwd, false, round);
        if hist.on_hover_text(tr("toolbar.history")).clicked() {
            self.acts.push(Act::Popup(Popup::History { panel: id, pos: tui.min_rect().right_bottom(), sel: 0 }));
        }
        separator(&tui, &p);
        // "Include subfolders" is in the panel menu (⋮), as in File Pilot's.
        let _ = subfolders;
        let marked = self.is_bookmarked(&path);
        if widgets::icon_button(&mut tui, &p, if marked { glyph::STAR_FILLED } else { glyph::STAR }, s, can_up, false, round)
            .on_hover_text(tr("cmd.toggle_bookmark"))
            .clicked()
        {
            self.acts.push(Act::ToggleBookmarkPath(path.clone()));
        }
        separator(&tui, &p);

        let crumbs_left = tui.cursor().left();
        let more_rect = Rect::from_center_size(Pos2::new(r.right() - 20.0, r.center().y), Vec2::new(26.0, 26.0));
        let crumbs = Rect::from_min_max(Pos2::new(crumbs_left + 4.0, r.top() + 2.0), Pos2::new(more_rect.left() - 6.0, r.bottom() - 2.0));

        let _ = tab_id;
        self.draw_crumbs(ui, pi, crumbs);

        let mr = ui.interact(more_rect, ui.id().with(("more", id)), Sense::click());
        paint_icon_button(ui, &p, more_rect, &mr, '\u{0}', true, false, round);
        widgets::paint_more(ui, more_rect.center(), p.text);
        if mr.clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::PanelMenu { panel: id, pos: more_rect.left_bottom(), sel: 0 }));
        }
    }

    fn draw_crumbs(&mut self, ui: &mut Ui, pi: usize, area: Rect) {
        let p = self.pal;
        let id = self.panels[pi].id;
        let t = self.panels[pi].tab();
        let drives = self.drives.lock().map(|d| d.clone()).unwrap_or_default();
        let segs = crumb_segments(&t.path, t.crumb_tail.as_deref(), self.opts.path_breadcrumbs, &drives);
        let font = FontId::proportional(self.font_px());
        let sep_w = 18.0;
        let widths: Vec<f32> = segs
            .iter()
            .map(|s| ui.painter().layout_no_wrap(s.label.clone(), font.clone(), p.text).size().x + 10.0)
            .collect();
        let mut start = 0;
        let total = |from: usize| widths[from..].iter().sum::<f32>() + sep_w * (widths.len() - from) as f32;
        while start + 1 < segs.len() && total(start) > area.width() {
            start += 1;
        }
        // Clicking the empty area opens the address bar.
        let bg = ui.interact(area, ui.id().with(("crumbs", id)), Sense::click());
        if bg.clicked() {
            self.acts.push(Act::Address(id));
        }
        let painter = ui.painter().with_clip_rect(area);
        let mut x = area.left();
        let last_current = segs.iter().rposition(|s| !s.tail).unwrap_or(0);
        for i in start..segs.len() {
            let s = &segs[i];
            let w = widths[i];
            let r = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(w, area.height()));
            let resp = ui.interact(r.intersect(area), ui.id().with(("crumb", id, i)), Sense::click());
            if resp.hovered() {
                painter.rect_filled(r.shrink2(Vec2::new(0.0, 2.0)), widgets::radius(self.opts.round_corners, 4), p.hover);
            }
            let color = if s.tail {
                p.icon_disabled
            } else if i == last_current {
                p.text
            } else {
                p.text_dim
            };
            painter.text(r.center(), Align2::CENTER_CENTER, &s.label, font.clone(), color);
            if resp.clicked() {
                self.acts.push(Act::Navigate(id, s.path.clone()));
            }
            if let Some(payload) = crate::tab::take_dropped_paths(&resp) {
                let mods = ui.input(|i| i.modifiers);
                self.acts.push(Act::ActivatePanel(id));
                self.acts.push(Act::Drop(payload.0.clone(), s.path.clone(), mods));
            }
            x += w;
            if i + 1 < segs.len() || !s.tail {
                let sr = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(sep_w, area.height()));
                let sresp = ui.interact(sr.intersect(area), ui.id().with(("crumbsep", id, i)), Sense::click());
                if sresp.hovered() {
                    painter.rect_filled(sr.shrink2(Vec2::new(0.0, 2.0)), widgets::radius(self.opts.round_corners, 4), p.hover);
                }
                painter.text(sr.center(), Align2::CENTER_CENTER, glyph::CHEVRON_RIGHT_SMALL, crate::theme::icon_font(9.0), p.text_dim);
                if sresp.clicked() {
                    self.acts.push(Act::ActivatePanel(id));
                    self.acts.push(Act::Popup(Popup::Folder {
                        panel: id,
                        dir: s.path.clone(),
                        pos: sr.left_bottom(),
                        sel: 0,
                        items: if fsutil::is_this_pc(&s.path) {
                            crate::platform::list_drives().into_iter().map(|d| d.root).collect()
                        } else {
                            fsutil::list_subdirs(&s.path, self.opts.show_hidden)
                        },
                    }));
                }
                x += sep_w;
            }
        }
    }

    // ------------------------------------------------------------ listing

    fn draw_listing(&mut self, ui: &mut Ui, pi: usize, area: Rect) {
        let font_px = self.font_px();
        let view = self.panels[pi].tab().view;
        let zoom = self.panels[pi].tab().zoom;
        // Rows keep small icons; only the icon views scale with the zoom.
        let icon = if view.is_icons() { zoom_px(zoom) } else { 16.0 };
        let row_h = self.row_h(if view.is_icons() { 16.0 } else { icon });
        let ppp = ui.ctx().pixels_per_point();
        let mods = ui.input(|i| i.modifiers);
        let active = self.panels[pi].id == self.active_panel;

        // Ctrl + wheel zooms the content.
        let zoom_delta = ui.input(|i| i.zoom_delta());
        if zoom_delta != 1.0 && ui.rect_contains_pointer(area) {
            self.panels[pi].tab_mut().zoom_step(zoom_delta > 1.0);
        }

        // The tab's own columns are the working copy while it is drawn.
        let swap_id = self.panels[pi].id;
        self.swap_columns(swap_id);
        let volume_total = volume_total(&self.drives, &self.panels[pi].tab().path);
        let menu_open = matches!(self.popup, Some(Popup::ColumnMenu { panel, .. }) if panel == self.panels[pi].id);
        let App { panels, icons, stats, acts, opts, cut_set, col_w, col_order, pal, .. } = self;
        let panel: &mut Panel = &mut panels[pi];
        let mut cx = Ctx {
            pal: *pal,
            opts,
            icons,
            stats,
            acts,
            cut: cut_set,
            col_w,
            col_order,
            volume_total,
            menu_open,
            font_px,
            row_h,
            panel: panel.id,
            active,
            keys: active && !self.side_focus,
            mods,
            ppp,
        };
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("list", panel.id)).layout(egui::Layout::top_down(egui::Align::Min)));
        lui.set_clip_rect(area);

        if let Some(err) = panel.tab().error.clone() {
            lui.painter().text(area.center_top() + Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, format!("⚠ {err}"), FontId::proportional(font_px), cx.pal.danger);
        } else if panel.tab().rows.is_empty() && panel.tab().is_loading() && panel.tab().load_started.elapsed() > std::time::Duration::from_millis(400) {
            // A slow place (the network): say it is being read.
            let key = if fsutil::is_network(&panel.tab().path) { "panel.searching_network" } else { "palette.loading" };
            lui.painter().text(area.center_top() + Vec2::new(0.0, 60.0), Align2::CENTER_CENTER, tr(key), FontId::proportional(font_px), cx.pal.text_dim);
            lui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        match view {
            ViewMode::Details | ViewMode::Tree => {
                let header = Rect::from_min_size(area.min, Vec2::new(area.width(), HEADER_H));
                let cols = column_layout(&lui, &mut cx, header, panel.tab().id);
                draw_header(&mut lui, &mut cx, panel.tab_mut(), header, &cols);
                let body = Rect::from_min_max(Pos2::new(area.left(), header.bottom()), area.max);
                panel.page_rows = ((body.height() / row_h) as usize).max(1);
                draw_details(&mut lui, &mut cx, panel.tab_mut(), body, &cols, view == ViewMode::Tree, icon);
            }
            ViewMode::List => {
                let rows_per_col = draw_list_view(&mut lui, &mut cx, panel.tab_mut(), area, icon);
                panel.grid.0 = rows_per_col.max(1);
                panel.page_rows = rows_per_col.max(1);
            }
            _ => {
                let per_row = draw_icons_view(&mut lui, &mut cx, panel.tab_mut(), area, icon);
                panel.grid.1 = per_row.max(1);
                panel.page_rows = per_row.max(1) * 3;
            }
        }
        self.swap_columns(swap_id);
    }

    // ------------------------------------------------------------ bottom bar

    fn draw_bottom_bar(&mut self, ui: &mut Ui, pi: usize, r: Rect) {
        let p = self.pal;
        let round = self.opts.round_corners;
        let id = self.panels[pi].id;
        let font = FontId::proportional(self.font_px());
        ui.painter().rect_filled(r, 0.0, p.bg);
        let inner = r.shrink2(Vec2::new(6.0, 4.0));

        // Filter box
        let filter_w = (inner.width() * 0.4).clamp(150.0, 320.0);
        let fb = Rect::from_min_size(inner.min, Vec2::new(filter_w, inner.height()));
        ui.painter().rect_filled(fb, widgets::radius(round, 6), p.chrome);
        paint_glyph(ui, Pos2::new(fb.left() + 14.0, fb.center().y), glyph::SEARCH, 12.0, p.text_dim);
        let (total, has_filter, subfolders, loading) = {
            let t = self.panels[pi].tab();
            (t.counts.dirs + t.counts.files, !t.filter.is_empty(), t.subfolders, t.is_loading())
        };
        let buttons = if has_filter { 5 } else { 1 };
        let btn_w = 26.0;
        let te_rect = Rect::from_min_max(Pos2::new(fb.left() + 26.0, fb.top() + 3.0), Pos2::new(fb.right() - btn_w * buttons as f32 - 4.0, fb.bottom() - 2.0));
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(te_rect).id_salt(("filter", id)));
        let te_id = egui::Id::new(("filter_te", id));
        let mut text = self.panels[pi].tab().filter.clone();
        let resp = fui.add(
            egui::TextEdit::singleline(&mut text)
                .id(te_id)
                .frame(false)
                .font(font.clone())
                .hint_text(egui::RichText::new(trf("filter.hint", &[("count", &total)])).color(p.text_dim))
                .desired_width(te_rect.width()),
        );
        let menu_changed = widgets::edit_menu(&resp, &mut text, true);
        // A press outside the filter box leaves it (its text stays): the
        // keys go back to the listing.
        let pressed_outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pos| !fb.contains(pos)));
        if self.filter_focus && id == self.active_panel && pressed_outside && !widgets::edit_menu_open(ui.ctx()) {
            self.filter_focus = false;
            resp.surrender_focus();
        }
        if self.filter_focus && id == self.active_panel {
            if !resp.has_focus() {
                resp.request_focus();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), te_id) {
                    let n = text.chars().count();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
                    state.store(ui.ctx(), te_id);
                }
            }
        }
        if resp.gained_focus() {
            self.filter_focus = true;
        }
        if resp.lost_focus() && !widgets::edit_menu_open(ui.ctx()) {
            self.filter_focus = false;
        }
        if resp.changed() || menu_changed {
            self.panels[pi].tab_mut().set_filter(text);
        }
        let mut bx = fb.right() - btn_w - 2.0;
        let mut add_btn = |ui: &mut Ui, g: char, on: bool, tip: String| -> bool {
            let br = Rect::from_min_size(Pos2::new(bx, fb.top() + 1.0), Vec2::new(btn_w, fb.height() - 2.0));
            bx -= btn_w;
            let resp = ui.interact(br, ui.id().with(("fbtn", id, g as u32)), Sense::click());
            paint_icon_button(ui, &p, br, &resp, g, true, on, round);
            resp.on_hover_text(tip).clicked()
        };
        if has_filter {
            if add_btn(ui, glyph::CLOSE, false, tr("filter.clear")) {
                self.panels[pi].tab_mut().set_filter(String::new());
                self.filter_focus = false;
            }
            if add_btn(ui, glyph::RETURN, false, tr("cmd.activate")) {
                self.acts.push(Act::Cmd(Cmd::Activate));
            }
            if add_btn(ui, glyph::ACCEPT, false, tr("filter.select_matches")) {
                self.panels[pi].tab_mut().select_all();
            }
            if add_btn(ui, glyph::CLEAR_FILTER, false, tr("filter.types")) {
                self.acts.push(Act::Cmd(Cmd::TypesDropdown));
            }
        }
        if add_btn(ui, glyph::SUBFOLDERS, subfolders, tr("cmd.toggle_subfolders")) {
            self.acts.push(Act::Cmd(Cmd::ToggleSubfolders));
        }

        // Right cluster: folder / file counts (click to hide them), folder
        // order, view and zoom -- laid out like File Pilot's.
        let t = self.panels[pi].tab();
        let c = t.counts;
        let (hide_dirs, hide_files, order) = (t.hide_dirs, t.hide_files, t.folder_order);
        let frac = |shown: usize, total: usize| {
            if shown == total {
                short_count(total)
            } else {
                format!("{}/{}", short_count(shown), short_count(total))
            }
        };
        let dirs = frac(c.dirs, c.dirs_total);
        let files = frac(c.files, c.files_total);
        let any_hidden = c.dirs < c.dirs_total || c.files < c.files_total;
        let sel = t.selected.len();
        let view_label = tr(t.view.label_key());
        let zoom = t.zoom;
        let view_glyph = match t.view {
            ViewMode::Details => glyph::LIST,
            ViewMode::Tree => glyph::TREE,
            ViewMode::List => glyph::LIST,
            _ => glyph::IMAGE,
        };
        let galley = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), p.text).size().x;
        let sel_text = if sel > 1 { trf("status.selected", &[("count", &sel)]) } else { String::new() };
        let dir_w = 26.0 + galley(&dirs) + 6.0;
        let file_w = 26.0 + galley(&files) + 6.0;
        let view_w = 26.0 + galley(&view_label) + 8.0;
        let cluster_w = 6.0 + dir_w + 2.0 + file_w + 4.0 + 30.0 + 8.0 + view_w + 6.0 + 46.0;
        let cl = Rect::from_min_max(Pos2::new(inner.right() - cluster_w, inner.top()), inner.max);
        ui.painter().rect_filled(cl, widgets::radius(round, 6), p.chrome);
        let cy = cl.center().y;
        let mut x = cl.left() + 6.0;

        // Folder / file counts: toggles that take them out of the listing.
        let counts = [
            (dir_w, glyph::FOLDER, dirs.clone(), hide_dirs, Cmd::ToggleFolders, "bottom.folders_listed", "bottom.folders_hidden", "cmd.toggle_folders"),
            (file_w, glyph::PAGE, files.clone(), hide_files, Cmd::ToggleFiles, "bottom.files_listed", "bottom.files_hidden", "cmd.toggle_files"),
        ];
        for (w, g, text, hidden, cmd, on_key, off_key, cmd_key) in counts {
            let r = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(w, cl.height() - 4.0));
            let resp = ui.interact(r, ui.id().with(("count", id, g as u32)), Sense::click());
            if hidden {
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.accent.gamma_multiply(0.35));
            } else if resp.hovered() {
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.hover);
            }
            let gc = Pos2::new(r.left() + 12.0, cy);
            paint_glyph(ui, gc, g, 13.0, p.text);
            if hidden {
                ui.painter().line_segment([gc + Vec2::new(-7.0, 7.0), gc + Vec2::new(7.0, -7.0)], Stroke::new(1.3_f32, p.text));
            }
            ui.painter().text(Pos2::new(r.left() + 24.0, cy), Align2::LEFT_CENTER, &text, font.clone(), p.text);
            let mut tip = tr(if hidden { off_key } else { on_key });
            if !hidden && any_hidden && !self.opts.show_hidden {
                tip.push('\n');
                tip.push_str(&tr("bottom.excluding_hidden"));
            }
            tip.push('\n');
            tip.push_str(&trf("bottom.cmd", &[("name", &tr(cmd_key))]));
            if resp.on_hover_text(tip).clicked() {
                self.acts.push(Act::ActivatePanel(id));
                self.acts.push(Act::Cmd(cmd));
            }
            x += w + 2.0;
        }

        // Folder order: cycles folders first -> files first -> mixed.
        x += 2.0;
        let ff = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(30.0, cl.height() - 4.0));
        let ffr = ui.interact(ff, ui.id().with(("ff", id)), Sense::click());
        if ffr.hovered() {
            ui.painter().rect_filled(ff, widgets::radius(round, 4), p.hover);
        }
        paint_folder_order(ui, ff.center(), order, p.text);
        let tip = format!("{}\n{}", tr(order.label_key()), trf("bottom.cmd", &[("name", &tr("cmd.cycle_folders_order"))]));
        if ffr.on_hover_text(tip).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::CycleFoldersOrder));
        }
        x += 30.0 + 4.0;
        ui.painter().vline(x, cl.y_range().shrink(6.0), Stroke::new(1.0_f32, p.border));
        x += 4.0;

        // View button and zoom box both open the view / zoom popup.
        let vr = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(view_w, cl.height() - 4.0));
        let vresp = ui.interact(vr, ui.id().with(("viewbtn", id)), Sense::click());
        if vresp.hovered() {
            ui.painter().rect_filled(vr, widgets::radius(round, 4), p.hover);
        }
        paint_glyph(ui, Pos2::new(vr.left() + 12.0, cy), view_glyph, 13.0, p.text);
        ui.painter().text(Pos2::new(vr.left() + 26.0, cy), Align2::LEFT_CENTER, &view_label, font.clone(), p.text);
        let zr = Rect::from_min_max(Pos2::new(cl.right() - 46.0, cl.top() + 3.0), cl.max - Vec2::new(4.0, 3.0));
        let zresp = ui.interact(zr, ui.id().with(("zoom", id)), Sense::click_and_drag());
        // The zoom box is a small progress bar.
        ui.painter().rect_filled(zr, widgets::radius(round, 4), p.control);
        if zoom > 0 {
            let fill = Rect::from_min_size(zr.min, Vec2::new(zr.width() * zoom as f32 / 100.0, zr.height()));
            ui.painter().rect_filled(fill, widgets::radius(round, 4), p.accent);
        }
        ui.painter().text(zr.center(), Align2::CENTER_CENTER, format!("{zoom}%"), font.clone(), if zoom > 0 { Color32::WHITE } else { p.text });
        if zresp.dragged() {
            // Dragging the box sideways scrubs the zoom.
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            let acc_id = ui.id().with(("zoom_acc", id));
            let acc = ui.data_mut(|d| {
                let v = d.get_temp_mut_or(acc_id, 0.0f32);
                *v += zresp.drag_delta().x * 0.5;
                let whole = v.trunc();
                *v -= whole;
                whole
            });
            if acc != 0.0 {
                let t = self.panels[pi].tab_mut();
                let z = (t.zoom as f32 + acc).clamp(0.0, 100.0) as u32;
                t.set_zoom(z);
            }
        }
        let anchor = Rect::from_min_max(vr.min, zr.max);
        if vresp.clicked() || zresp.on_hover_text(tr("bottom.zoom")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::ViewMenu { panel: id, pos: anchor.right_top(), sel: 0 }));
        }

        // Middle: selection, jobs, loading
        let mid = Rect::from_min_max(Pos2::new(fb.right() + 10.0, inner.top()), Pos2::new(cl.left() - 10.0, inner.bottom()));
        let mut mx = mid.left();
        if loading {
            let sp = Rect::from_center_size(Pos2::new(mx + 9.0, mid.center().y), Vec2::splat(14.0));
            egui::Spinner::new().size(14.0).color(p.text_dim).paint_at(ui, sp);
            mx += 24.0;
        }
        if !sel_text.is_empty() {
            ui.painter().text(Pos2::new(mx, mid.center().y), Align2::LEFT_CENTER, &sel_text, font.clone(), p.text_dim);
            mx += galley(&sel_text) + 12.0;
        }
        let mut list_toggle = None;
        let mut list_at = None;
        for job in &self.jobs {
            if mx + 120.0 > mid.right() {
                break;
            }
            let jr = Rect::from_min_size(Pos2::new(mx, mid.center().y - 3.0), Vec2::new(90.0, 6.0));
            // The bar opens the list of the job's items (each can be called off).
            let bresp = ui.interact(jr.expand2(Vec2::new(2.0, 8.0)), ui.id().with(("jobbar", job.id)), Sense::click());
            let open = self.job_list == Some(job.id);
            ui.painter().rect_filled(jr, CornerRadius::same(3), if bresp.hovered() || open { p.hover } else { p.control });
            ui.painter().rect_filled(Rect::from_min_size(jr.min, Vec2::new(90.0 * job.fraction(), 6.0)), CornerRadius::same(3), p.accent);
            if bresp.on_hover_text(tr("job.items")).clicked() {
                list_toggle = Some(job.id);
            }
            if open {
                list_at = Some(jr.left_top());
            }
            let xr = Rect::from_center_size(Pos2::new(jr.right() + 12.0, mid.center().y), Vec2::splat(18.0));
            let xresp = ui.interact(xr, ui.id().with(("jobx", mx as i32)), Sense::click());
            paint_glyph(ui, xr.center(), glyph::CLOSE, 9.0, if xresp.hovered() { p.text } else { p.text_dim });
            if xresp.on_hover_text(tr("job.cancel")).clicked() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            mx += 120.0;
        }
        if let Some(id) = list_toggle {
            self.job_list = if self.job_list == Some(id) { None } else { Some(id) };
        }
        if let (Some(id), Some(at)) = (self.job_list, list_at) {
            self.draw_job_items(ui.ctx(), id, at, &font);
        } else if self.job_list.is_some_and(|id| !self.jobs.iter().any(|j| j.id == id)) {
            self.job_list = None;
        }
    }

    /// The items of a running job above its bar in the status bar: name,
    /// progress and × to call each one off.
    fn draw_job_items(&mut self, ctx: &egui::Context, id: u64, at: Pos2, font: &FontId) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id) else {
            self.job_list = None;
            return;
        };
        let items = job.items();
        let p = self.pal;
        let row_h = (self.font_px() + 12.0).round();
        let width = 340.0;
        let shown = items.len().min(12);
        let height = (shown.max(1) as f32) * row_h + 12.0;
        let pos = Pos2::new(at.x - 8.0, at.y - height - 12.0);
        let mut cancel = None;
        let area = egui::Area::new(egui::Id::new(("job_items", id))).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.popup)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(widgets::radius(self.opts.round_corners, 8))
                .shadow(ctx.style().visuals.popup_shadow)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_width(width);
                    if items.is_empty() {
                        ui.label(egui::RichText::new(tr("job.items_none")).color(p.text_dim));
                    }
                    egui::ScrollArea::vertical().max_height(12.0 * row_h).show(ui, |ui| {
                        for it in &items {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                            let bar = Rect::from_min_max(Pos2::new(r.left() + 4.0, r.top() + 3.0), Pos2::new(r.right() - 30.0, r.bottom() - 3.0));
                            // Finished items in gray, so their state reads clearly.
                            let running = matches!(it.state, crate::ops::ItemState::Waiting | crate::ops::ItemState::Running);
                            let tone = if running { p.accent } else { p.text_dim };
                            ui.painter().rect(bar, CornerRadius::same(4), tone.gamma_multiply(0.18), Stroke::new(1.0_f32, tone.gamma_multiply(0.8)), StrokeKind::Inside);
                            let done = Rect::from_min_max(bar.min, Pos2::new(bar.left() + bar.width() * it.fraction, bar.bottom()));
                            if done.width() > 0.5 && running {
                                ui.painter().rect_filled(done, CornerRadius::same(4), p.accent.gamma_multiply(0.7));
                            }
                            use crate::ops::ItemState;
                            let pct = match it.state {
                                ItemState::Done => tr("busy.done"),
                                ItemState::Cancelled => tr("busy.cancelled"),
                                ItemState::Failed => tr("busy.failed"),
                                ItemState::Waiting | ItemState::Running => format!("{}%", (it.fraction * 100.0).floor() as u32),
                            };
                            let live = matches!(it.state, ItemState::Waiting | ItemState::Running);
                            let text = p.text;
                            let name_r = Rect::from_min_max(Pos2::new(bar.left() + 8.0, bar.top()), Pos2::new(bar.right() - 72.0, bar.bottom()));
                            widgets::paint_truncated(ui, name_r, widgets::simple_job(&fsutil::display_name(&it.path), font.clone(), text), false);
                            ui.painter().text(Pos2::new(bar.right() - 6.0, bar.center().y), Align2::RIGHT_CENTER, pct, font.clone(), text);
                            // Finished items stay (rows do not move), without ×.
                            if live {
                                let xr = Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(20.0));
                                let x = ui.interact(xr, ui.id().with(("job_item_x", &it.path)), Sense::click());
                                if x.hovered() {
                                    ui.painter().rect_filled(xr, CornerRadius::same(3), p.hover);
                                }
                                paint_glyph(ui, xr.center(), glyph::CLOSE, 9.0, p.text);
                                if x.on_hover_text(tr("job.cancel_item")).clicked() {
                                    cancel = Some(it.path.clone());
                                }
                            }
                        }
                    });
                });
        });
        if let Some(path) = cancel {
            self.acts.push(Act::CancelBusy(path));
        }
        // A press elsewhere closes the list (the bar itself toggles it).
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.response.rect.contains(q) && q.distance(at) > 60.0));
        if pressed_outside {
            self.job_list = None;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// "4800" -> "4.8K", as File Pilot abbreviates large counts.
fn short_count(n: usize) -> String {
    if n >= 1000 {
        let k = n as f32 / 1000.0;
        if k < 10.0 {
            format!("{:.1}K", k).replace(".0K", "K")
        } else {
            format!("{}K", k.round() as usize)
        }
    } else {
        n.to_string()
    }
}

/// Icon of the folder order button: which kind is listed on top.
fn paint_folder_order(ui: &Ui, c: Pos2, order: crate::tab::FolderOrder, color: Color32) {
    use crate::tab::FolderOrder;
    match order {
        FolderOrder::FoldersFirst => {
            paint_glyph(ui, c + Vec2::new(0.0, -3.0), glyph::FOLDER, 11.0, color);
            ui.painter().hline((c.x - 6.0)..=(c.x + 6.0), c.y + 5.0, Stroke::new(1.2_f32, color));
        }
        FolderOrder::FilesFirst => {
            paint_glyph(ui, c + Vec2::new(0.0, -3.0), glyph::PAGE, 11.0, color);
            ui.painter().hline((c.x - 6.0)..=(c.x + 6.0), c.y + 5.0, Stroke::new(1.2_f32, color));
        }
        FolderOrder::Mixed => {
            paint_glyph(ui, c + Vec2::new(-3.0, -2.0), glyph::PAGE, 10.0, color);
            paint_glyph(ui, c + Vec2::new(3.0, 2.0), glyph::FOLDER, 10.0, color);
        }
    }
}

fn separator(ui: &Ui, p: &Palette) {
    let x = ui.cursor().left() + 4.0;
    let r = ui.max_rect();
    ui.painter().vline(x, (r.center().y - 9.0)..=(r.center().y + 9.0), Stroke::new(1.0_f32, p.border));
    // reserve the space
    let _ = ui;
}

struct Crumb {
    label: String,
    path: PathBuf,
    tail: bool,
}

/// "Label (E:)" for a drive's root, as in the sidebar; other roots as they are.
fn volume_label(root: &Path, drives: &[crate::platform::DriveInfo]) -> String {
    drives
        .iter()
        .find(|d| d.root == root || d.root.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(root.to_string_lossy().trim_end_matches('\\')))
        .map(|d| Entry::drive(d).name)
        .unwrap_or_else(|| fsutil::display_name(root))
}

fn crumb_segments(path: &Path, tail: Option<&Path>, show_tail: bool, drives: &[crate::platform::DriveInfo]) -> Vec<Crumb> {
    if fsutil::is_network(path) {
        return vec![Crumb { label: fsutil::display_name(path), path: path.to_path_buf(), tail: false }];
    }
    if fsutil::is_this_pc(path) {
        let mut v = vec![Crumb { label: fsutil::display_name(path), path: PathBuf::new(), tail: false }];
        if let (true, Some(t)) = (show_tail, tail) {
            let mut acc = Vec::new();
            for a in t.ancestors() {
                acc.push(a.to_path_buf());
            }
            for a in acc.into_iter().rev() {
                v.push(Crumb { label: fsutil::display_name(&a), path: a, tail: true });
            }
        }
        return v;
    }
    let full = match (show_tail, tail) {
        (true, Some(t)) if t.starts_with(path) => t.to_path_buf(),
        _ => path.to_path_buf(),
    };
    let mut ancestors: Vec<PathBuf> = full.ancestors().map(Path::to_path_buf).collect();
    ancestors.reverse();
    // As in File Pilot: "This PC › Volume (E:) › ..." (network shares start
    // at the share).
    let mut out = Vec::new();
    let unc = full.to_string_lossy().starts_with("\\\\");
    if !unc {
        out.push(Crumb { label: tr("place.this_pc"), path: PathBuf::new(), tail: false });
    } else {
        // A server alone reads as "\\NAS" with "\" above it: not a place.
        ancestors.retain(|a| fsutil::is_unc(a));
        // Computers are in Network (Linux is not).
        if !ancestors.first().is_some_and(|a| fsutil::is_wsl_root(a) || fsutil::unc_share_server(a).is_some_and(|s| fsutil::is_wsl_root(Path::new(&s)))) {
            let n = PathBuf::from(crate::shell::NETWORK);
            out.push(Crumb { label: fsutil::display_name(&n), path: n, tail: false });
        }
    }
    if let Some(server) = ancestors.first().and_then(|a| fsutil::unc_share_server(a)) {
        let sp = PathBuf::from(server);
        out.push(Crumb { label: fsutil::display_name(&sp), path: sp, tail: false });
    }
    for (k, a) in ancestors.into_iter().enumerate() {
        let is_tail = a.components().count() > path.components().count();
        let label = if k == 0 { volume_label(&a, drives) } else { fsutil::display_name(&a) };
        out.push(Crumb { label, path: a, tail: is_tail });
    }
    out
}

// ---------------------------------------------------------------- columns

struct Cols {
    check: Option<Rect>,
    /// Where the checkbox column ends (the left edge of the columns): a
    /// press left of it toggles the item, as with Ctrl.
    check_end: f32,
    /// Where each column is drawn, by column id (hidden ones are empty).
    at: [(f32, f32); COUNT],
    /// Where each column is heading; `at` slides there while a column is
    /// being moved.
    slots: [(f32, f32); COUNT],
    /// A press anywhere in a row chooses its item (an option).
    whole_row: bool,
}

impl Cols {
    fn name(&self) -> (f32, f32) {
        self.at[NAME]
    }

    /// What a press at `x` in a row does: only the checkbox and name
    /// columns choose the item; the other columns are like the empty part
    /// of the listing (unless the option makes the whole row choose it).
    fn pick(&self, x: f32) -> Pick {
        let (l, r) = self.name();
        if self.check.is_some() && x < self.check_end {
            Pick::Check
        } else if self.whole_row || (x >= l && x < r) {
            Pick::Item
        } else {
            Pick::Empty
        }
    }

    /// The parts of `l..r` where a press chooses the item: the checkbox and
    /// name columns (all of it when the whole row chooses it).
    fn live_spans(&self, l: f32, r: f32) -> Vec<(f32, f32)> {
        if self.whole_row {
            return vec![(l, r)];
        }
        let mut out = vec![(self.name().0.max(l), self.name().1.min(r))];
        if self.check.is_some() {
            out.push((l, self.check_end.min(r)));
        }
        out.retain(|(a, b)| b - a > 0.5);
        out
    }

    /// The parts of `l..r` where a press does not choose the item (none
    /// when the whole row chooses it).
    fn dead_spans(&self, l: f32, r: f32) -> Vec<(f32, f32)> {
        if self.whole_row {
            return Vec::new();
        }
        let mut live = vec![self.name()];
        if self.check.is_some() {
            live.push((l, self.check_end));
        }
        live.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out = Vec::new();
        let mut x = l;
        for (a, b) in live {
            if a.min(r) > x {
                out.push((x, a.min(r)));
            }
            x = x.max(b);
        }
        if r > x {
            out.push((x, r));
        }
        out.retain(|(a, b)| b - a > 0.5);
        out
    }
}

/// Shades the parts of a listing where a click does not choose the item,
/// within `area` (the ends keep the corners of `rad`).
fn shade_dead(ui: &Ui, spans: &[(f32, f32)], area: Rect, rad: CornerRadius, color: Color32) {
    for &(a, b) in spans {
        let r = Rect::from_min_max(Pos2::new(a, area.top()), Pos2::new(b, area.bottom()));
        let first = a <= area.left() + 0.5;
        let last = b >= area.right() - 0.5;
        let corners = CornerRadius {
            nw: if first { rad.nw } else { 0 },
            sw: if first { rad.sw } else { 0 },
            ne: if last { rad.ne } else { 0 },
            se: if last { rad.se } else { 0 },
        };
        ui.painter().rect_filled(r, corners, color);
    }
}

/// Where an item was pressed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Pick {
    /// The item itself (its name, or anywhere in a tile).
    Item,
    /// Its checkbox column: toggles it as a click with Ctrl does.
    Check,
    /// Another column of its row: as the empty part of the listing.
    Empty,
}

/// The column being moved by its header: (column id, pointer offset from
/// the left edge of the header when it was grabbed).
fn col_drag_id(tab: u64) -> egui::Id {
    egui::Id::new(("col_drag", tab))
}

/// Until when (in `InputState::time`) the columns slide to their places.
fn col_slide_id(tab: u64) -> egui::Id {
    egui::Id::new(("col_slide", tab))
}

/// Size of the drive holding `dir`.
fn volume_total(drives: &std::sync::Arc<std::sync::Mutex<Vec<crate::platform::DriveInfo>>>, dir: &Path) -> u64 {
    let Ok(list) = drives.lock() else { return 0 };
    list.iter().find(|d| dir.starts_with(&d.root)).map_or(0, |d| d.total)
}

fn column_layout(ui: &Ui, cx: &mut Ctx, header: Rect, tab: u64) -> Cols {
    let left = header.left() + PAD;
    let right = header.right() - PAD;
    let check_w = if cx.opts.show_selection_boxes { 26.0 } else { 0.0 };
    let total = right - left - check_w;
    let mut w = *cx.col_w;
    let wanted: f32 = cx.col_order.iter().filter(|c| **c != NAME).map(|c| w[*c]).sum();
    let min_name = 120.0;
    if wanted > 0.0 && total - wanted < min_name {
        let scale = ((total - min_name) / wanted).clamp(0.25, 1.0);
        for v in &mut w {
            *v *= scale;
        }
    }
    let rest_w: f32 = cx.col_order.iter().filter(|c| **c != NAME).map(|c| w[*c]).sum();
    let name_w = total - rest_w;
    let mut x = left + check_w;
    let mut slots = [(0.0, 0.0); COUNT];
    for &c in cx.col_order.iter() {
        let cw = if c == NAME { name_w } else { w[c] };
        slots[c] = (x, x + cw);
        x += cw;
    }
    // While a column is moved (and briefly after), the others slide to
    // their new places; otherwise they follow resizing at once.
    let now = ui.input(|i| i.time);
    let moving = ui.data(|d| d.get_temp::<(usize, f32)>(col_drag_id(tab)).is_some() || d.get_temp::<f64>(col_slide_id(tab)).is_some_and(|t| t > now));
    let secs = if moving { 0.15 } else { 0.0 };
    let mut at = slots;
    for (c, a) in at.iter_mut().enumerate() {
        let l = ui.ctx().animate_value_with_time(egui::Id::new(("col_x", tab, c)), slots[c].0, secs);
        *a = (l, l + (slots[c].1 - slots[c].0));
    }
    Cols {
        check: (check_w > 0.0).then(|| Rect::from_center_size(Pos2::new(left + 10.0, header.center().y), Vec2::splat(14.0))),
        check_end: left + check_w,
        at,
        slots,
        whole_row: cx.opts.click_select == crate::settings::ClickSelect::Row,
    }
}

fn draw_header(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, r: Rect, cols: &Cols) {
    let p = cx.pal;
    if let Some(cr) = cols.check {
        let all = !tab.rows.is_empty() && tab.selected.len() >= tab.rows.len();
        let resp = ui.interact(cr.expand(4.0), ui.id().with(("checkall", tab.id)), Sense::click());
        widgets::paint_check(ui, &p, cr, all);
        if resp.clicked() {
            if all {
                tab.clear_selection();
            } else {
                tab.select_all();
            }
        }
    }
    // Columns in their on-screen order: (column id, left, right).
    let items: Vec<(usize, f32, f32)> = cx.col_order.iter().map(|c| (*c, cols.at[*c].0, cols.at[*c].1)).collect();
    let drag_id = col_drag_id(tab.id);
    let mut dragging: Option<(usize, f32)> = ui.data(|d| d.get_temp(drag_id));
    if dragging.is_some() && !ui.input(|i| i.pointer.primary_down()) {
        ui.data_mut(|d| d.remove_temp::<(usize, f32)>(drag_id));
        dragging = None;
    }
    let menu_for: Option<usize> = ui.data(|d| d.get_temp(egui::Id::new(("col_menu", tab.id))));
    let mut moved: Option<(usize, Rect)> = None;
    for (v, (col, l, rgt)) in items.iter().enumerate() {
        let cr = Rect::from_min_max(Pos2::new(*l, r.top()), Pos2::new(*rgt, r.bottom()));
        let resp = ui.interact(cr, ui.id().with(("hdr", tab.id, *col)), Sense::click_and_drag());
        if resp.clicked() {
            if let Some(sk) = columns::sort_key(*col) {
                cx.acts.push(Act::SortBy(cx.panel, sk));
            }
        }
        // Right click: the column menu (File Pilot's); middle click closes
        // the column.
        if resp.secondary_clicked() {
            let pos = resp.interact_pointer_pos().unwrap_or(cr.left_bottom());
            ui.data_mut(|d| d.insert_temp(egui::Id::new(("col_menu", tab.id)), *col));
            cx.acts.push(Act::ActivatePanel(cx.panel));
            cx.acts.push(Act::Popup(Popup::ColumnMenu { panel: cx.panel, col: *col, pos, sel: 0 }));
        }
        if resp.middle_clicked() && *col != NAME {
            cx.col_order.retain(|c| c != col);
        }
        // Drag a column header sideways to move the column: the header
        // follows the pointer and the others make room as it passes them.
        if resp.drag_started() {
            let grab = ui.input(|i| i.pointer.press_origin()).map_or(0.0, |o| o.x - cols.slots[*col].0);
            ui.data_mut(|d| d.insert_temp(drag_id, (*col, grab)));
            dragging = Some((*col, grab));
        }
        if resp.drag_stopped() {
            let now = ui.input(|i| i.time);
            ui.data_mut(|d| {
                d.remove_temp::<(usize, f32)>(drag_id);
                d.insert_temp(col_slide_id(tab.id), now + 0.3);
            });
            dragging = None;
        }
        if v > 0 {
            ui.painter().vline(*l, (r.center().y - 7.0)..=(r.center().y + 7.0), Stroke::new(1.0_f32, p.border));
        }
        if let Some((c, grab)) = dragging.filter(|d| d.0 == *col) {
            let w = cols.slots[c].1 - cols.slots[c].0;
            let px = ui.input(|i| i.pointer.latest_pos()).map_or(cols.slots[c].0 + grab, |pp| pp.x);
            let x = (px - grab).clamp(r.left(), (r.right() - w).max(r.left()));
            moved = Some((c, Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(w, r.height()))));
            continue;
        }
        // The column whose menu is open is lit, as in File Pilot.
        let menu_open = menu_for == Some(*col) && cx.menu_open;
        if menu_open {
            ui.painter().rect_filled(cr.shrink2(Vec2::new(1.0, 3.0)), widgets::radius(cx.opts.round_corners, 4), p.accent);
        } else if resp.hovered() {
            ui.painter().rect_filled(cr.shrink2(Vec2::new(1.0, 3.0)), widgets::radius(cx.opts.round_corners, 4), p.hover);
        }
        header_label(ui, cx, tab, cr, *col, menu_open);
        if v > 0 && dragging.is_none() {
            // Drag the left edge of a column to resize it; the name column
            // takes up the rest, so next to it the other neighbour changes.
            let hr = Rect::from_center_size(Pos2::new(*l, r.center().y), Vec2::new(6.0, r.height()));
            let hresp = ui.interact(hr, ui.id().with(("colsize", tab.id, *col)), Sense::drag());
            if hresp.hovered() || hresp.dragged() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if hresp.dragged() {
                let d = hresp.drag_delta().x;
                if *col != NAME {
                    cx.col_w[*col] = (cx.col_w[*col] - d).clamp(36.0, 400.0);
                } else {
                    let left_col = items[v - 1].0;
                    if left_col != NAME {
                        cx.col_w[left_col] = (cx.col_w[left_col] + d).clamp(36.0, 400.0);
                    }
                }
            }
        }
    }
    if let Some((col, hr)) = moved {
        // A column trades places with a neighbour once the moved header's
        // edge passes the middle of it (as in File Pilot).
        let pos = cx.col_order.iter().position(|c| *c == col).unwrap_or(0);
        let mut order: Vec<usize> = cx.col_order.iter().copied().filter(|c| *c != col).collect();
        let mid = |c: usize| (cols.slots[c].0 + cols.slots[c].1) / 2.0;
        let at = order[..pos].iter().filter(|c| mid(**c) <= hr.left()).count() + order[pos..].iter().filter(|c| mid(**c) < hr.right()).count();
        order.insert(at, col);
        *cx.col_order = order;
        let layer = egui::LayerId::new(egui::Order::Foreground, ui.id().with(("hdr_drag", tab.id)));
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(hr).layer_id(layer));
        lui.set_clip_rect(hr);
        lui.painter().rect_filled(hr.shrink2(Vec2::new(1.0, 3.0)), widgets::radius(cx.opts.round_corners, 4), p.accent);
        header_label(&mut lui, cx, tab, hr, col, true);
        ui.ctx().request_repaint();
    }
}

/// The label of a column header with its sort arrow (and the type filter).
fn header_label(ui: &mut Ui, cx: &mut Ctx, tab: &Tab, cr: Rect, col: usize, held: bool) {
    let p = cx.pal;
    let font = FontId::proportional(cx.font_px);
    let sorted = columns::sort_key(col) == Some(tab.sort);
    let color = if held { egui::Color32::WHITE } else if sorted { p.text } else { p.text_dim };
    let mut text_r = cr.shrink2(Vec2::new(8.0, 0.0));
    if sorted {
        let g = if tab.ascending { glyph::UP } else { '\u{E74B}' };
        paint_glyph(ui, Pos2::new(text_r.right() - 6.0, cr.center().y), g, 10.0, if held { egui::Color32::WHITE } else { p.text });
        text_r.max.x -= 16.0;
    }
    if col == columns::TYPE {
        let fr = Rect::from_center_size(Pos2::new(text_r.right() - 6.0, cr.center().y), Vec2::new(18.0, 20.0));
        if held {
            paint_glyph(ui, fr.center(), glyph::FILTER, 12.0, egui::Color32::WHITE);
        } else {
            let on = !tab.hidden_types.is_empty();
            let fresp = ui.interact(fr, ui.id().with(("typefilter", tab.id)), Sense::click());
            paint_glyph(ui, fr.center(), glyph::FILTER, 12.0, if on || fresp.hovered() { p.accent } else { p.text_dim });
            if fresp.clicked() {
                cx.acts.push(Act::ActivatePanel(cx.panel));
                cx.acts.push(Act::Cmd(Cmd::TypesDropdown));
            }
        }
        text_r.max.x -= 20.0;
    }
    widgets::paint_truncated(ui, text_r, widgets::simple_job(&columns::header(col), font, color), false);
}

/// Bytes an entry takes (a folder's once its size is known).
fn entry_bytes(stats: &mut FolderStats, e: &Entry, folder_sizes: bool) -> Option<u64> {
    if let Some((total, free)) = e.drive {
        Some(total - free)
    } else if e.kind.is_some() && !e.is_dir {
        None
    } else if e.is_dir {
        stats.get(&e.path, folder_sizes).and_then(|s| s.size)
    } else {
        Some(e.size)
    }
}

/// The text of a cell (usage columns: the percentage).
fn cell_text(stats: &mut FolderStats, e: &Entry, col: usize, folder_sizes: bool, folder_total: u64, volume_total: u64) -> String {
    let count = |n: usize| if n > 0 { n.to_string() } else { "--".into() };
    match col {
        columns::TYPE => fsutil::type_label(e),
        columns::MODIFIED => e.modified.map(fsutil::format_time).unwrap_or_default(),
        columns::CREATED => e.created.map(fsutil::format_time).unwrap_or_default(),
        columns::ACCESSED => e.accessed.map(fsutil::format_time).unwrap_or_default(),
        columns::FOLDERS | columns::FILES | columns::SIZE => {
            if let Some((total, free)) = e.drive {
                if col == columns::SIZE { format!("{} / {}", fsutil::format_size(total - free), fsutil::format_size(total)) } else { "--".into() }
            } else if e.is_dir {
                match stats.get(&e.path, folder_sizes) {
                    Some(st) => match col {
                        columns::FOLDERS => count(st.dirs),
                        columns::FILES => count(st.files),
                        _ => st.size.filter(|&b| b > 0).map(fsutil::format_size).unwrap_or_else(|| "--".into()),
                    },
                    None => String::new(),
                }
            } else if col == columns::SIZE && e.kind.is_none() {
                fsutil::format_size(e.size)
            } else {
                "--".into()
            }
        }
        columns::VOLUME_USAGE | columns::FOLDER_USAGE => {
            let total = if col == columns::VOLUME_USAGE { volume_total } else { folder_total };
            match entry_bytes(stats, e, folder_sizes) {
                Some(b) if total > 0 => percent(b as f64 / total as f64),
                _ => String::new(),
            }
        }
        _ => String::new(),
    }
}

/// "0.3%", "12%" (File Pilot keeps one decimal below 1 %).
fn percent(ratio: f64) -> String {
    let pc = ratio * 100.0;
    if pc >= 0.05 && pc < 1.0 { format!("{pc:.1}%") } else { format!("{:.0}%", pc) }
}

/// Bytes of everything listed (for the folder usage column).
fn folder_total(stats: &mut FolderStats, tab: &Tab, folder_sizes: bool) -> u64 {
    tab.rows.iter().filter(|r| r.depth == 0).filter_map(|r| entry_bytes(stats, &r.e, folder_sizes)).sum()
}

impl App {
    /// Fits a detail column (or every one) to its header and the texts of
    /// the listed items.
    /// (Works on the working copy of the columns: swap the tab's in first.)
    pub fn fit_columns(&mut self, panel: u64, col: Option<usize>) {
        let Some(pi) = self.panels.iter().position(|p| p.id == panel) else { return };
        let font = FontId::proportional(self.font_px());
        let vt = volume_total(&self.drives, &self.panels[pi].tab().path);
        let fs = self.opts.folder_sizes;
        let ft = folder_total(&mut self.stats, self.panels[pi].tab(), fs);
        let targets: Vec<usize> = match col {
            Some(c) => vec![c],
            None => self.col_order.clone(),
        };
        for c in targets.into_iter().filter(|c| *c != NAME) {
            let width = |s: &str| self.ctx.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), egui::Color32::WHITE).size().x);
            let mut w = width(&columns::header(c)) + if columns::sort_key(c).is_some() { 16.0 } else { 0.0 } + if c == columns::TYPE { 20.0 } else { 0.0 };
            if matches!(c, columns::VOLUME_USAGE | columns::FOLDER_USAGE) {
                w = w.max(110.0);
            }
            let texts: Vec<String> = self.panels[pi].tab().rows.iter().map(|r| r.e.clone()).collect::<Vec<_>>().iter().map(|e| cell_text(&mut self.stats, e, c, fs, ft, vt)).collect();
            for t in texts {
                w = w.max(width(&t));
            }
            self.col_w[c] = (w + 18.0).clamp(36.0, 600.0);
        }
    }
}

// ---------------------------------------------------------------- rows

/// The id under which a scroll area keeps its state, when it is shown in a
/// child `Ui` and both get `id_salt(salt)` (as the listings do): egui hashes
/// the salt again for the child and for the area.
fn area_id(ui: &Ui, salt: egui::Id) -> egui::Id {
    ui.id().with(egui::Id::new(salt)).with(egui::Id::new(salt))
}

fn scroll_offset(ui: &Ui, id: egui::Id, cursor: Option<usize>, want: bool, item_h: f32, view_h: f32) -> Option<f32> {
    if !want {
        return None;
    }
    let c = cursor? as f32;
    let state = egui::scroll_area::State::load(ui.ctx(), id)?;
    let off = state.offset.y;
    let top = c * item_h;
    let bottom = top + item_h;
    if top < off {
        Some(top)
    } else if bottom > off + view_h {
        Some(bottom - view_h)
    } else {
        None
    }
}

/// The wheel by whole items (as Explorer does), with smooth scrolling off:
/// over `hover`, the area itself no longer scrolls by the wheel; each notch
/// moves the offset along `axis` by `per_notch` items of `pitch`, to an
/// item's edge. Returns the offset to scroll to, when it moves.
fn wheel_step(ui: &Ui, opts: &Options, id: egui::Id, axis: usize, hover: Rect, pitch: f32, per_notch: f32) -> Option<f32> {
    if opts.smooth_scroll || pitch <= 0.0 {
        return None;
    }
    let steps = wheel_steps(ui, id, axis, hover, per_notch)?;
    let off = egui::scroll_area::State::load(ui.ctx(), id).map_or(0.0, |s| s.offset[axis]);
    Some(wheel_target(off, pitch, steps, wheel_max(ui, id)))
}

/// The whole items the wheel moves the area `id` by in this frame, at
/// `per_notch` items a notch (the rest kept for the next notches), while
/// the pointer is over `hover`; the area itself then no longer scrolls by
/// the wheel.
pub(crate) fn wheel_steps(ui: &Ui, id: egui::Id, axis: usize, hover: Rect, per_notch: f32) -> Option<f32> {
    if !ui.rect_contains_pointer(hover) {
        return None;
    }
    let speed = ui.ctx().options(|o| o.line_scroll_speed).max(1.0);
    let raw = ui.ctx().input_mut(|i| {
        if i.modifiers.command {
            return 0.0;
        }
        i.smooth_scroll_delta[axis] = 0.0;
        i.raw_scroll_delta[axis]
    });
    let acc_id = id.with("wheel_acc");
    let mut acc = ui.data(|d| d.get_temp::<f32>(acc_id)).unwrap_or(0.0);
    acc -= raw / speed * per_notch;
    let steps = acc.trunc();
    acc -= steps;
    ui.data_mut(|d| d.insert_temp(acc_id, acc));
    (steps != 0.0).then_some(steps)
}

/// How far the area `id` scrolled at most in the last frame (see
/// `remember_wheel_max`).
pub(crate) fn wheel_max(ui: &Ui, id: egui::Id) -> f32 {
    ui.data(|d| d.get_temp::<f32>(id.with("wheel_max"))).unwrap_or(f32::INFINITY)
}

/// Where a wheel step of `steps` items goes from `off`: to an item's edge,
/// within the area's range. egui would also keep it within, but only after
/// one frame drawn beyond the end, which looks like a bounce.
fn wheel_target(off: f32, pitch: f32, steps: f32, max: f32) -> f32 {
    (((off / pitch).round() + steps) * pitch).min(max).max(0.0)
}

/// Keeps how far the area `out` scrolls along `axis`, for the wheel steps
/// of the next frame.
pub(crate) fn remember_wheel_max<R>(ui: &Ui, out: &egui::scroll_area::ScrollAreaOutput<R>, axis: usize) {
    let max = (out.content_size[axis] - out.inner_rect.size()[axis]).max(0.0);
    ui.data_mut(|d| d.insert_temp(out.id.with("wheel_max"), max));
}

/// Items a notch of the wheel moves the details by: Windows' setting (a view
/// of them when it scrolls a screen at a time).
pub(crate) fn wheel_lines(pitch: f32, view: f32) -> f32 {
    match crate::platform::wheel_scroll_lines() {
        Some(n) => n as f32,
        None => (view / pitch).floor().max(1.0),
    }
}

fn display_name(e: &Entry, opts: &Options) -> String {
    if !opts.show_extensions && !e.is_dir && !e.ext.is_empty() {
        e.path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| e.name.clone())
    } else {
        e.name.clone()
    }
}

/// Common interactions of an item (row or tile). Returns true when it was
/// double-clicked (or single-clicked with "single-click to open").
/// `name` is where the item's name is (its column in the details): a slow
/// second click there starts renaming.
fn item_interact(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, i: usize, resp: &egui::Response, name: Rect, pick: Pick) {
    let e = tab.rows[i].e.clone();
    // An item a copy or move is working on takes nothing: no click, menu,
    // drag or drop until the job is done.
    if crate::ops::busy_of(&e.path).is_some() {
        // Not-allowed over the item, but not over its × (which cancels).
        let over_x = ui.ctx().data(|d| d.get_temp::<u64>(egui::Id::new("busy_x_hover"))) == Some(ui.ctx().cumulative_pass_nr());
        if (resp.hovered() && !over_x) || resp.dnd_hover_payload::<DragPaths>().is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            tab.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), None);
        }
        let _ = crate::tab::take_dropped_paths(resp);
        return;
    }
    if pick == Pick::Empty {
        empty_clicks(cx, tab, resp);
        item_drop(ui, cx, tab, &e, resp);
        return;
    }
    let is_sel = tab.selected.contains(&e.path);
    // The only item selected before this click (a slow second click on it
    // starts renaming, as in Explorer).
    let only_selected = is_sel && tab.selected.len() == 1;
    if pick == Pick::Check && resp.clicked() {
        if !cx.active {
            cx.acts.push(Act::ActivatePanel(cx.panel));
        }
        tab.toggle_check(i);
        tab.last_click = None;
        tab.pending_rename = None;
    } else if resp.clicked() || (resp.secondary_clicked() && !is_sel) {
        if !cx.active {
            cx.acts.push(Act::ActivatePanel(cx.panel));
        }
        tab.click(i, cx.mods.ctrl || cx.mods.command, cx.mods.shift);
    }
    // A double click is two clicks on this same item, told as Windows does
    // (see `widgets::double_clicked`).
    let mut double = false;
    if resp.clicked() && pick == Pick::Item {
        double = tab.last_click.take().is_some_and(|p| p == e.path) && widgets::double_clicked(&resp);
        tab.last_click = (!double).then(|| e.path.clone());
    }
    let open = double || (cx.opts.single_click_open && pick == Pick::Item && resp.clicked() && !cx.mods.ctrl && !cx.mods.shift);
    if open {
        cx.acts.push(Act::OpenEntryAt(cx.panel, i));
    }
    let on_name = resp.interact_pointer_pos().is_some_and(|p| name.contains(p));
    slow_click_rename(ui, cx, tab, &e.path, resp.clicked() && pick == Pick::Item && only_selected && !double && on_name);
    if resp.secondary_clicked() {
        cx.acts.push(Act::ContextMenu(cx.panel, false));
    }
    if resp.middle_clicked() && e.is_dir {
        cx.acts.push(Act::ActivatePanel(cx.panel));
        cx.acts.push(Act::NewTabAt(e.path.clone()));
    }
    if resp.drag_started() {
        let paths = if is_sel { tab.targets() } else { vec![e.path.clone()] };
        resp.dnd_set_drag_payload(DragPaths(paths));
    }
    item_drop(ui, cx, tab, &e, resp);
}

/// As in Explorer: a folder takes a drop into it, a program (or a shortcut
/// to one) opens the items, any other file passes the drop on to the
/// listing's folder. An item being dragged takes nothing.
fn item_drop(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, e: &Entry, resp: &egui::Response) {
    let hovering = resp.dnd_hover_payload::<DragPaths>();
    let dropped = crate::tab::take_dropped_paths(resp);
    let payload = hovering.clone().or_else(|| dropped.clone());
    let own = payload.as_ref().is_some_and(|pl| pl.0.contains(&e.path));
    // Asked of the shell (the kind's drop handler; where a shortcut leads).
    let on_file = if payload.is_some() && !own && !e.is_dir { fsutil::file_drop(e) } else { None };
    let into = match &on_file {
        Some(fsutil::FileDrop::Folder(f)) => Some(f.clone()),
        _ if e.is_dir => Some(e.path.clone()),
        _ => None,
    };
    let handler = matches!(on_file, Some(fsutil::FileDrop::Handler));
    if hovering.is_some() {
        let rad = widgets::radius(cx.opts.round_corners, 4);
        if own {
            tab.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        } else if let Some(f) = &into {
            tab.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), Some(f.clone()));
            ui.painter().rect_filled(resp.rect, rad, cx.pal.accent.gamma_multiply(0.35));
        } else if handler {
            tab.drag_over_item = true;
            crate::tab::set_launch_hint(ui.ctx(), e.path.clone());
            ui.painter().rect_filled(resp.rect, rad, cx.pal.accent.gamma_multiply(0.35));
        } else {
            tab.drag_over_file = true;
        }
    }
    if let Some(payload) = dropped {
        // The panel dropped on becomes active (its status bar shows the
        // progress).
        if own {
        } else if let Some(f) = into {
            cx.acts.push(Act::ActivatePanel(cx.panel));
            cx.acts.push(Act::Drop(payload.0.clone(), f, cx.mods));
        } else if handler {
            cx.acts.push(Act::DropOnFile(e.path.clone(), payload.0.clone(), cx.mods));
        } else if !fsutil::is_this_pc(&tab.path) {
            cx.acts.push(Act::ActivatePanel(cx.panel));
            cx.acts.push(Act::Drop(payload.0.clone(), tab.path.clone(), cx.mods));
        }
    }
}

/// A click on the item that alone was selected, in the active panel and
/// without modifiers, starts renaming it once the double-click time has
/// passed with no other press or key (which would make it a double click or
/// another action). An item scrolled away meanwhile is not renamed.
fn slow_click_rename(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, path: &std::path::Path, clicked_again: bool) {
    let now = ui.input(|i| i.time);
    let wait = crate::platform::double_click_time();
    if clicked_again && cx.active && cx.mods.is_none() && !cx.opts.single_click_open && tab.renaming.is_none() {
        tab.pending_rename = Some((path.to_path_buf(), now + wait));
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait));
        return;
    }
    let Some((p, due)) = &tab.pending_rename else { return };
    if p != path {
        return;
    }
    let interrupted = ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
    let still_alone = tab.selected.len() == 1 && tab.selected.contains(path);
    if interrupted || !still_alone || tab.renaming.is_some() || now > due + 1.0 {
        tab.pending_rename = None;
    } else if now >= *due {
        tab.pending_rename = None;
        tab.start_rename();
    } else {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(due - now));
    }
}

fn background_interact(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, resp: &egui::Response) {
    empty_clicks(cx, tab, resp);
    // Drops on the empty part are taken after the items were drawn (see
    // `rubber_band`): the background contains the pointer under every item.
    tab.drag_over_item = false;
    let _ = ui;
}

/// Clicks on the empty part of a listing (or on a column of a row other
/// than its checkbox and name): a click clears the selection, a double
/// click goes up (an option), a right click opens the folder's menu.
fn empty_clicks(cx: &mut Ctx, tab: &mut Tab, resp: &egui::Response) {
    if resp.clicked() {
        tab.last_click = None;
        if !cx.active {
            cx.acts.push(Act::ActivatePanel(cx.panel));
        }
        tab.clear_selection();
    }
    if widgets::double_clicked(resp) && cx.opts.double_click_parent {
        cx.acts.push(Act::ActivatePanel(cx.panel));
        cx.acts.push(Act::Cmd(Cmd::Up));
    }
    if resp.secondary_clicked() {
        tab.clear_selection();
        cx.acts.push(Act::ContextMenu(cx.panel, true));
    }
}

/// Rubber-band selection from the empty part of a listing: a dashed
/// accent rectangle with a translucent fill; every item it touches is
/// selected (added to the selection with Ctrl). Dragging past an edge
/// scrolls. `hits(i, band)` tells whether the band (in content coordinates)
/// touches item `i` where it can be chosen,
/// `view` the visible area, `scroll_id` the listing's scroll area, `content` the
/// scrollable extent (0 on the axis that does not scroll).
#[allow(clippy::too_many_arguments)]
fn rubber_band(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, bg: &egui::Response, view: Rect, scroll_id: egui::Id, content: Vec2, hits: &dyn Fn(usize, Rect) -> bool) {
    let scroll = egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(Vec2::ZERO, |s| s.offset);
    let to_content = |p: Pos2| (p - view.min + scroll).to_pos2();
    let over_file = std::mem::take(&mut tab.drag_over_file);
    if !tab.drag_over_item {
        if bg.dnd_hover_payload::<DragPaths>().is_some() || over_file {
            // Over the empty part of a listing: drop into its folder (File
            // Pilot tints the whole listing).
            crate::tab::set_drop_hint(ui.ctx(), Some(tab.path.clone()));
            ui.painter().with_clip_rect(view).rect_filled(view, 0.0, cx.pal.accent.gamma_multiply(0.22));
        }
        if let Some(payload) = crate::tab::take_dropped_paths(bg) {
            cx.acts.push(Act::ActivatePanel(cx.panel));
            cx.acts.push(Act::Drop(payload.0.clone(), tab.path.clone(), cx.mods));
        }
    }
    if let Some(p) = tab.band_pending.take() {
        let base = if cx.mods.ctrl || cx.mods.command { tab.selected.clone() } else { HashSet::new() };
        tab.band = Some(crate::tab::Band { origin: to_content(p), base });
    }
    if bg.drag_started() && tab.renaming.is_none() {
        if let Some(p) = bg.interact_pointer_pos() {
            if !cx.active {
                cx.acts.push(Act::ActivatePanel(cx.panel));
            }
            let base = if cx.mods.ctrl || cx.mods.command { tab.selected.clone() } else { HashSet::new() };
            tab.band = Some(crate::tab::Band { origin: to_content(p), base });
        }
    }
    let Some(band) = &tab.band else { return };
    if !ui.input(|i| i.pointer.primary_down()) {
        tab.band = None;
        return;
    }
    let Some(pointer) = ui.input(|i| i.pointer.latest_pos()) else { return };
    let rect = Rect::from_two_pos(band.origin, to_content(pointer));
    let mut selected = band.base.clone();
    let mut last = None;
    for i in 0..tab.rows.len() {
        if hits(i, rect) {
            let path = tab.rows[i].e.path.clone();
            if !selected.insert(path.clone()) && !band.base.is_empty() {
                // Ctrl: items already selected toggle off.
                selected.remove(&path);
            }
            last = Some(i);
        }
    }
    tab.selected = selected;
    if last.is_some() {
        tab.cursor = last;
    }
    // Drawn over the listing, clipped to it.
    let screen = rect.translate(view.min.to_vec2() - scroll);
    let painter = ui.painter().with_clip_rect(view);
    painter.rect_filled(screen, 0.0, cx.pal.accent.gamma_multiply(0.18));
    let stroke = Stroke::new(1.0_f32, cx.pal.accent);
    let c = [screen.left_top(), screen.right_top(), screen.right_bottom(), screen.left_bottom(), screen.left_top()];
    for w in c.windows(2) {
        painter.extend(egui::Shape::dashed_line(&[w[0], w[1]], stroke, 4.0, 3.0));
    }
    // Past an edge: scroll toward the pointer.
    let mut delta = Vec2::ZERO;
    if content.y > 0.0 {
        if pointer.y < view.top() {
            delta.y = pointer.y - view.top();
        } else if pointer.y > view.bottom() {
            delta.y = pointer.y - view.bottom();
        }
    }
    if content.x > 0.0 {
        if pointer.x < view.left() {
            delta.x = pointer.x - view.left();
        } else if pointer.x > view.right() {
            delta.x = pointer.x - view.right();
        }
    }
    if delta != Vec2::ZERO {
        ui.ctx().request_repaint();
        let step = delta * 0.25;
        let max = (content - view.size()).max(Vec2::ZERO);
        let target = (scroll + step).clamp(Vec2::ZERO, max);
        if let Some(mut st) = egui::scroll_area::State::load(ui.ctx(), scroll_id) {
            if target != st.offset {
                st.offset = target;
                st.store(ui.ctx(), scroll_id);
            }
        }
    }
}

fn rename_field(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, r: Rect, font: &FontId) {
    let Some(rn) = tab.renaming.as_mut() else { return };
    let id = egui::Id::new(("rename", tab.id));
    ui.painter().rect(r, CornerRadius::same(3), cx.pal.bg, Stroke::new(1.0_f32, cx.pal.accent), StrokeKind::Inside);
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(4.0, 1.0))));
    let resp = child.add(egui::TextEdit::singleline(&mut rn.text).id(id).frame(false).font(font.clone()).desired_width(r.width() - 8.0));
    widgets::edit_menu(&resp, &mut rn.text, true);
    if rn.first {
        rn.first = false;
        resp.request_focus();
        let is_dir = rn.path.is_dir();
        let n = if is_dir {
            rn.text.chars().count()
        } else {
            Path::new(&rn.text).file_stem().map(|s| s.to_string_lossy().chars().count()).unwrap_or(0)
        };
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
            state.store(ui.ctx(), id);
        }
    } else if resp.lost_focus() && !widgets::edit_menu_open(ui.ctx()) {
        let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let (path, text) = (rn.path.clone(), rn.text.clone());
        tab.renaming = None;
        if !cancel {
            cx.acts.push(Act::Rename(cx.panel, path, text));
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_details(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, body: Rect, cols: &Cols, tree: bool, icon: f32) {
    let p = cx.pal;
    let row_h = cx.row_h;
    let font = FontId::proportional(cx.font_px);
    let n = tab.rows.len();
    let bg = ui.interact(body, ui.id().with(("listbg", tab.id)), Sense::click_and_drag());
    background_interact(ui, cx, tab, &bg);

    let scroll_id = egui::Id::new(("rows", tab.id));
    // show_rows puts the item spacing between rows: that is the pitch.
    let pitch = row_h + ui.spacing().item_spacing.y;
    let offset = scroll_offset(ui, area_id(ui, scroll_id), tab.cursor, tab.scroll_to_cursor, pitch, body.height())
        .or_else(|| wheel_step(ui, cx.opts, area_id(ui, scroll_id), 1, body, pitch, wheel_lines(pitch, body.height())));
    tab.scroll_to_cursor = false;
    let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(scroll_id));
    let mut area = egui::ScrollArea::vertical().id_salt(scroll_id).auto_shrink([false, false])
        // A drag in the listing selects with a rubber band (or moves items),
        // it does not scroll.
        .drag_to_scroll(false);
    if let Some(o) = offset {
        area = area.vertical_scroll_offset(o);
    }
    let renaming = tab.renaming.as_ref().map(|r| r.path.clone());
    let mut rename_rect = None;
    let folder_total = if cx.col_order.contains(&columns::FOLDER_USAGE) { folder_total(cx.stats, tab, cx.opts.folder_sizes) } else { 0 };
    let shown = n + overscroll_rows(cx.opts.overscroll, n, pitch, body.height());
    // The scroll bar floats over the rows: with it, a row ends before it.
    let bar = shown as f32 * pitch - ui.spacing().item_spacing.y > body.height();
    let right = if bar { body.right() - ui.spacing().scroll.bar_width - 2.0 } else { body.right() - PAD + 4.0 };
    // Where a click does not choose the item (with the name column alone
    // choosing it): a faint shade over the background and the rows.
    let dead = cols.dead_spans(body.left() + PAD - 4.0, right);
    let shade = p.text.gamma_multiply(0.04);
    shade_dead(ui, &dead, Rect::from_min_max(Pos2::new(body.left() + PAD - 4.0, body.top()), Pos2::new(right, body.bottom())), CornerRadius::ZERO, shade);
    let out = area.show_rows(&mut sui, row_h, shown, |ui, range| {
        for i in range.start..range.end.min(n) {
            let (r, resp) = ui.allocate_exact_size(Vec2::new(body.width(), row_h), Sense::click_and_drag());
            let row = Rect::from_min_max(Pos2::new(body.left() + PAD - 4.0, r.top()), Pos2::new(right, r.bottom()));
            let e = tab.rows[i].e.clone();
            let depth = tab.rows[i].depth;
            let selected = tab.selected.contains(&e.path);
            let rad = widgets::radius(cx.opts.round_corners, 4);
            // Only the checkbox and name columns choose the item: the row is
            // lit only over them.
            let over_item = resp.hovered() && ui.input(|inp| inp.pointer.latest_pos()).is_some_and(|q| cols.pick(q.x) != Pick::Empty);
            let mut filled = true;
            if selected {
                ui.painter().rect_filled(row, rad, p.accent);
            } else if resp.dnd_hover_payload::<DragPaths>().is_some() && e.is_dir {
                ui.painter().rect_filled(row, rad, p.accent.gamma_multiply(0.5));
            } else if over_item {
                hover_row(ui, &p, row, rad);
            } else if cx.opts.alternating_rows && i % 2 == 1 {
                ui.painter().rect_filled(row, rad, p.alt_row);
            } else {
                filled = false;
            }
            if filled {
                shade_dead(ui, &dead, row, rad, shade);
            }
            if tab.cursor == Some(i) && !selected && cx.keys {
                ui.painter().rect_stroke(row, rad, Stroke::new(1.0_f32, p.accent), StrokeKind::Inside);
            }
            let text_color = if selected { p.on_accent() } else { p.text };
            let dim = if selected { p.on_accent().gamma_multiply(0.85) } else { p.text_dim };
            let busy = crate::ops::busy_info(&e.path);
            let faded = cx.cut.contains(&e.path) || e.hidden || busy.is_some();
            let text_color = if faded { text_color.gamma_multiply(0.55) } else { text_color };
            let mut busy_room = 0.0;
            if let Some(info) = busy {
                let bar = Rect::from_min_max(Pos2::new(cols.name().0, r.top() + 2.0), Pos2::new(cols.name().1 - 2.0, r.bottom() - 2.0));
                // With a checkbox column, × takes the checkbox's place (an item
                // being worked on cannot be chosen anyway).
                // The pointer anywhere over the row (over × the row itself is
                // not "hovered", and × would vanish under the pointer).
                let over = ui.rect_contains_pointer(row);
                let x_here = over && cols.check.is_none();
                busy_room = busy_bar(ui, cx, bar, info, rad, &e.path, x_here, font.clone());
                if let (Some(cr), true) = (cols.check, over) {
                    let crr = Rect::from_center_size(Pos2::new(cr.center().x, r.center().y), Vec2::splat(18.0));
                    busy_cancel_button(ui, cx, crr, &e.path);
                }
            }

            if let (Some(cr), None) = (cols.check, busy) {
                let crr = Rect::from_center_size(Pos2::new(cr.center().x, r.center().y), cr.size());
                // A click anywhere in the column toggles it (see `Cols::pick`).
                if resp.hovered() || (selected && tab.selected.len() > 1) {
                    widgets::paint_check(ui, &p, crr, selected);
                }
            }
            let mut x = cols.name().0 + 4.0;
            if tree {
                x += depth as f32 * 18.0;
                if e.is_dir {
                    let chev = Rect::from_center_size(Pos2::new(x + 6.0, r.center().y), Vec2::splat(16.0));
                    let open = tab.is_expanded(&e.path);
                    let cresp = ui.interact(chev, ui.id().with(("chev", i)), Sense::click());
                    paint_glyph(ui, chev.center(), if open { glyph::CHEVRON_DOWN_SMALL } else { glyph::CHEVRON_RIGHT_SMALL }, 9.0, if cresp.hovered() { p.text } else { dim });
                    if cresp.clicked() {
                        cx.acts.push(Act::ToggleExpand(cx.panel, e.path.clone()));
                    }
                }
                x += 16.0;
            }
            let px = (icon * cx.ppp).round() as u32;
            let tex = cx.icons.entry_icon(&e, px);
            let ir = Rect::from_center_size(Pos2::new(x + icon / 2.0, r.center().y), Vec2::splat(icon));
            if let Some(t) = tex {
                ui.painter().image(t, ir, UV, if faded { Color32::from_white_alpha(130) } else { Color32::WHITE });
            }
            if let Some((o, or)) = overlay_at(cx, &e, ir) {
                ui.painter().image(o, or, UV, Color32::WHITE);
            }
            x += icon + 8.0;
            // Room for the percentage (or ×) at the end of a busy item's bar.
            let name_end = cols.name().1 - if busy.is_some() { busy_room + 8.0 } else { 6.0 };
            let name_r = Rect::from_min_max(Pos2::new(x, r.top()), Pos2::new(name_end, r.bottom()));
            if renaming.as_ref() == Some(&e.path) {
                rename_rect = Some(Rect::from_min_max(Pos2::new(x - 4.0, r.top() + 2.0), Pos2::new(cols.name().1, r.bottom() - 2.0)));
            } else {
                let name = display_name(&e, cx.opts);
                let job = highlighted(&name, &tab.rows[i].hl, font.clone(), text_color, if selected { Color32::WHITE } else { p.highlight });
                widgets::paint_truncated(ui, name_r, job, false);
            }
            // Other columns
            for &c in cx.col_order.iter().filter(|c| **c != NAME) {
                let (l, rr) = cols.at[c];
                let cell = Rect::from_min_max(Pos2::new(l + 8.0, r.top()), Pos2::new(rr - 8.0, r.bottom()));
                if matches!(c, columns::VOLUME_USAGE | columns::FOLDER_USAGE) {
                    let total = if c == columns::VOLUME_USAGE { cx.volume_total } else { folder_total };
                    if let Some(b) = entry_bytes(cx.stats, &e, cx.opts.folder_sizes).filter(|_| total > 0) {
                        usage_bar(ui, &p, cell, b as f64 / total as f64, font.clone(), selected);
                    }
                    continue;
                }
                let text = cell_text(cx.stats, &e, c, cx.opts.folder_sizes, folder_total, cx.volume_total);
                let right = matches!(c, columns::SIZE);
                widgets::paint_truncated(ui, cell, widgets::simple_job(&text, font.clone(), dim), right);
            }

            // As in File Pilot, a drag that starts outside the name column
            // selects with a rubber band instead of dragging the item.
            let outside_name = resp.drag_started()
                && ui.input(|inp| inp.pointer.press_origin()).is_some_and(|o| o.x < cols.name().0 || o.x > cols.name().1);
            if outside_name {
                tab.band_pending = ui.input(|inp| inp.pointer.press_origin());
                if !cx.active {
                    cx.acts.push(Act::ActivatePanel(cx.panel));
                }
            } else {
                let name_col = Rect::from_min_max(Pos2::new(cols.name().0, r.top()), Pos2::new(cols.name().1, r.bottom()));
                let pick = resp.interact_pointer_pos().map_or(Pick::Item, |q| cols.pick(q.x));
                item_interact(ui, cx, tab, i, &resp, name_col, pick);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 1);
    // The band chooses an item where a click would (the option), in the
    // content's coordinates (the listing does not scroll sideways).
    let live: Vec<(f32, f32)> = cols.live_spans(body.left(), body.right()).into_iter().map(|(a, b)| (a - body.left(), b - body.left())).collect();
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(0.0, n as f32 * pitch), &|i, band| {
        let (top, bottom) = (i as f32 * pitch, i as f32 * pitch + row_h);
        live.iter().any(|&(a, b)| band.intersects(Rect::from_min_max(Pos2::new(a, top), Pos2::new(b, bottom))))
    });
    if let Some(rr) = rename_rect {
        // Dim everything else while renaming.
        ui.painter().rect_filled(body, 0.0, p.bg.gamma_multiply(150.0 / 255.0));
        rename_field(ui, cx, tab, rr, &font);
    }
}

fn draw_list_view(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, area: Rect, icon: f32) -> usize {
    let p = cx.pal;
    let row_h = cx.row_h;
    let font = FontId::proportional(cx.font_px);
    let body = area.shrink2(Vec2::new(PAD - 4.0, 6.0));
    let rows_per_col = ((body.height() - 14.0) / row_h).floor().max(1.0) as usize;
    let col_w = (220.0 + icon * 2.0).min(360.0);
    let n = tab.rows.len();
    let ncols = n.div_ceil(rows_per_col);
    let bg = ui.interact(area, ui.id().with(("listbg", tab.id)), Sense::click_and_drag());
    background_interact(ui, cx, tab, &bg);

    let scroll_id = egui::Id::new(("listcols", tab.id));
    let mut area_sc = egui::ScrollArea::horizontal().id_salt(scroll_id).auto_shrink([false, false])
        // A drag in the listing selects with a rubber band (or moves items),
        // it does not scroll.
        .drag_to_scroll(false);
    if tab.scroll_to_cursor {
        if let (Some(c), Some(state)) = (tab.cursor, egui::scroll_area::State::load(ui.ctx(), area_id(ui, scroll_id))) {
            let x = (c / rows_per_col) as f32 * col_w;
            let off = state.offset.x;
            if x < off {
                area_sc = area_sc.horizontal_scroll_offset(x);
            } else if x + col_w > off + body.width() {
                area_sc = area_sc.horizontal_scroll_offset(x + col_w - body.width());
            }
        }
        tab.scroll_to_cursor = false;
    } else if let Some(x) = wheel_step(ui, cx.opts, area_id(ui, scroll_id), 0, body, col_w, 1.0) {
        area_sc = area_sc.horizontal_scroll_offset(x);
    }
    let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(scroll_id));
    let renaming = tab.renaming.as_ref().map(|r| r.path.clone());
    let mut rename_rect = None;
    let out = area_sc.show_viewport(&mut sui, |ui, viewport| {
        let past = overscroll_rows(cx.opts.overscroll, ncols, col_w, body.width());
        ui.set_min_size(Vec2::new((ncols + past) as f32 * col_w, body.height() - 14.0));
        let origin = ui.min_rect().min;
        let first = (viewport.left() / col_w).floor().max(0.0) as usize;
        let last = ((viewport.right() / col_w).ceil() as usize).min(ncols);
        for c in first..last {
            for rr in 0..rows_per_col {
                let i = c * rows_per_col + rr;
                if i >= n {
                    break;
                }
                let r = Rect::from_min_size(origin + Vec2::new(c as f32 * col_w, rr as f32 * row_h), Vec2::new(col_w - 6.0, row_h));
                let resp = ui.interact(r, ui.id().with(("li", i)), Sense::click_and_drag());
                let e = tab.rows[i].e.clone();
                let selected = tab.selected.contains(&e.path);
                let rad = widgets::radius(cx.opts.round_corners, 4);
                if selected {
                    ui.painter().rect_filled(r, rad, p.accent);
                } else if resp.hovered() {
                    hover_row(ui, &p, r, rad);
                }
                if tab.cursor == Some(i) && !selected && cx.keys {
                    ui.painter().rect_stroke(r, rad, Stroke::new(1.0_f32, p.accent), StrokeKind::Inside);
                }
                let px = (icon * cx.ppp).round() as u32;
                let ir = Rect::from_center_size(Pos2::new(r.left() + 6.0 + icon / 2.0, r.center().y), Vec2::splat(icon));
                if let Some(t) = cx.icons.entry_icon(&e, px) {
                    ui.painter().image(t, ir, UV, Color32::WHITE);
                }
                if let Some((o, or)) = overlay_at(cx, &e, ir) {
                    ui.painter().image(o, or, UV, Color32::WHITE);
                }
                let busy = crate::ops::busy_info(&e.path);
                let room = match busy {
                    Some(info) => busy_bar(ui, cx, r.shrink2(Vec2::new(0.0, 2.0)), info, rad, &e.path, ui.rect_contains_pointer(r), font.clone()) + 8.0,
                    None => 4.0,
                };
                let nr = Rect::from_min_max(Pos2::new(r.left() + icon + 14.0, r.top()), r.max - Vec2::new(room, 0.0));
                if renaming.as_ref() == Some(&e.path) {
                    rename_rect = Some(nr);
                } else {
                    let color = if selected { p.on_accent() } else { p.text };
                    let color = if busy.is_some() { color.gamma_multiply(0.55) } else { color };
                    let job = highlighted(&display_name(&e, cx.opts), &tab.rows[i].hl, font.clone(), color, if selected { Color32::WHITE } else { p.highlight });
                    widgets::paint_truncated(ui, nr, job, false);
                }
                item_interact(ui, cx, tab, i, &resp, nr, Pick::Item);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 0);
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(ncols as f32 * col_w, 0.0), &|i, band| {
        let (c, rr) = (i / rows_per_col, i % rows_per_col);
        band.intersects(Rect::from_min_size(Pos2::new(c as f32 * col_w, rr as f32 * row_h), Vec2::new(col_w - 6.0, row_h)))
    });
    if let Some(rr) = rename_rect {
        rename_field(ui, cx, tab, rr, &font);
    }
    rows_per_col
}

fn draw_icons_view(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, area: Rect, icon: f32) -> usize {
    let p = cx.pal;
    let font = FontId::proportional(cx.font_px);
    let small = FontId::proportional(cx.font_px * 0.92);
    let body = area.shrink2(Vec2::new(PAD - 4.0, 6.0));
    let tile_w = (icon + 32.0).max(84.0);
    // Two rows of the name (Japanese glyphs come from a fallback font, which
    // may make a row taller than the font's own) and one of the size.
    let name_h = ui.painter().layout_no_wrap("Ag\nあ".into(), font.clone(), Color32::WHITE).size().y;
    let size_h = ui.painter().layout_no_wrap("Ag".into(), small.clone(), Color32::WHITE).size().y;
    let tile_h = 8.0 + icon + 6.0 + name_h + 2.0 + size_h + 6.0 + 6.0;
    let per_row = ((body.width() - 12.0) / tile_w).floor().max(1.0) as usize;
    let n = tab.rows.len();
    let nrows = n.div_ceil(per_row);
    let bg = ui.interact(area, ui.id().with(("listbg", tab.id)), Sense::click_and_drag());
    background_interact(ui, cx, tab, &bg);

    let scroll_id = egui::Id::new(("tiles", tab.id));
    let cursor_row = tab.cursor.map(|c| c / per_row);
    let pitch = tile_h + ui.spacing().item_spacing.y;
    let offset = scroll_offset(ui, area_id(ui, scroll_id), cursor_row, tab.scroll_to_cursor, pitch, body.height())
        .or_else(|| wheel_step(ui, cx.opts, area_id(ui, scroll_id), 1, body, pitch, 1.0));
    tab.scroll_to_cursor = false;
    let mut sui = ui.new_child(egui::UiBuilder::new().max_rect(body).id_salt(scroll_id));
    let mut sa = egui::ScrollArea::vertical().id_salt(scroll_id).auto_shrink([false, false])
        // A drag in the listing selects with a rubber band (or moves items),
        // it does not scroll.
        .drag_to_scroll(false);
    if let Some(o) = offset {
        sa = sa.vertical_scroll_offset(o);
    }
    let renaming = tab.renaming.as_ref().map(|r| r.path.clone());
    let mut rename_rect = None;
    let px = (icon * cx.ppp).round() as u32;
    let shown = nrows + overscroll_rows(cx.opts.overscroll, nrows, pitch, body.height());
    let out = sa.show_rows(&mut sui, tile_h, shown, |ui, range| {
        for row in range.start..range.end.min(nrows) {
            let (rr, _) = ui.allocate_exact_size(Vec2::new(body.width(), tile_h), Sense::hover());
            for c in 0..per_row {
                let i = row * per_row + c;
                if i >= n {
                    break;
                }
                let r = Rect::from_min_size(Pos2::new(rr.left() + c as f32 * tile_w, rr.top()), Vec2::new(tile_w - 6.0, tile_h - 6.0));
                let resp = ui.interact(r, ui.id().with(("tile", i)), Sense::click_and_drag());
                let e = tab.rows[i].e.clone();
                let selected = tab.selected.contains(&e.path);
                let rad = widgets::radius(cx.opts.round_corners, 6);
                if selected {
                    ui.painter().rect_filled(r, rad, p.accent);
                } else if resp.hovered() {
                    hover_row(ui, &p, r, rad);
                }
                if tab.cursor == Some(i) && !selected && cx.keys {
                    ui.painter().rect_stroke(r, rad, Stroke::new(1.0_f32, p.accent), StrokeKind::Inside);
                }
                let ir = Rect::from_center_size(Pos2::new(r.center().x, r.top() + 8.0 + icon / 2.0), Vec2::splat(icon));
                let tex = if icon > 40.0 { cx.icons.entry_thumb(&e, px) } else { None }.or_else(|| cx.icons.entry_icon(&e, px.min(256)));
                if let Some(t) = tex {
                    if let Some(meta) = ui.ctx().tex_manager().read().meta(t) {
                        let [w, h] = meta.size;
                        let s = (icon / w.max(h) as f32).min(4.0);
                        let size = Vec2::new(w as f32 * s, h as f32 * s);
                        ui.painter().image(t, Rect::from_center_size(ir.center(), size), UV, Color32::WHITE);
                    }
                }
                if let Some((o, or)) = overlay_at(cx, &e, ir) {
                    ui.painter().image(o, or, UV, Color32::WHITE);
                }
                let nr = Rect::from_min_max(Pos2::new(r.left() + 4.0, ir.bottom() + 6.0), Pos2::new(r.right() - 4.0, ir.bottom() + 6.0 + name_h));
                let busy = crate::ops::busy_info(&e.path);
                if let Some(info) = busy {
                    // A bar along the bottom of the tile.
                    let bar = Rect::from_min_max(Pos2::new(r.left() + 6.0, r.bottom() - 6.0 - cx.font_px - 6.0), Pos2::new(r.right() - 6.0, r.bottom() - 4.0));
                    busy_bar(ui, cx, bar, info, CornerRadius::same(3), &e.path, ui.rect_contains_pointer(r), FontId::proportional(cx.font_px * 0.9));
                }
                if renaming.as_ref() == Some(&e.path) {
                    rename_rect = Some(Rect::from_min_size(nr.min, Vec2::new(nr.width(), cx.font_px + 8.0)));
                } else {
                    let color = if selected { p.on_accent() } else { p.text };
                    let color = if busy.is_some() { color.gamma_multiply(0.55) } else { color };
                    let mut job = highlighted(&display_name(&e, cx.opts), &tab.rows[i].hl, font.clone(), color, if selected { Color32::WHITE } else { p.highlight });
                    job.wrap = egui::text::TextWrapping { max_width: nr.width(), max_rows: 2, break_anywhere: true, overflow_character: Some('…') };
                    job.halign = egui::Align::Center;
                    let g = ui.painter().layout_job(job);
                    ui.painter().galley(Pos2::new(nr.center().x, nr.top()), g, Color32::WHITE);
                    let sub = if e.is_dir {
                        cx.stats.get(&e.path, cx.opts.folder_sizes).and_then(|s| s.size).filter(|&b| b > 0).map(fsutil::format_size).unwrap_or_else(|| "--".into())
                    } else {
                        fsutil::format_size(e.size)
                    };
                    ui.painter().text(Pos2::new(nr.center().x, nr.bottom() + 2.0), Align2::CENTER_TOP, sub, small.clone(), if selected { p.on_accent() } else { p.text_dim });
                }
                item_interact(ui, cx, tab, i, &resp, nr, Pick::Item);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 1);
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(0.0, nrows as f32 * pitch), &|i, band| {
        let (row, c) = (i / per_row, i % per_row);
        band.intersects(Rect::from_min_size(Pos2::new(c as f32 * tile_w, row as f32 * pitch), Vec2::new(tile_w - 6.0, tile_h - 6.0)))
    });
    if let Some(rr) = rename_rect {
        rename_field(ui, cx, tab, rr, &font);
    }
    per_row
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(check: bool, name: (f32, f32), whole_row: bool) -> Cols {
        let mut at = [(0.0, 0.0); COUNT];
        at[NAME] = name;
        Cols { check: check.then(|| Rect::from_min_size(Pos2::ZERO, Vec2::splat(14.0))), check_end: 30.0, at, slots: at, whole_row }
    }

    #[test]
    fn wheel_target_goes_to_an_item_edge_within_the_range() {
        assert_eq!(wheel_target(0.0, 30.0, 3.0, 1000.0), 90.0);
        assert_eq!(wheel_target(44.0, 30.0, 3.0, 1000.0), 120.0, "from the nearest edge");
        assert_eq!(wheel_target(60.0, 30.0, -3.0, 1000.0), 0.0, "not before the start");
        // At the end, which is not on an edge: further down stays there
        // instead of going beyond it for a frame.
        assert_eq!(wheel_target(950.0, 30.0, 3.0, 950.0), 950.0);
        assert_eq!(wheel_target(900.0, 30.0, 3.0, 950.0), 950.0);
        assert_eq!(wheel_target(950.0, 30.0, -3.0, 950.0), 870.0, "back up to an edge");
    }

    #[test]
    fn dead_spans_leave_out_the_checkbox_and_name_columns() {
        // Checkbox 10..30, name right after it: the rest of the row.
        assert_eq!(cols(true, (30.0, 200.0), false).dead_spans(10.0, 500.0), vec![(200.0, 500.0)]);
        // Without the checkbox: the name alone.
        assert_eq!(cols(false, (30.0, 200.0), false).dead_spans(10.0, 500.0), vec![(10.0, 30.0), (200.0, 500.0)]);
        // The name moved behind another column: that column too.
        assert_eq!(cols(true, (120.0, 300.0), false).dead_spans(10.0, 500.0), vec![(30.0, 120.0), (300.0, 500.0)]);
        // The name past the right end: nothing beyond the row.
        assert_eq!(cols(true, (600.0, 700.0), false).dead_spans(10.0, 500.0), vec![(30.0, 500.0)]);
        // The whole row chooses the item: nothing.
        assert!(cols(true, (30.0, 200.0), true).dead_spans(10.0, 500.0).is_empty());
    }

    #[test]
    fn live_spans_are_the_checkbox_and_name_columns() {
        assert_eq!(cols(true, (30.0, 200.0), false).live_spans(10.0, 500.0), vec![(30.0, 200.0), (10.0, 30.0)]);
        assert_eq!(cols(false, (30.0, 200.0), false).live_spans(10.0, 500.0), vec![(30.0, 200.0)]);
        assert_eq!(cols(true, (30.0, 200.0), true).live_spans(10.0, 500.0), vec![(10.0, 500.0)]);
    }

    #[test]
    fn zoom_curve() {
        assert_eq!(zoom_px(0), 16.0);
        assert!(zoom_px(10) < 20.0);
        assert!(zoom_px(65) > 100.0 && zoom_px(65) < 130.0);
        assert_eq!(zoom_px(100), 256.0);
    }

    #[test]
    fn crumbs_start_at_this_pc_and_the_volume_and_keep_tail() {
        let drive = crate::platform::DriveInfo {
            root: PathBuf::from(r"E:\"),
            letter: 'E',
            label: "Data".into(),
            kind: crate::platform::DriveKind::Fixed,
            total: 0,
            free: 0,
        };
        let deep = PathBuf::from(r"E:\Projects\FileR\src");
        let segs = crumb_segments(Path::new(r"E:\Projects"), Some(&deep), true, &[drive]);
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels[1..], ["Data (E:)", "Projects", "FileR", "src"]);
        assert!(segs[0].path.as_os_str().is_empty(), "This PC");
        assert_eq!(segs[1].path, PathBuf::from(r"E:\"));
        assert!(!segs[2].tail && segs[3].tail && segs[4].tail);
        // Without the history, up to the folder itself.
        let segs = crumb_segments(Path::new(r"E:\Projects"), Some(&deep), false, &[]);
        assert_eq!(segs.len(), 3);
    }
}

/// A framed bar with the percentage in it (usage columns); red when nearly full.
fn usage_bar(ui: &Ui, p: &Palette, cell: Rect, ratio: f64, font: FontId, selected: bool) {
    let r = Rect::from_center_size(cell.center(), Vec2::new(cell.width(), (cell.height() - 8.0).min(18.0)));
    let ratio = ratio.clamp(0.0, 1.0) as f32;
    let fill = if ratio >= 0.9 { p.danger } else { p.accent };
    ui.painter().rect_filled(r, 2.0, p.bg);
    if ratio > 0.0 {
        let fr = Rect::from_min_size(r.min, Vec2::new(r.width() * ratio, r.height()));
        ui.painter().rect_filled(fr, 2.0, fill);
    }
    ui.painter().rect_stroke(r, 2.0, Stroke::new(1.0_f32, if selected { p.on_accent() } else { p.border }), StrokeKind::Inside);
    ui.painter().text(r.center(), Align2::CENTER_CENTER, percent(ratio as f64), font, p.text);
}

/// Empty rows after the last one when the listing scrolls past its end (as
/// File Pilot does): up to half the view, only when the items do not fit.
fn overscroll_rows(on: bool, n: usize, pitch: f32, view: f32) -> usize {
    if !on || pitch <= 0.0 || n as f32 * pitch <= view {
        return 0;
    }
    (view / 2.0 / pitch).floor() as usize
}

/// What the bar of a busy item says at its end: "42%" on the copy being
/// made, "コピー元 42%" / "移動元 42%" on the source, "削除中" on an item
/// being removed.
fn busy_label(fraction: f32, role: crate::ops::Role) -> String {
    use crate::ops::Role;
    let pct = format!("{}%", (fraction.clamp(0.0, 1.0) * 100.0).floor() as u32);
    match role {
        Role::Target => pct,
        Role::CopyFrom => format!("{}  {pct}", tr("busy.copy_from")),
        Role::MoveFrom => format!("{}  {pct}", tr("busy.move_from")),
        Role::Remove => tr("busy.removing"),
    }
}

/// × that calls off the item `path`.
fn busy_cancel_button(ui: &Ui, cx: &mut Ctx, r: Rect, path: &Path) {
    let p = cx.pal;
    let x = ui.interact(r, ui.id().with(("busy_x", path)), Sense::click());
    if x.hovered() {
        // The row would show "not allowed" here; × can be pressed, so the
        // ordinary pointer, as over the other buttons.
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        let pass = ui.ctx().cumulative_pass_nr();
        ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new("busy_x_hover"), pass));
    }
    ui.painter().rect_filled(r, CornerRadius::same(3), if x.hovered() { p.hover } else { p.control });
    paint_glyph(ui, r.center(), glyph::CLOSE, 9.0, p.text);
    if x.on_hover_text(tr("job.cancel_item")).clicked() {
        cx.acts.push(Act::CancelBusy(path.to_path_buf()));
    }
}

/// The progress of a copy, move or delete on its item: a track with the
/// part done filled, and the label (percentage, source...) at its end, which
/// stays visible. The copy being made is in the accent color, the source in
/// a neutral gray. With `show_x` (the pointer over the item), × to call the
/// item off sits left of the label. Returns how much of the bar's end the
/// label (and ×) take.
#[allow(clippy::too_many_arguments)]
fn busy_bar(ui: &Ui, cx: &mut Ctx, r: Rect, (fraction, role): (f32, crate::ops::Role), rad: CornerRadius, path: &Path, show_x: bool, font: FontId) -> f32 {
    let p = cx.pal;
    let target = role == crate::ops::Role::Target;
    let (track, edge, fill) = if target {
        (p.accent.gamma_multiply(0.18), p.accent.gamma_multiply(0.8), p.accent.gamma_multiply(0.7))
    } else {
        (p.text_dim.gamma_multiply(0.12), p.text_dim.gamma_multiply(0.7), p.text_dim.gamma_multiply(0.45))
    };
    ui.painter().rect(r, rad, track, Stroke::new(1.0_f32, edge), StrokeKind::Inside);
    let done = Rect::from_min_max(r.min, Pos2::new(r.left() + r.width() * fraction.clamp(0.0, 1.0), r.bottom()));
    if done.width() > 0.5 {
        ui.painter().rect_filled(done, rad, fill);
    }
    let label = busy_label(fraction, role);
    let g = ui.painter().layout_no_wrap(label, font, p.text);
    let lw = g.size().x;
    ui.painter().galley(Pos2::new(r.right() - 6.0 - lw, r.center().y - g.size().y / 2.0), g, p.text);
    let mut room = lw + 10.0;
    if show_x {
        let side = 18.0_f32.min(r.height());
        let xr = Rect::from_center_size(Pos2::new(r.right() - room - 4.0 - side / 2.0, r.center().y), Vec2::splat(side));
        busy_cancel_button(ui, cx, xr, path);
        room += side + 6.0;
    }
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    room
}

/// The outline of what has the keys, when there are several places for
/// them: around a panel's active tab and its listing below it, as one
/// shape, or around an inspector.
fn focus_outline(ui: &Ui, color: Color32, body: Rect, tab: Option<Rect>, round: bool) {
    let w = 1.5_f32;
    let h = w / 2.0;
    let (l, r, top, bottom) = (body.left() + h, body.right() - h, body.top() + h, body.bottom() - h);
    let mut pts = vec![Pos2::new(l, bottom), Pos2::new(l, top)];
    if let Some(t) = tab.filter(|t| t.left() >= body.left() && t.right() <= body.right()) {
        let (tl, tr, tt) = (t.left() + h, t.right() - h, t.top() + h);
        let rad = if round { 7.0_f32.min((tr - tl) / 2.0) } else { 0.0 };
        pts.push(Pos2::new(tl, top));
        let steps = 6;
        for (cx, from, to) in [(tl + rad, std::f32::consts::PI, std::f32::consts::FRAC_PI_2 * 3.0), (tr - rad, std::f32::consts::FRAC_PI_2 * 3.0, std::f32::consts::TAU)] {
            for k in 0..=steps {
                let a = from + (to - from) * k as f32 / steps as f32;
                pts.push(Pos2::new(cx + rad * a.cos(), tt + rad + rad * a.sin()));
            }
        }
        pts.push(Pos2::new(tr, top));
    }
    pts.push(Pos2::new(r, top));
    pts.push(Pos2::new(r, bottom));
    ui.painter().add(egui::Shape::closed_line(pts, Stroke::new(w, color)));
}

/// A row under the pointer (File Pilot's look): a light accent tint with a
/// 1 px accent outline.
fn hover_row(ui: &Ui, p: &Palette, r: Rect, rad: CornerRadius) {
    ui.painter().rect(r, rad, p.accent.gamma_multiply(0.35), Stroke::new(1.0_f32, p.accent), StrokeKind::Inside);
}

/// The overlay of an item (version control state, shortcuts...) for the icon
/// in `ir`: as large as the icon up to 48 px, at its lower left, as Explorer
/// draws them on large icons.
fn overlay_at(cx: &mut Ctx, e: &Entry, ir: Rect) -> Option<(egui::TextureId, Rect)> {
    let side = ir.width().min(48.0);
    let px = (side * cx.ppp).round() as u32;
    let tex = cx.icons.overlay(e, px)?;
    // Beyond large icons the shell's picture leaves a margin: towards the
    // centre (up and right) by part of it.
    let inset = (ir.width() - 64.0).max(0.0) * 0.12;
    Some((tex, Rect::from_min_size(Pos2::new(ir.left() + inset, ir.bottom() - side - inset), Vec2::splat(side))))
}
