//! Dropdown menus: the menus of the window and the panels, the column
//! menu, the view menu.

use super::*;

impl App {
    // ------------------------------------------------------------ dropdowns

    pub(super) fn dropdown(&mut self, ctx: &Context, key: &str, pos: Pos2, sel: &mut usize, items: &[DItem]) -> DResult {
        self.dropdown_ex(ctx, key, pos, sel, items, 160.0)
    }

    pub(super) fn dropdown_ex(&mut self, ctx: &Context, key: &str, pos: Pos2, sel: &mut usize, items: &[DItem], min_w: f32) -> DResult {
        self.dropdown_at(ctx, key, pos, None, sel, items, min_w)
    }

    /// A dropdown that ends 4 points above `anchor` (opened from a button
    /// below it), by the height of its items.
    fn dropdown_above(&mut self, ctx: &Context, key: &str, anchor: Pos2, sel: &mut usize, items: &[DItem], min_w: f32) -> DResult {
        self.dropdown_at(ctx, key, anchor, Some(4.0), sel, items, min_w)
    }

    /// The height of an item of a dropdown (a separator takes 9 points).
    fn dropdown_row_h(&self) -> f32 {
        (self.font_px() + 14.0).round()
    }

    /// A dropdown at `pos`, or ending `above` points over it.
    #[allow(clippy::too_many_arguments)]
    fn dropdown_at(&mut self, ctx: &Context, key: &str, pos: Pos2, above: Option<f32>, sel: &mut usize, items: &[DItem], min_w: f32) -> DResult {
        let p = self.pal;
        let round = self.opts.round_corners;
        let font = FontId::proportional(self.font_px());
        let selectable: Vec<usize> = items.iter().enumerate().filter(|(_, d)| !d.sep && d.enabled).map(|(i, _)| i).collect();
        let mut result = DResult::None;
        // Moved with the arrow keys: the list scrolls to the chosen item.
        let mut by_key = false;
        let take = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if take(Key::Escape) {
            return DResult::Close;
        }
        let movable: Vec<usize> = items.iter().enumerate().filter(|(_, d)| d.movable && d.enabled).map(|(i, _)| i).collect();
        if let Some(m) = movable.iter().position(|&i| i == *sel) {
            let ctrl = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, k));
            if ctrl(Key::ArrowUp) && m > 0 {
                return DResult::Moved(*sel, movable[m - 1], false);
            }
            if ctrl(Key::ArrowDown) && m + 1 < movable.len() {
                return DResult::Moved(*sel, movable[m + 1], true);
            }
        }
        if !selectable.is_empty() {
            let cur = selectable.iter().position(|&i| i == *sel).unwrap_or(0);
            if take(Key::ArrowDown) {
                *sel = selectable[(cur + 1).min(selectable.len() - 1)];
                by_key = true;
            }
            if take(Key::ArrowUp) {
                *sel = selectable[cur.saturating_sub(1)];
                by_key = true;
            }
            if !selectable.contains(sel) {
                *sel = selectable[0];
            }
            if items[*sel].check_apart && take(Key::Space) {
                return DResult::Toggled(*sel);
            }
            if take(Key::Enter) || take(Key::Space) {
                return DResult::Chose(*sel);
            }
        }
        let galley_w = |s: &str| ctx.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
        let label_w = items.iter().map(|d| galley_w(&d.label)).fold(0.0, f32::max);
        let key_w = items.iter().map(|d| galley_w(&d.shortcut)).fold(0.0, f32::max);
        // Every label starts at the same x: when any item has an icon (or
        // can be dragged), the column is kept for all of them (File Pilot's
        // menus).
        let icon_col = items.iter().any(|d| d.glyph.is_some() || d.tex.is_some() || d.swatch.is_some() || d.movable);
        let right_col = items.iter().any(|d| d.radio.is_some() || d.checkbox.is_some());
        let extra = if icon_col { 24.0 } else { 0.0 } + if right_col { 30.0 } else { 0.0 };
        let width = (label_w + key_w + 80.0 + extra).clamp(min_w, 560.0);
        let row_h = self.dropdown_row_h();
        let screen = ctx.screen_rect();
        // The frame around the list: margins and stroke.
        let frame_h = 14.0;
        let total_h: f32 = items.iter().map(|d| if d.sep { 9.0 } else { row_h }).sum::<f32>() + frame_h;
        // A menu takes the height of the window below its title bar (the
        // window's buttons stay clear) and scrolls only when that is short.
        let top = screen.top() + TITLE_H;
        let bottom = screen.bottom() - 8.0;
        let max_h = (bottom - top).max(row_h * 3.0 + frame_h);
        // The whole menu's height as last shown (the estimate from the rows
        // can be off), so a menu above the point ends right at it. Not the
        // height it was cut to: a menu cut once would stay cut.
        let full_h_id = egui::Id::new(("dropdown_full_h", key));
        let full_h = ctx.data(|m| m.get_temp::<f32>(full_h_id)).unwrap_or(total_h);
        let h = full_h.min(max_h);
        let pos = match above {
            Some(gap) => Pos2::new(pos.x, pos.y - total_h - gap),
            None => pos,
        };
        let scrolls = full_h > max_h + 0.5;
        // A list that scrolls keeps its items clear of the scroll bar.
        let row_w = if scrolls { width - 18.0 } else { width };
        let x = pos.x.min(screen.right() - width - 8.0).max(screen.left() + 4.0);
        // Below the point; else above it when it fits there; else moved up
        // only as far as needed to fit (not pinned to the top of the window).
        let y = if pos.y + h <= bottom {
            pos.y.max(top)
        } else if pos.y - h >= top {
            pos.y - h
        } else {
            (bottom - h).max(top)
        };
        let list_max_h = (bottom - y - frame_h).max(row_h);

        // Dragging an item that can move: (item, pointer offset from its top).
        let drag_id = egui::Id::new(("dropdown_drag", key));
        let mut dragging: Option<(usize, f32)> = ctx.data(|m| m.get_temp(drag_id));
        let pointer_y = ctx.input(|i| i.pointer.latest_pos()).map(|p| p.y);
        // The movable items in the order they would have if dropped now.
        let mut live: Vec<usize> = movable.clone();
        let mut floating: Option<Rect> = None;
        let look = RowLook { p, round, font: font.clone(), icon_col, right_col, key_w };
        let mut content_h = 0.0;
        // Each item's place, for a menu opened beside one.
        let mut rows: Vec<Rect> = Vec::with_capacity(items.len());

        let area = egui::Area::new(egui::Id::new(("dropdown", key)))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(round, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        // Kept at full width so the scroll bar stays at the
                        // right edge, beside the (narrower) items.
                        // At least as tall as the items (up to what fits): the
                        // area would otherwise stay at the size it started
                        // with (egui's default of 400) or had last time.
                        let sa = egui::ScrollArea::vertical()
                            .max_height(list_max_h)
                            .min_scrolled_height((full_h - frame_h).min(list_max_h))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let mut first_top: Option<f32> = None;
                            for (i, d) in items.iter().enumerate() {
                                if d.sep {
                                    let (r, _) = ui.allocate_exact_size(Vec2::new(row_w, 9.0), Sense::hover());
                                    rows.push(r);
                                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0_f32, p.border));
                                    continue;
                                }
                                let can_move = d.movable && d.enabled;
                                let sense = if can_move { Sense::click_and_drag() } else if d.enabled { Sense::click() } else { Sense::hover() };
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), sense);
                                rows.push(r);
                                let mut draw_r = r;
                                if can_move {
                                    let k = movable.iter().position(|m| *m == i).unwrap_or(0);
                                    if resp.drag_started() {
                                        let grab = resp.interact_pointer_pos().map_or(row_h / 2.0, |pp| pp.y - r.top());
                                        ctx.data_mut(|m| m.insert_temp(drag_id, (i, grab)));
                                        dragging = Some((i, grab));
                                    }
                                    if resp.hovered() || dragging.is_some() {
                                        ui.ctx().set_cursor_icon(if dragging.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
                                    }
                                    // The first movable row is where the movable block starts.
                                    let top = *first_top.get_or_insert(r.top() - k as f32 * row_h);
                                    if let (Some((di, grab)), Some(py), true) = (dragging, pointer_y, k == 0) {
                                        // As with the columns: the dragged row trades places
                                        // with a neighbour once its middle passes the
                                        // neighbour's middle.
                                        let n = movable.len();
                                        let float_top = (py - grab).clamp(top, top + (n - 1) as f32 * row_h);
                                        let at = (((float_top + row_h / 2.0) - top) / row_h).floor().clamp(0.0, (n - 1) as f32) as usize;
                                        live.retain(|m| *m != di);
                                        live.insert(at.min(live.len()), di);
                                        floating = Some(Rect::from_min_size(Pos2::new(r.left(), float_top), Vec2::new(row_w, row_h)));
                                    }
                                    let slot = live.iter().position(|m| *m == i).unwrap_or(k);
                                    let goal = (slot as f32 - k as f32) * row_h;
                                    let secs = if dragging.is_some() { 0.12 } else { 0.0 };
                                    let dy = ctx.animate_value_with_time(egui::Id::new(("dropdown_row", key, i)), goal, secs);
                                    draw_r = r.translate(Vec2::new(0.0, dy));
                                }
                                if d.enabled && dragging.is_none() && resp.hovered() && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
                                    *sel = i;
                                }
                                if dragging.is_some_and(|(di, _)| di == i) {
                                    // Drawn following the pointer instead (below).
                                    continue;
                                }
                                // The checkbox of a `check_apart` item: hovered on its
                                // own, apart from the row.
                                let in_check = |pp: Pos2| d.check_apart && pp.x >= r.right() - CHECK_ZONE;
                                let on_check = d.enabled && resp.hover_pos().is_some_and(in_check);
                                let highlighted = d.enabled && *sel == i && dragging.is_none() && !on_check;
                                if highlighted && by_key {
                                    ui.scroll_to_rect_animation(r, None, egui::style::ScrollAnimation::none());
                                }
                                if on_check {
                                    let hr = Rect::from_center_size(Pos2::new(draw_r.right() - 16.0, draw_r.center().y), Vec2::splat(26.0));
                                    ui.painter().rect_filled(hr, widgets::radius(round, 5), p.hover);
                                }
                                paint_row(ui, &look, d, draw_r, highlighted);
                                if resp.clicked() {
                                    result = if resp.interact_pointer_pos().is_some_and(in_check) { DResult::Toggled(i) } else { DResult::Chose(i) };
                                }
                            }
                        });
                        content_h = sa.content_size.y;
                    });
            });
        ctx.data_mut(|m| m.insert_temp(egui::Id::new(("dropdown_rows", key)), rows));
        let measured = content_h + frame_h;
        if content_h > 0.0 && (measured - full_h).abs() > 0.5 {
            ctx.data_mut(|m| m.insert_temp(full_h_id, measured));
            ctx.request_repaint();
        }
        if let Some((di, _)) = dragging {
            // The dragged row follows the pointer, on top of the others.
            if let Some(fr) = floating {
                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new(("dropdown_float", key)));
                let fui = egui::Ui::new(ctx.clone(), egui::Id::new(("dropdown_float_ui", key)), egui::UiBuilder::new().layer_id(layer).max_rect(fr));
                paint_row(&fui, &look, &items[di], fr, true);
            }
            if !ctx.input(|i| i.pointer.primary_down()) {
                ctx.data_mut(|m| m.remove_temp::<(usize, f32)>(drag_id));
                if live != movable {
                    // The caller keeps the dragged item chosen where it went.
                    *sel = di;
                    return DResult::Reordered(live);
                }
                return DResult::None;
            }
            ctx.request_repaint();
            return DResult::None;
        }
        let outside = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pos| !area.response.rect.contains(pos));
        if outside && matches!(result, DResult::None) {
            return DResult::Close;
        }
        result
    }

    /// The menu of a details column header (on the working copy of the
    /// tab's columns).
    fn column_menu(&mut self, ctx: &Context, panel: u64, col: usize, pos: Pos2, mut sel: usize) -> Option<Popup> {
                use crate::columns::{self, FACTORY, FACTORY_WIDTHS};
                let at = self.col_order.iter().position(|c| *c == col).unwrap_or(0);
                let n = self.col_order.len();
                let factory_order = self.col_order == FACTORY;
                let factory_widths = FACTORY.iter().all(|c| (self.col_w[*c] - FACTORY_WIDTHS[*c]).abs() < 0.5);
                // "Default": the columns of the default view (Set as default).
                let def = crate::views::default_view();
                let def_w = columns::widths_from(&def.widths);
                let is_default = self.col_order == def.columns && def_w.iter().zip(self.col_w.iter()).all(|(a, b)| (a - b).abs() < 0.5);
                let mut items = vec![
                    DItem::new(tr("colmenu.shift_left")).g(glyph::SHIFT_LEFT).on(at > 0),
                    DItem::new(tr("colmenu.shift_right")).g(glyph::SHIFT_RIGHT).on(at + 1 < n),
                    DItem::new(tr("colmenu.fit")).g(glyph::FIT_WIDTH),
                    DItem::new(tr("colmenu.close")).g(glyph::CLOSE).keys(&tr("key.mouse_middle")).on(col != columns::NAME),
                    DItem::sep(),
                    DItem::cmd(Cmd::SizeAllColumnsToFit).g(glyph::FIT_WIDTH),
                    DItem::new(tr("colmenu.restore_default")).g(glyph::RESET).on(!is_default),
                    DItem::new(tr("colmenu.restore_factory")).g(glyph::RESET).on(!(factory_order && factory_widths)),
                    DItem::sep(),
                ];
                let first_choice = items.len();
                let list = columns::menu_order(&self.col_order);
                for &k in &list {
                    let (key, cols) = columns::CHOICES[k];
                    let on = cols.iter().all(|c| self.col_order.contains(c));
                    // The name column is always shown: it only moves.
                    let item = DItem::new(tr(key)).on(!cols.contains(&columns::NAME) || on).movable(on);
                    items.push(if cols.contains(&columns::NAME) { item } else { item.checkbox(on) });
                }
                match self.dropdown_ex(ctx, "colmenu", pos, &mut sel, &items, 260.0) {
                    DResult::Close => None,
                    DResult::Moved(a, b, after) if a >= first_choice && b >= first_choice => {
                        let (ca, cb) = (list[a - first_choice], list[b - first_choice]);
                        columns::move_choice(&mut self.col_order, ca, cb, after);
                        // The moved entry stays chosen where it went.
                        let now = columns::menu_order(&self.col_order);
                        let sel = first_choice + now.iter().position(|k| *k == ca).unwrap_or(0);
                        Some(Popup::ColumnMenu { panel, col, pos, sel })
                    }
                    DResult::Moved(..) => Some(Popup::ColumnMenu { panel, col, pos, sel }),
                    DResult::Reordered(seq) => {
                        let shown: Vec<usize> = seq.iter().filter(|i| **i >= first_choice).map(|i| list[*i - first_choice]).collect();
                        columns::reorder(&mut self.col_order, &shown);
                        // The dragged entry stays chosen where it went.
                        let moved = list.get(sel.wrapping_sub(first_choice)).copied();
                        let now = columns::menu_order(&self.col_order);
                        let sel = moved.and_then(|k| now.iter().position(|x| *x == k)).map_or(sel, |at| first_choice + at);
                        Some(Popup::ColumnMenu { panel, col, pos, sel })
                    }
                    DResult::Chose(i) => {
                        match i {
                            0 => columns::shift(&mut self.col_order, col, -1),
                            1 => columns::shift(&mut self.col_order, col, 1),
                            2 => self.fit_columns(panel, Some(col)),
                            3 => self.col_order.retain(|c| *c != col),
                            5 => self.fit_columns(panel, None),
                            6 => {
                                self.col_order = def.columns.clone();
                                self.col_w = def_w;
                            }
                            7 => {
                                self.col_order = FACTORY.to_vec();
                                self.col_w = FACTORY_WIDTHS;
                            }
                            _ if i >= first_choice => {
                                let k = list[i - first_choice];
                                if k == columns::CHOICES.iter().position(|c| c.1.contains(&columns::NAME)).unwrap_or(0) {
                                    return Some(Popup::ColumnMenu { panel, col, pos, sel: i });
                                }
                                columns::toggle(&mut self.col_order, columns::CHOICES[k].1);
                            }
                            _ => {}
                        }
                        None
                    }
                    DResult::None | DResult::Toggled(_) => Some(Popup::ColumnMenu { panel, col, pos, sel }),
                }
                }

    pub(super) fn dropdown_popup(&mut self, ctx: &Context, popup: Popup) -> Option<Popup> {
        match popup {
            Popup::Hamburger { pos, mut sel, mut sub } => {
                const GDRIVE: usize = 7;
                let items = vec![
                    DItem::cmd_all(Cmd::GoTo).g(glyph::GOTO),
                    DItem::cmd(Cmd::Commands).g(glyph::COMMAND),
                    DItem::cmd(Cmd::Options).g(glyph::SETTINGS),
                    DItem::sep(),
                    DItem::cmd(Cmd::OpenConfigFolder).g(glyph::FOLDER),
                    DItem::cmd(Cmd::CheckUpdates).g(glyph::DOWNLOAD),
                    DItem::sep(),
                    DItem::cmd(Cmd::GoogleDrive).g(glyph::CLOUD).keys("\u{203A}"),
                    DItem::sep(),
                    DItem::cmd(Cmd::Quit).g(glyph::POWER),
                    DItem::sep(),
                    DItem::new(format!("FILER v{}", env!("CARGO_PKG_VERSION"))).on(false),
                ];
                let cmds = [Some(Cmd::GoTo), Some(Cmd::Commands), Some(Cmd::Options), None, Some(Cmd::OpenConfigFolder), Some(Cmd::CheckUpdates), None, None, None, Some(Cmd::Quit)];
                // Google Drive opens a menu of its own beside it (drawn first:
                // its keys and clicks come before the main menu's).
                let main_id = egui::Id::new(("dropdown", "hamburger"));
                let sub_id = egui::Id::new(("dropdown", "hamburger_gdrive"));
                if let (Some(mut ssel), Some(main_r)) = (sub, ctx.memory(|m| m.area_rect(main_id))) {
                    let row_h = self.dropdown_row_h();
                    let at = Pos2::new(main_r.right() - 4.0, main_r.top() + 6.0 + 5.0 * row_h + 2.0 * 9.0);
                    let (sub_items, acts) = self.gdrive_menu();
                    let left = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
                    match self.dropdown(ctx, "hamburger_gdrive", at, &mut ssel, &sub_items) {
                        DResult::Chose(i) => {
                            if let Some(act) = acts.get(i).copied().flatten() {
                                self.gdrive_menu_act(act);
                            }
                            return self.overlay.popup.take();
                        }
                        DResult::Close => sub = None,
                        _ => sub = (!left).then_some(ssel),
                    }
                }
                if sub.is_none() && sel == GDRIVE && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                    sub = Some(0);
                }
                // Read apart: egui's context is locked inside `input`.
                let sub_rect = sub.and_then(|_| ctx.memory(|m| m.area_rect(sub_id)));
                let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
                let pressed_in_sub = matches!((press, sub_rect), (Some(p), Some(r)) if r.contains(p));
                match self.dropdown(ctx, "hamburger", pos, &mut sel, &items) {
                    // A click in the Google Drive menu is outside this one.
                    DResult::Close if pressed_in_sub => Some(Popup::Hamburger { pos, sel, sub }),
                    DResult::Close => None,
                    DResult::Chose(GDRIVE) => Some(Popup::Hamburger { pos, sel: GDRIVE, sub: Some(sub.unwrap_or(0)) }),
                    DResult::Chose(i) => {
                        let Some(Some(cmd)) = cmds.get(i).copied() else { return None };
                        self.exec(cmd);
                        self.overlay.popup.take()
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Hamburger { pos, sel, sub }),
                }
            }
            Popup::ColumnMenu { panel, col, pos, sel } => {
                // The column menu works on the tab's own columns.
                self.swap_columns(panel);
                let next = self.column_menu(ctx, panel, col, pos, sel);
                self.swap_columns(panel);
                next
            }
            Popup::SidebarMenu { section, pos, mut sel } => {
                use crate::settings::SidebarLayout;
                let title = |s: &str| tr(&format!("sidebar.{s}"));
                let mut items: Vec<DItem> = Vec::new();
                // What each row does: 0 = new bookmark folder, 1 = item,
                // 2 = section (with its items), 9 = nothing.
                let mut what: Vec<(u8, String, &'static str)> = Vec::new();
                if section == Some("bookmarks") {
                    items.push(DItem::new(tr("bookmarks.new_folder")).g(glyph::FOLDER));
                    what.push((0, String::new(), ""));
                    items.push(DItem::sep());
                    what.push((9, String::new(), ""));
                }
                // On a section or an item: every section with its items, as a
                // tree. On the empty part of the sidebar: the sections only.
                let tree = section.is_some();
                items.push(DItem::new(tr(if tree { "sidebar.menu_tree" } else { "sidebar.menu_sections" })).on(false));
                what.push((9, String::new(), ""));
                let layout = self.state.sidebar.clone();
                for s in layout.sections() {
                    let shown = !layout.hidden_sections.iter().any(|h| h == s);
                    let children = if tree && matches!(s, "storage" | "places") { self.sidebar_items(s) } else { Vec::new() };
                    let any_child = children.is_empty() || children.iter().any(|e| !layout.hidden_items.contains(&e.key));
                    items.push(DItem::new(title(s)).checkbox(shown && any_child));
                    what.push((2, s.to_string(), s));
                    for e in children {
                        let on = shown && !layout.hidden_items.contains(&e.key);
                        items.push(DItem::new(e.label.clone()).checkbox(on).indent(18.0));
                        what.push((1, e.key.clone(), s));
                    }
                }
                match self.dropdown_ex(ctx, "sidebarmenu", pos, &mut sel, &items, 240.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => match what.get(i).cloned() {
                        Some((0, _, _)) => {
                            self.bookmark_op(crate::app::BmOp::NewFolder(None));
                            None
                        }
                        Some((1, key, sec)) => {
                            let lay = &mut self.state.sidebar;
                            let section_shown = !lay.hidden_sections.iter().any(|h| h == sec);
                            if !section_shown {
                                // Turning an item on shows its section, with that item only.
                                lay.hidden_sections.retain(|h| h != sec);
                                let keys: Vec<String> = self.sidebar_items(sec).into_iter().map(|e| e.key).collect();
                                let lay = &mut self.state.sidebar;
                                for k in keys {
                                    if k != key && !lay.hidden_items.contains(&k) {
                                        lay.hidden_items.push(k);
                                    }
                                }
                                lay.hidden_items.retain(|k| *k != key);
                            } else {
                                SidebarLayout::toggle(&mut lay.hidden_items, &key);
                                // The last item turned off hides the section too.
                                let keys: Vec<String> = self.sidebar_items(sec).into_iter().map(|e| e.key).collect();
                                let lay = &mut self.state.sidebar;
                                if keys.iter().all(|k| lay.hidden_items.contains(k)) {
                                    lay.hidden_sections.push(sec.to_string());
                                    lay.hidden_items.retain(|k| !keys.contains(k));
                                }
                            }
                            self.save_state();
                            Some(Popup::SidebarMenu { section, pos, sel })
                        }
                        Some((2, key, sec)) => {
                            // A section turns on or off with all its items.
                            let keys: Vec<String> = if tree { self.sidebar_items(sec).into_iter().map(|e| e.key).collect() } else { Vec::new() };
                            let lay = &mut self.state.sidebar;
                            let shown = !lay.hidden_sections.iter().any(|h| *h == key);
                            let any_child = keys.is_empty() || keys.iter().any(|k| !lay.hidden_items.contains(k));
                            if shown && any_child {
                                lay.hidden_sections.push(key);
                            } else {
                                lay.hidden_sections.retain(|h| *h != key);
                            }
                            lay.hidden_items.retain(|k| !keys.contains(k));
                            self.save_state();
                            Some(Popup::SidebarMenu { section, pos, sel })
                        }
                        _ => Some(Popup::SidebarMenu { section, pos, sel }),
                    },
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::SidebarMenu { section, pos, sel }),
                }
            }
            Popup::TabMenu { panel, tab, pos, mut sel, mut subs } => {
                let cmds = [
                    Some(Cmd::ShiftTabLeft),
                    Some(Cmd::ShiftTabRight),
                    None,
                    Some(Cmd::DuplicateTab),
                    Some(Cmd::DuplicateTabNewWindow),
                    None,
                    Some(Cmd::ToggleTabLock),
                    None,
                    Some(Cmd::CloseTab),
                    Some(Cmd::CloseOtherTabs),
                    Some(Cmd::CloseLeftTabs),
                    Some(Cmd::CloseRightTabs),
                    Some(Cmd::CloseAllTabs),
                    None,
                    Some(Cmd::ReopenClosedTab),
                ];
                // After the commands: the menu of the closed tabs.
                let closed = cmds.len();
                if self.closed_menus(ctx, "tabmenu", &mut subs) {
                    return None;
                }
                let locks: Vec<bool> = self.panel(panel).map(|p| p.tabs.iter().map(|t| t.locked).collect()).unwrap_or_default();
                let n = locks.len();
                let locked = locks.get(tab).copied().unwrap_or(false);
                let any_open = |pick: &dyn Fn(usize) -> bool| locks.iter().enumerate().any(|(k, l)| !*l && pick(k));
                let mut items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| match c {
                        None => DItem::sep(),
                        Some(c) => {
                            let enabled = match c {
                                Cmd::ShiftTabLeft => tab > 0,
                                Cmd::ShiftTabRight => tab + 1 < n,
                                Cmd::CloseTab => !locked,
                                Cmd::CloseLeftTabs => any_open(&|k| k < tab),
                                Cmd::CloseRightTabs => any_open(&|k| k > tab),
                                Cmd::CloseOtherTabs => any_open(&|k| k != tab),
                                Cmd::CloseAllTabs => any_open(&|_| true),
                                Cmd::ReopenClosedTab => !self.closed_tabs.is_empty(),
                                _ => true,
                            };
                            let d = DItem::cmd(*c).on(enabled);
                            if *c == Cmd::ToggleTabLock {
                                d.keys(&tr("key.double_click")).checkbox(locked)
                            } else {
                                d
                            }
                        }
                    })
                    .collect();
                items.push(self.closed_menu_item());
                let in_subs = self.pressed_in_closed_menus(ctx, &subs, 0);
                match self.dropdown(ctx, "tabmenu", pos, &mut sel, &items) {
                    DResult::Close if in_subs => Some(Popup::TabMenu { panel, tab, pos, sel, subs }),
                    DResult::Close => None,
                    DResult::Chose(i) if i == closed => {
                        let subs = self.open_closed_menu(ctx, "tabmenu", i, pos);
                        Some(Popup::TabMenu { panel, tab, pos, sel, subs })
                    }
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        if let Some(p) = self.panel_mut(panel) {
                            p.active = tab.min(p.tabs.len().saturating_sub(1));
                        }
                        if let Some(Some(c)) = cmds.get(i) {
                            self.exec(*c);
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => {
                        if subs.is_empty() && sel == closed && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                            subs = self.open_closed_menu(ctx, "tabmenu", sel, pos);
                        }
                        Some(Popup::TabMenu { panel, tab, pos, sel, subs })
                    }
                }
            }
            Popup::StripMenu { panel, pos, mut sel, mut subs } => {
                let cmds = [Cmd::NewTab, Cmd::ReopenClosedTab];
                let closed = cmds.len();
                if self.closed_menus(ctx, "stripmenu", &mut subs) {
                    return None;
                }
                let mut items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| DItem::cmd(*c).on(*c != Cmd::ReopenClosedTab || !self.closed_tabs.is_empty()))
                    .collect();
                items.push(self.closed_menu_item());
                let in_subs = self.pressed_in_closed_menus(ctx, &subs, 0);
                match self.dropdown(ctx, "stripmenu", pos, &mut sel, &items) {
                    DResult::Close if in_subs => Some(Popup::StripMenu { panel, pos, sel, subs }),
                    DResult::Close => None,
                    DResult::Chose(i) if i == closed => {
                        let subs = self.open_closed_menu(ctx, "stripmenu", i, pos);
                        Some(Popup::StripMenu { panel, pos, sel, subs })
                    }
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        self.side_focus = false;
                        self.exec(cmds[i]);
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => {
                        if subs.is_empty() && sel == closed && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                            subs = self.open_closed_menu(ctx, "stripmenu", sel, pos);
                        }
                        Some(Popup::StripMenu { panel, pos, sel, subs })
                    }
                }
            }
            Popup::TabList { panel, pos, mut sel } => {
                let tabs: Vec<(String, PathBuf, bool)> = self
                    .panel(panel)
                    .map(|p| p.tabs.iter().enumerate().map(|(i, t)| (t.title(), t.path.clone(), i == p.active)).collect())
                    .unwrap_or_default();
                let items: Vec<DItem> = tabs
                    .iter()
                    .map(|(t, path, active)| DItem::new(t.clone()).tex(self.icons.item_icon(&icon_source(path), 32)).check(*active))
                    .collect();
                match self.dropdown(ctx, "tablist", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = self.panel_mut(panel) {
                            p.active = i;
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::TabList { panel, pos, sel }),
                }
            }
            Popup::Folder { panel, dir, pos, mut sel, items } => {
                let list: Vec<DItem> = if items.is_empty() {
                    vec![DItem::new(tr("dropdown.no_subfolders")).on(false)]
                } else {
                    items
                        .iter()
                        .map(|p| {
                            let label = if fsutil::is_this_pc(&dir) { fsutil::Entry::drive(&crate::platform::DriveInfo { root: p.clone(), letter: p.to_string_lossy().chars().next().unwrap_or('?'), label: String::new(), kind: crate::platform::drive_kind(&p.to_string_lossy()), total: 0, free: 0 }).name } else { fsutil::display_name(p) };
                            DItem::new(label).tex(self.icons.item_icon(&icon_source(p), 32))
                        })
                        .collect()
                };
                match self.dropdown(ctx, "folder", pos, &mut sel, &list) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = items.get(i) {
                            self.active_panel = panel;
                            self.tab_mut().navigate(p.clone());
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Folder { panel, dir, pos, sel, items }),
                }
            }
            Popup::History { panel, pos, mut sel } => {
                let (back, fwd, cur) = self
                    .panel(panel)
                    .map(|p| (p.tab().back.clone(), p.tab().forward.clone(), p.tab().path.clone()))
                    .unwrap_or_default();
                let mut paths: Vec<PathBuf> = fwd.iter().cloned().collect();
                paths.push(cur.clone());
                paths.extend(back.iter().rev().cloned());
                let items: Vec<DItem> = paths
                    .iter()
                    .map(|p| DItem::new(fsutil::display_name(p)).tex(self.icons.item_icon(&icon_source(p), 32)).check(*p == cur))
                    .collect();
                match self.dropdown(ctx, "history", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        let fwd_n = fwd.len();
                        if i < fwd_n {
                            for _ in 0..(fwd_n - i) {
                                self.tab_mut().go_forward();
                            }
                        } else if i > fwd_n {
                            for _ in 0..(i - fwd_n) {
                                self.tab_mut().go_back();
                            }
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::History { panel, pos, sel }),
                }
            }
            Popup::Types { panel, pos, mut sel } => {
                let (types, hidden) = self
                    .panel(panel)
                    .map(|p| (p.tab().types(), p.tab().hidden_types.clone()))
                    .unwrap_or_default();
                let mut items = vec![DItem::new(tr("dropdown.all_types")).check(hidden.is_empty()), DItem::sep()];
                for t in &types {
                    // The kind's name, with the extension at the right.
                    let label = fsutil::ext_type_label(t, false);
                    let ext = if t.is_empty() { String::new() } else { format!(".{t}") };
                    items.push(DItem::new(label).keys(&ext).check(!hidden.contains(t)));
                }
                match self.dropdown(ctx, "types", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = self.panel_mut(panel) {
                            let tab = p.tab_mut();
                            if i == 0 {
                                tab.hidden_types.clear();
                            } else if let Some(t) = types.get(i - 2) {
                                if !tab.hidden_types.remove(t) {
                                    tab.hidden_types.insert(t.clone());
                                }
                            }
                            tab.mark_dirty();
                        }
                        Some(Popup::Types { panel, pos, sel })
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Types { panel, pos, sel }),
                }
            }
            Popup::Recents { pos, mut sel } => {
                let recents: Vec<PathBuf> = self.state.recents.iter().filter(|p| fsutil::is_unc(p) || self.probe.may_exist(p)).take(25).cloned().collect();
                let items: Vec<DItem> = if recents.is_empty() {
                    vec![DItem::new(tr("dropdown.no_recents")).on(false)]
                } else {
                    recents.iter().map(|p| DItem::new(fsutil::display_name(p)).tex(self.icons.item_icon(&icon_source(p), 32)).keys(&compact(p.parent().unwrap_or(p)))).collect()
                };
                match self.dropdown(ctx, "recents", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = recents.get(i).cloned() {
                            if p.is_dir() {
                                self.tab_mut().navigate(p);
                            } else {
                                self.open_file(&p);
                            }
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Recents { pos, sel }),
                }
            }
            Popup::PanelMenu { panel, pos, mut sel } => {
                // File Pilot's panel menu: every row has an icon, toggles
                // carry a checkbox at the right.
                let (inspector, subfolders) = self
                    .panel(panel)
                    .map(|p| (p.inspector.is_some(), p.tab().subfolders))
                    .unwrap_or_default();
                let (ext, hidden, system) = (self.opts.show_extensions, self.opts.show_hidden, self.opts.show_system);
                let cmds: Vec<Option<Cmd>> = vec![
                    Some(Cmd::ToggleSubfolders),
                    None,
                    Some(Cmd::ResetView),
                    Some(Cmd::SetDefaultView),
                    Some(Cmd::ResetDefaultView),
                    None,
                    Some(Cmd::ToggleInspector),
                    None,
                    Some(Cmd::SplitRight),
                    Some(Cmd::SplitBottom),
                    None,
                    Some(Cmd::NewTab),
                    Some(Cmd::CloseTab),
                    None,
                    Some(Cmd::Options),
                    Some(Cmd::OpenFileExplorer),
                    Some(Cmd::OpenConsole),
                    None,
                    Some(Cmd::ToggleExtensions),
                    Some(Cmd::ToggleHidden),
                    Some(Cmd::ToggleSystem),
                ];
                let items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| match c {
                        None => DItem::sep(),
                        Some(c) => {
                            let d = DItem::cmd_all(*c);
                            match c {
                                Cmd::ToggleSubfolders => d.g(glyph::SUBFOLDERS).checkbox(subfolders),
                                Cmd::ToggleInspector => d.g(glyph::EYE).checkbox(inspector),
                                Cmd::ResetView => d.g(glyph::RESET),
                                Cmd::SetDefaultView => d.g(glyph::PIN),
                                Cmd::ResetDefaultView => d.g(glyph::RESET).on(crate::views::has_own_default()),
                                Cmd::SplitRight => d.g(glyph::SPLIT_V),
                                Cmd::SplitBottom => d.g(glyph::SPLIT_H),
                                Cmd::NewTab => d.g(glyph::NEW_TAB),
                                Cmd::CloseTab => {
                                    let keys = format!("{}   {}", tr("key.mouse_middle"), d.shortcut);
                                    d.g(glyph::CLOSE).keys(&keys)
                                }
                                Cmd::Options => d.g(glyph::SETTINGS),
                                Cmd::OpenFileExplorer => d.g(glyph::EXPLORER),
                                Cmd::OpenConsole => d.g(glyph::COMMAND),
                                Cmd::ToggleExtensions => d.g(glyph::EXTENSION).checkbox(ext),
                                Cmd::ToggleHidden => d.g(glyph::HIDDEN).checkbox(hidden),
                                Cmd::ToggleSystem => d.g(glyph::SYSTEM).checkbox(system).on(hidden),
                                _ => d,
                            }
                        }
                    })
                    .collect();
                match self.dropdown(ctx, "panelmenu", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        match cmds[i] {
                            // A checkbox: on or off, never moved to the right as Space does.
                            Some(Cmd::ToggleInspector) => {
                                if let Some(p) = self.panel_mut(panel) {
                                    p.show_or_hide_inspector();
                                }
                            }
                            Some(c) => self.exec(c),
                            None => {}
                        }
                        self.overlay.popup.take()
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::PanelMenu { panel, pos, sel }),
                }
            }
            Popup::InspectorFilter { panel, anchor, mut sel } => {
                let nearest = self.panel(panel).and_then(|p| p.inspector.as_ref()).map(|i| i.nearest).unwrap_or(false);
                let items = [DItem::new(tr("inspector.nearest")).check(nearest), DItem::new(tr("inspector.bilinear")).check(!nearest)];
                match self.dropdown_above(ctx, "inspector_filter", anchor, &mut sel, &items, 120.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            insp.nearest = i == 0;
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::InspectorFilter { panel, anchor, sel }),
                }
            }
            Popup::InspectorChannels { panel, anchor, mut sel } => {
                let Some((available, shown)) = self.panel(panel).and_then(|p| p.inspector.as_ref()).and_then(|i| i.channels()) else {
                    return None;
                };
                let names = ["inspector.channel_red", "inspector.channel_green", "inspector.channel_blue", "inspector.channel_alpha"];
                let all: String = "RGBA".chars().zip(available).filter(|(_, on)| *on).map(|(c, _)| c).collect();
                let all = if all.is_empty() { "RGB".to_string() } else if available[..3].iter().all(|&on| !on) { format!("RGB{all}") } else { all };
                let every = shown.iter().zip(available).all(|(&s, a)| s || !a) && shown[..3].iter().any(|&on| on);
                let mut items = vec![DItem::new(all).checkbox(every).check_apart(), DItem::sep()];
                items.extend(names.iter().enumerate().map(|(c, n)| DItem::new(tr(n)).checkbox(shown[c]).on(available[c]).check_apart()));
                match self.dropdown_above(ctx, "inspector_channels", anchor, &mut sel, &items, 140.0) {
                    DResult::Close => None,
                    DResult::Chose(0) => {
                        if let Some(i) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            i.all_channels();
                        }
                        None
                    }
                    DResult::Chose(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            insp.solo_channel(i - 2);
                        }
                        None
                    }
                    DResult::Toggled(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            if i == 0 {
                                insp.all_channels();
                            } else {
                                insp.toggle_channel(i - 2);
                            }
                        }
                        Some(Popup::InspectorChannels { panel, anchor, sel })
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) => Some(Popup::InspectorChannels { panel, anchor, sel }),
                }
            }
            Popup::MarkdownTheme { anchor, mut sel } => {
                use crate::markdown::{label, LIGHT_END, THEMES};
                let mut items = Vec::new();
                let mut ids = Vec::new();
                for (i, id) in THEMES.iter().enumerate() {
                    if i == 1 || i == LIGHT_END {
                        items.push(DItem::sep());
                        ids.push("");
                    }
                    items.push(DItem::new(label(id)).check(*id == self.opts.markdown_theme));
                    ids.push(*id);
                }
                match self.dropdown_above(ctx, "markdown_theme", anchor, &mut sel, &items, 160.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(id) = ids.get(i).filter(|id| !id.is_empty()) {
                            self.opts.markdown_theme = id.to_string();
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::MarkdownTheme { anchor, sel }),
                }
            }
            Popup::ViewMenu { panel, pos, sel } => {
                if self.view_popup(ctx, panel, pos) {
                    Some(Popup::ViewMenu { panel, pos, sel })
                } else {
                    None
                }
            }
            other => Some(other),
        }
    }

    /// File Pilot's view popup: the views stacked at their zoom position
    /// (extra large icons on top, details at the bottom) with a vertical zoom
    /// slider on the right. `anchor` is the top-right corner of the button.
    /// Returns false when it should close.
    fn view_popup(&mut self, ctx: &Context, panel: u64, anchor: Pos2) -> bool {
        let p = self.pal;
        let round = self.opts.round_corners;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return false;
        }
        let Some((zoom, current)) = self.panel(panel).map(|pn| (pn.tab().zoom, pn.tab().view)) else {
            return false;
        };
        let font = FontId::proportional(self.font_px());
        let row_h = (self.font_px() + 8.0).round();
        let range = 10.0 * row_h; // 100% of the slider
        let width = 190.0;
        let height = range + row_h + 20.0;
        let pos = Pos2::new(anchor.x - width, anchor.y - height - 6.0);
        let views = [
            ViewMode::XlIcons,
            ViewMode::LargeIcons,
            ViewMode::MediumIcons,
            ViewMode::List,
            ViewMode::Tree,
            ViewMode::Details,
        ];
        let mut set_zoom: Option<u32> = None;
        let mut set_view: Option<ViewMode> = None;
        let area = egui::Area::new(egui::Id::new("view_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(round, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(width - 20.0, height - 20.0), Sense::hover());
                        let bottom = r.bottom() - row_h / 2.0;
                        let y_of = |z: u32| bottom - range * z as f32 / 100.0;
                        let list_r = r.right() - 30.0;
                        for v in views {
                            let cy = y_of(v.default_zoom());
                            let item = Rect::from_min_max(Pos2::new(r.left(), cy - row_h / 2.0 + 1.0), Pos2::new(list_r, cy + row_h / 2.0 - 1.0));
                            let resp = ui.interact(item, ui.id().with(("view", v.label_key())), Sense::click());
                            if v == current {
                                ui.painter().rect_filled(item, widgets::radius(round, 4), p.accent);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(item, widgets::radius(round, 4), p.accent.gamma_multiply(0.4));
                            }
                            ui.painter().hline(item.x_range(), item.bottom() + 1.0, Stroke::new(1.0_f32, p.border));
                            let g = match v {
                                ViewMode::Details => glyph::LIST,
                                ViewMode::Tree => glyph::TREE,
                                ViewMode::List => glyph::LIST,
                                _ => glyph::IMAGE,
                            };
                            paint_glyph(ui, Pos2::new(item.left() + 14.0, cy), g, 13.0, p.text);
                            ui.painter().text(Pos2::new(item.left() + 30.0, cy), Align2::LEFT_CENTER, tr(v.label_key()), font.clone(), p.text);
                            let cmd = match v {
                                ViewMode::Details => Cmd::ViewDetails,
                                ViewMode::Tree => Cmd::ViewTree,
                                ViewMode::List => Cmd::ViewList,
                                ViewMode::MediumIcons => Cmd::ViewMediumIcons,
                                ViewMode::LargeIcons => Cmd::ViewLargeIcons,
                                ViewMode::XlIcons => Cmd::ViewXlIcons,
                            };
                            let info = commands::info(cmd);
                            let tip = format!(
                                "{} {}",
                                trf("bottom.cmd", &[("name", &tr(&format!("cmd.{}", info.id)))]),
                                commands::first_chip(cmd)
                            );
                            if resp.on_hover_text(tip).clicked() {
                                set_view = Some(v);
                            }
                        }
                        // Vertical slider: drag the knob (the track itself does not jump).
                        let track = Rect::from_min_max(Pos2::new(r.right() - 12.0, y_of(100)), Pos2::new(r.right() - 6.0, y_of(0)));
                        ui.painter().rect_filled(track.expand2(Vec2::new(0.0, 3.0)), egui::CornerRadius::same(3), p.control);
                        let knob = Pos2::new(track.center().x, y_of(zoom));
                        let knob_rect = Rect::from_center_size(knob, Vec2::splat(18.0));
                        let kresp = ui.interact(knob_rect, ui.id().with("view_knob"), Sense::drag());
                        let knob_color = if kresp.hovered() || kresp.dragged() { Color32::from_gray(225) } else { p.accent };
                        ui.painter().circle_filled(knob, 8.0, knob_color);
                        ui.painter().circle_stroke(knob, 8.0, Stroke::new(1.0_f32, p.accent));
                        if kresp.dragged() {
                            if let Some(pt) = ctx.pointer_latest_pos() {
                                let f = ((y_of(0) - pt.y) / range).clamp(0.0, 1.0);
                                set_zoom = Some((f * 100.0).round() as u32);
                            }
                        }
                    });
            });
        if let Some(pn) = self.panel_mut(panel) {
            let t = pn.tab_mut();
            if let Some(v) = set_view {
                t.set_view(v);
            }
            if let Some(z) = set_zoom {
                t.set_zoom(z);
            }
        }
        if set_view.is_some() {
            return false;
        }
        // Close on a click outside, or when the pointer wanders well away
        // from the popup and its button (File Pilot closes on leaving).
        let popup_rect = area.response.rect;
        let button = Rect::from_min_max(Pos2::new(anchor.x - 260.0, anchor.y), Pos2::new(anchor.x, anchor.y + 40.0));
        let near = |pt: Pos2| popup_rect.expand(24.0).contains(pt) || button.expand(8.0).contains(pt);
        let dragging = ctx.dragged_id().is_some();
        let outside_click = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pt| !popup_rect.contains(pt));
        let wandered = !dragging && ctx.pointer_latest_pos().is_some_and(|pt| !near(pt));
        !(outside_click || wandered)
    }

    /// The items of the menu's Google Drive submenu, by the state of Google
    /// Drive for desktop, with what each does.
    fn gdrive_menu(&self) -> (Vec<DItem>, Vec<Option<GdriveAct>>) {
        let status = self.gdrive_status.lock().unwrap().clone();
        let mut items = Vec::new();
        let mut acts = Vec::new();
        match (status.exe.is_some(), status.running) {
            (false, _) => {
                items.push(DItem::new(tr("gdrive.menu_install")).g(glyph::DOWNLOAD));
                acts.push(Some(GdriveAct::Install));
                items.push(DItem::new(tr("gdrive.menu_download_page")).g(glyph::EXPLORER));
                acts.push(Some(GdriveAct::DownloadPage));
            }
            (true, running) => {
                if running {
                    items.push(DItem::new(tr("gdrive.menu_open")).g(glyph::CLOUD));
                    acts.push(Some(GdriveAct::Open));
                    items.push(DItem::new(tr("gdrive.menu_quit")).g(glyph::MINIMIZE));
                    acts.push(Some(GdriveAct::Quit));
                } else {
                    items.push(DItem::new(tr("gdrive.menu_start")).g(glyph::CLOUD));
                    acts.push(Some(GdriveAct::Open));
                }
                items.push(DItem::sep());
                acts.push(None);
                items.push(DItem::new(tr("gdrive.menu_uninstall")).g(glyph::CLOSE));
                acts.push(Some(GdriveAct::Uninstall));
            }
        }
        (items, acts)
    }

    fn gdrive_menu_act(&mut self, act: GdriveAct) {
        match act {
            GdriveAct::Install => match crate::gdrive_desktop::install() {
                Ok(()) => self.toast(tr("gdrive.installing"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            GdriveAct::DownloadPage => crate::update::open_page(crate::gdrive_desktop::DOWNLOAD_PAGE),
            GdriveAct::Open => self.google_drive(),
            GdriveAct::Quit => self.quit_google_drive(),
            GdriveAct::Uninstall => self.exec(Cmd::UninstallGoogleDrive),
        }
    }
}
