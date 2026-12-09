//! A panel: tab strip, toolbar with breadcrumbs, the listing (details, tree,
//! list, icons), the bottom bar and the inspector.

use crate::app::{Act, App, Panel, Popup};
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
use egui::{Align2, Color32, CornerRadius, FontId, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, Ui, Vec2};
use std::collections::HashSet;
use std::path::{Path, PathBuf};

mod bottom;
mod column_ui;
mod interact;
mod toolbar;
mod views;

use column_ui::{column_layout, draw_header, volume_total};
use views::*;

pub(crate) use views::{remember_wheel_max, wheel_lines, wheel_max, wheel_steps};

const UV: Rect = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
const PAD: f32 = 12.0;

/// Icon edge in points for a content zoom percentage.
pub fn zoom_px(zoom: u32) -> f32 {
    let z = zoom.min(100) as f32 / 100.0;
    (16.0 + 240.0 * z * z).round()
}

/// What the pointer does in a panel's listing, kept from one frame to the
/// next. It is of the tab shown: another tab starts afresh.
#[derive(Default)]
pub struct Pointer {
    tab: u64,
    /// Rubber-band selection in progress (see `rubber_band`).
    band: Option<Band>,
    /// This frame, dragged files are over one of the items (so the empty
    /// part of the listing must not take the drop).
    drag_over_item: bool,
    /// Items are dragged over a file that takes no drop: they go into the
    /// listing's folder, as over its empty part (as in Explorer).
    drag_over_file: bool,
    /// A rubber band asked for by a row (a drag outside the name column):
    /// the screen position where the drag started.
    band_pending: Option<Pos2>,
    /// The item clicked last: a double click opens only when both clicks
    /// were on the same item.
    pub last_click: Option<PathBuf>,
    /// A slow second click on the selected item: renaming it starts at this
    /// time (egui time) unless something else happens first.
    pub pending_rename: Option<(PathBuf, f64)>,
}

/// A rubber-band selection: where it started (in the listing's content
/// coordinates) and the selection to add to (Ctrl).
struct Band {
    origin: Pos2,
    base: HashSet<PathBuf>,
}

impl Pointer {
    /// The pointer's state for the tab `tab` (afresh for another tab).
    fn of(&mut self, tab: u64) -> &mut Pointer {
        if self.tab != tab {
            *self = Pointer { tab, ..Default::default() };
        }
        self
    }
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
    pointer: &'a mut Pointer,
    /// While a drag from another program is over the window: the items it
    /// may go into, gathered as drawn (see `interact::item_interact`).
    os: Option<&'a mut crate::shell::OsDragFrame>,
}

impl App {
    pub fn draw_panel(&mut self, ui: &mut Ui, id: u64, rect: Rect, left_reserve: bool, controls: bool) {
        let active = id == self.active_panel;
        let press = ui.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        let pressed_here = press.is_some_and(|p| rect.contains(p));
        if pressed_here {
            self.side_focus = false;
        }
        if pressed_here && !active && self.overlay.popup.is_none() {
            self.acts.push(Act::ActivatePanel(id));
        }
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), self.title_h()));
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

        let toolbar = Rect::from_min_size(main.min, Vec2::new(main.width(), self.toolbar_h()));
        let bottom_h = if active { self.bottom_h() } else { 0.0 };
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
            let focused = active && self.insp_focus;
            let App { panels, icons, .. } = self;
            let insp = panels[pi].inspector.as_mut().unwrap();
            let mut iui = ui.new_child(egui::UiBuilder::new().max_rect(ir).id_salt(("insp", id)));
            iui.set_clip_rect(ir);
            let ev = insp.ui(&mut iui, &pal, ir, entry.as_ref(), font, round, icons, &md, focused);
            if md.theme.serif && !self.serif_fonts && panels[pi].inspector.as_ref().is_some_and(|i| i.shows_markdown()) {
                self.serif_fonts = true;
                crate::theme::install_fonts(&self.ctx, &crate::i18n::current(), true);
            }
            let insp = panels[pi].inspector.as_mut().unwrap();
            match ev {
                crate::inspector::Event::Close => panels[pi].close_inspector(),
                crate::inspector::Event::ToggleLayout => {
                    let below = !insp.below;
                    panels[pi].toggle_inspector(below);
                }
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
                crate::inspector::Event::Reveal { target, dir } => {
                    let tab = panels[pi].tab_mut();
                    if dir {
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
        if resp.dragged_by(PointerButton::Primary) || (resp.hovered() && !resp.dragged()) {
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
        } else if resp.dragged_by(PointerButton::Primary) {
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
    // ------------------------------------------------------------ listing

    fn draw_listing(&mut self, ui: &mut Ui, pi: usize, area: Rect) {
        let font_px = self.font_px();
        let header_h = self.header_h();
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
        let menu_open = matches!(self.overlay.popup, Some(Popup::ColumnMenu { panel, .. }) if panel == self.panels[pi].id);
        let App { panels, icons, stats, acts, opts, cut_set, col_w, col_order, pal, os_drag, .. } = self;
        let panel: &mut Panel = &mut panels[pi];
        let panel_id = panel.id;
        let Panel { tabs, active: tab_i, pointer, .. } = &mut *panel;
        let last = tabs.len() - 1;
        let tab = &mut tabs[(*tab_i).min(last)];
        let pointer = pointer.of(tab.id);
        let page_rows;
        let mut grid = (None, None);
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
            panel: panel_id,
            active,
            keys: active && !self.side_focus,
            mods,
            ppp,
            pointer,
            os: os_drag.as_mut(),
        };
        let mut lui = ui.new_child(egui::UiBuilder::new().max_rect(area).id_salt(("list", panel_id)).layout(egui::Layout::top_down(egui::Align::Min)));
        lui.set_clip_rect(area);

        if let Some(err) = tab.error.clone() {
            lui.painter().text(area.center_top() + Vec2::new(0.0, 40.0), Align2::CENTER_CENTER, format!("⚠ {err}"), FontId::proportional(font_px), cx.pal.danger);
        } else if tab.rows.is_empty() && tab.is_loading() && tab.load_started.elapsed() > std::time::Duration::from_millis(400) {
            // A slow place (the network): say it is being read.
            let key = if fsutil::is_network(&tab.path) { "panel.searching_network" } else { "palette.loading" };
            lui.painter().text(area.center_top() + Vec2::new(0.0, 60.0), Align2::CENTER_CENTER, tr(key), FontId::proportional(font_px), cx.pal.text_dim);
            lui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        }
        match view {
            ViewMode::Details | ViewMode::Tree => {
                let header = Rect::from_min_size(area.min, Vec2::new(area.width(), header_h));
                let cols = column_layout(&lui, &mut cx, header, tab.id);
                draw_header(&mut lui, &mut cx, tab, header, &cols);
                let body = Rect::from_min_max(Pos2::new(area.left(), header.bottom()), area.max);
                page_rows = ((body.height() / row_h) as usize).max(1);
                draw_details(&mut lui, &mut cx, tab, body, &cols, view == ViewMode::Tree, icon);
            }
            ViewMode::List => {
                let rows_per_col = draw_list_view(&mut lui, &mut cx, tab, area, icon);
                grid.0 = Some(rows_per_col.max(1));
                page_rows = rows_per_col.max(1);
            }
            _ => {
                let per_row = draw_icons_view(&mut lui, &mut cx, tab, area, icon);
                grid.1 = Some(per_row.max(1));
                page_rows = per_row.max(1) * 3;
            }
        }
        panel.page_rows = page_rows;
        if let Some(n) = grid.0 {
            panel.grid.0 = n;
        }
        if let Some(n) = grid.1 {
            panel.grid.1 = n;
        }
        self.swap_columns(swap_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zoom_curve() {
        assert_eq!(zoom_px(0), 16.0);
        assert!(zoom_px(10) < 20.0);
        assert!(zoom_px(65) > 100.0 && zoom_px(65) < 130.0);
        assert_eq!(zoom_px(100), 256.0);
    }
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
