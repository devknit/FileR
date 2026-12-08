//! The columns of the details view: their places, the header, the text
//! of each cell, and fitting a column to its texts.

use super::*;

// ---------------------------------------------------------------- columns

pub(super) struct Cols {
    pub(super) check: Option<Rect>,
    /// Where the checkbox column ends (the left edge of the columns): a
    /// press left of it toggles the item, as with Ctrl.
    check_end: f32,
    /// Where each column is drawn, by column id (hidden ones are empty).
    pub(super) at: [(f32, f32); COUNT],
    /// Where each column is heading; `at` slides there while a column is
    /// being moved.
    slots: [(f32, f32); COUNT],
    /// A press anywhere in a row chooses its item (an option).
    whole_row: bool,
}

impl Cols {
    pub(super) fn name(&self) -> (f32, f32) {
        self.at[NAME]
    }

    /// What a press at `x` in a row does: only the checkbox and name
    /// columns choose the item; the other columns are like the empty part
    /// of the listing (unless the option makes the whole row choose it).
    pub(super) fn pick(&self, x: f32) -> Pick {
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
    pub(super) fn live_spans(&self, l: f32, r: f32) -> Vec<(f32, f32)> {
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
    pub(super) fn dead_spans(&self, l: f32, r: f32) -> Vec<(f32, f32)> {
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
pub(super) fn shade_dead(ui: &Ui, spans: &[(f32, f32)], area: Rect, rad: CornerRadius, color: Color32) {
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
pub(super) enum Pick {
    /// The item itself (its name, or anywhere in a tile).
    Item,
    /// Its checkbox column: toggles it as a click with Ctrl does.
    Check,
    /// Another column of its row: as the empty part of the listing.
    Empty,
}

/// The column being moved by its header: (column id, pointer offset from
/// the left edge of the header when it was grabbed).
pub(super) fn col_drag_id(tab: u64) -> egui::Id {
    egui::Id::new(("col_drag", tab))
}

/// The columns' order before the column being moved was grabbed: put back
/// when the move is cancelled (see `Pointer::cancel_drags`).
pub(super) fn col_drag_from_id(tab: u64) -> egui::Id {
    egui::Id::new(("col_drag_from", tab))
}

/// Until when (in `InputState::time`) the columns slide to their places.
fn col_slide_id(tab: u64) -> egui::Id {
    egui::Id::new(("col_slide", tab))
}

/// Size of the drive holding `dir`.
pub(super) fn volume_total(drives: &std::sync::Arc<std::sync::Mutex<Vec<crate::platform::DriveInfo>>>, dir: &Path) -> u64 {
    let list = drives.lock().unwrap_or_else(|e| e.into_inner());
    list.iter().find(|d| dir.starts_with(&d.root)).map_or(0, |d| d.total)
}

pub(super) fn column_layout(ui: &Ui, cx: &mut Ctx, header: Rect, tab: u64) -> Cols {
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

pub(super) fn draw_header(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, r: Rect, cols: &Cols) {
    let p = cx.pal;
    if let Some(cr) = cols.check {
        let all = !tab.rows.is_empty() && tab.sel.set.len() >= tab.rows.len();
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
        ui.data_mut(|d| {
            d.remove_temp::<(usize, f32)>(drag_id);
            d.remove_temp::<Vec<usize>>(col_drag_from_id(tab.id));
        });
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
        if resp.drag_started_by(PointerButton::Primary) {
            let grab = ui.input(|i| i.pointer.press_origin()).map_or(0.0, |o| o.x - cols.slots[*col].0);
            let from = cx.col_order.clone();
            ui.data_mut(|d| {
                d.insert_temp(drag_id, (*col, grab));
                d.insert_temp(col_drag_from_id(tab.id), from);
            });
            dragging = Some((*col, grab));
        }
        if resp.drag_stopped_by(PointerButton::Primary) {
            let now = ui.input(|i| i.time);
            ui.data_mut(|d| {
                d.remove_temp::<(usize, f32)>(drag_id);
                d.remove_temp::<Vec<usize>>(col_drag_from_id(tab.id));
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
            if hresp.dragged_by(PointerButton::Primary) || (hresp.hovered() && !hresp.dragged()) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if hresp.dragged_by(PointerButton::Primary) {
                let order: Vec<usize> = items.iter().map(|it| it.0).collect();
                move_edge(&order, v, &mut cx.col_w[..], hresp.drag_delta().x);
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

/// Moves the left edge of the `v`-th column of `order` by `d`. The name
/// column takes up the rest: left of it (and at its own edge) the column
/// before the edge widens, right of it the column after the edge narrows,
/// so that the edge follows the pointer either way.
fn move_edge(order: &[usize], v: usize, w: &mut [f32], d: f32) {
    let name_at = order.iter().position(|c| *c == NAME).unwrap_or(0);
    let (c, sign) = if v <= name_at { (order[v - 1], 1.0) } else { (order[v], -1.0) };
    if c != NAME {
        w[c] = (w[c] + sign * d).clamp(36.0, 400.0);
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
pub(super) fn entry_bytes(stats: &mut FolderStats, e: &Entry, folder_sizes: bool) -> Option<u64> {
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
pub(super) fn cell_text(stats: &mut FolderStats, e: &Entry, col: usize, folder_sizes: bool, folder_total: u64, volume_total: u64) -> String {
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
                        _ if st.sizing => String::new(),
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
pub(super) fn folder_total(stats: &mut FolderStats, tab: &Tab, folder_sizes: bool) -> u64 {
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

/// A framed bar with the percentage in it (usage columns); red when nearly full.
pub(super) fn usage_bar(ui: &Ui, p: &Palette, cell: Rect, ratio: f64, font: FontId, selected: bool) {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn cols(check: bool, name: (f32, f32), whole_row: bool) -> Cols {
        let mut at = [(0.0, 0.0); COUNT];
        at[NAME] = name;
        Cols { check: check.then(|| Rect::from_min_size(Pos2::ZERO, Vec2::splat(14.0))), check_end: 30.0, at, slots: at, whole_row }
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

    /// Where the left edge of each column falls, the name taking up the
    /// rest of `total`.
    fn edges(order: &[usize], w: &[f32], total: f32) -> Vec<f32> {
        let rest: f32 = order.iter().filter(|c| **c != NAME).map(|c| w[*c]).sum();
        let mut x = 0.0;
        order.iter().map(|c| {
            let at = x;
            x += if *c == NAME { total - rest } else { w[*c] };
            at
        }).collect()
    }

    #[test]
    fn a_column_edge_follows_the_pointer_on_either_side_of_the_name() {
        let order = [columns::TYPE, columns::MODIFIED, NAME, columns::SIZE, columns::FILES];
        for v in 1..order.len() {
            let mut w = [100.0; COUNT];
            let before = edges(&order, &w, 800.0);
            move_edge(&order, v, &mut w, 20.0);
            let after = edges(&order, &w, 800.0);
            assert_eq!(after[v], before[v] + 20.0, "the edge of column {v}");
            // The columns on the far side from the name stay.
            let far: Vec<usize> = if v <= 2 { (0..v).collect() } else { (v + 1..order.len()).collect() };
            for k in far {
                assert_eq!(after[k], before[k], "column {k} stays");
            }
        }
    }

    #[test]
    fn live_spans_are_the_checkbox_and_name_columns() {
        assert_eq!(cols(true, (30.0, 200.0), false).live_spans(10.0, 500.0), vec![(30.0, 200.0), (10.0, 30.0)]);
        assert_eq!(cols(false, (30.0, 200.0), false).live_spans(10.0, 500.0), vec![(30.0, 200.0)]);
        assert_eq!(cols(true, (30.0, 200.0), true).live_spans(10.0, 500.0), vec![(10.0, 500.0)]);
    }
}
