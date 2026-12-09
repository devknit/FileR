//! The views of the listing (details and tree, list, icons): scrolling,
//! and how each item is drawn.

use super::*;
use super::column_ui::{cell_text, entry_bytes, folder_total, shade_dead, usage_bar, Cols, Pick};
use super::interact::{background_interact, item_interact, os_drag_into, rename_field, rubber_band};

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

/// Where the area `id` is scrolled to along `axis` (before it is shown).
fn offset_now(ui: &Ui, id: egui::Id, axis: usize) -> Option<f32> {
    egui::scroll_area::State::load(ui.ctx(), id).map(|s| s.offset[axis])
}

/// Scrolled by hand in a frame, not to the cursor (`auto`): a wheel step
/// (`wheel`), or the offset moved otherwise (the smooth wheel, the scroll
/// bar) from `before` to `after`.
fn by_hand(auto: bool, wheel: bool, before: Option<f32>, after: f32) -> bool {
    wheel || (!auto && before.is_some_and(|b| (after - b).abs() > 0.5))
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

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_details(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, body: Rect, cols: &Cols, tree: bool, icon: f32) {
    let p = cx.pal;
    let row_h = cx.row_h;
    let font = FontId::proportional(cx.font_px);
    let n = tab.rows.len();
    let bg = ui.interact(body, ui.id().with(("listbg", tab.id)), Sense::click_and_drag());
    background_interact(cx, tab, &bg);

    let scroll_id = egui::Id::new(("rows", tab.id));
    // show_rows puts the item spacing between rows: that is the pitch.
    let pitch = row_h + ui.spacing().item_spacing.y;
    let auto = scroll_offset(ui, area_id(ui, scroll_id), tab.cursor(), tab.scroll_to_cursor, pitch, body.height());
    let wheel = if auto.is_none() { wheel_step(ui, cx.opts, area_id(ui, scroll_id), 1, body, pitch, wheel_lines(pitch, body.height())) } else { None };
    let before = offset_now(ui, area_id(ui, scroll_id), 1);
    let offset = auto.or(wheel);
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
            // A press in the gap between two rows goes to the nearer one (as
            // in Explorer), not to the empty part.
            let (r, _) = ui.allocate_exact_size(Vec2::new(body.width(), row_h), Sense::hover());
            let gap = ui.spacing().item_spacing.y / 2.0;
            let resp = ui.interact(r.expand2(Vec2::new(0.0, gap)), ui.id().with(("row", i)), Sense::click_and_drag());
            let row = Rect::from_min_max(Pos2::new(body.left() + PAD - 4.0, r.top()), Pos2::new(right, r.bottom()));
            let e = tab.rows[i].e.clone();
            let depth = tab.rows[i].depth;
            let selected = tab.sel.set.contains(&e.path);
            let rad = widgets::radius(cx.opts.round_corners, 4);
            // Only the checkbox and name columns choose the item: the row is
            // lit only over them.
            let over_item = resp.hovered() && ui.input(|inp| inp.pointer.latest_pos()).is_some_and(|q| cols.pick(q.x) != Pick::Empty);
            let lit = if selected {
                Lit::None
            } else if (resp.dnd_hover_payload::<DragPaths>().is_some() || os_drag_into(cx, &e.path, &resp)) && e.is_dir {
                Lit::Drop
            } else if over_item {
                Lit::Hover
            } else if cx.opts.alternating_rows && i % 2 == 1 {
                Lit::Alt
            } else {
                Lit::None
            };
            if item_fill(ui, &p, row, rad, selected, lit) {
                shade_dead(ui, &dead, row, rad, shade);
            }
            item_cursor(ui, cx, tab, i, row, rad, selected);
            let dim = if selected { p.on_accent().gamma_multiply(0.85) } else { p.text_dim };
            let busy = crate::ops::busy_info(&e.path);
            let faded = cx.cut.contains(&e.path) || e.hidden || busy.is_some();
            let text_color = name_color(&p, selected, faded);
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
                if resp.hovered() || (selected && tab.sel.set.len() > 1) {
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
                ui.painter().image(t, ir, UV, icon_tint(faded));
            }
            item_overlay(ui, cx, &e, ir);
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
            let outside_name = resp.drag_started_by(PointerButton::Primary)
                && ui.input(|inp| inp.pointer.press_origin()).is_some_and(|o| o.x < cols.name().0 || o.x > cols.name().1);
            if outside_name {
                cx.pointer.band_pending = ui.input(|inp| inp.pointer.press_origin());
                if !cx.active {
                    cx.acts.push(Act::ActivatePanel(cx.panel));
                }
            } else {
                let name_col = Rect::from_min_max(Pos2::new(cols.name().0, r.top()), Pos2::new(cols.name().1, r.bottom()));
                let pick = resp.interact_pointer_pos().map_or(Pick::Item, |q| cols.pick(q.x));
                item_interact(ui, cx, tab, i, &resp, row, name_col, pick);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 1);
    if by_hand(auto.is_some(), wheel.is_some(), before, out.state.offset.y) {
        tab.scrolled_by_hand();
    }
    // The band chooses an item where a click would (the option), in the
    // content's coordinates (the listing does not scroll sideways).
    let live: Vec<(f32, f32)> = cols.live_spans(body.left(), body.right()).into_iter().map(|(a, b)| (a - body.left(), b - body.left())).collect();
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(0.0, n as f32 * pitch), &|i, band| {
        let (top, bottom) = (i as f32 * pitch, i as f32 * pitch + row_h);
        live.iter().any(|&(a, b)| band.intersects(Rect::from_min_max(Pos2::new(a, top), Pos2::new(b, bottom))))
    });
    if rename_rect.is_some() {
        // Dim everything else while renaming.
        ui.painter().rect_filled(body, 0.0, p.bg.gamma_multiply(150.0 / 255.0));
    }
    rename_field(ui, cx, tab, rename_rect, &font);
}

pub(super) fn draw_list_view(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, area: Rect, icon: f32) -> usize {
    let p = cx.pal;
    let row_h = cx.row_h;
    let font = FontId::proportional(cx.font_px);
    let body = area.shrink2(Vec2::new(PAD - 4.0, 6.0));
    let rows_per_col = ((body.height() - 14.0) / row_h).floor().max(1.0) as usize;
    let col_w = (220.0 + icon * 2.0).min(360.0);
    let n = tab.rows.len();
    let ncols = n.div_ceil(rows_per_col);
    let bg = ui.interact(area, ui.id().with(("listbg", tab.id)), Sense::click_and_drag());
    background_interact(cx, tab, &bg);

    let scroll_id = egui::Id::new(("listcols", tab.id));
    let mut area_sc = egui::ScrollArea::horizontal().id_salt(scroll_id).auto_shrink([false, false])
        // A drag in the listing selects with a rubber band (or moves items),
        // it does not scroll.
        .drag_to_scroll(false);
    let (mut auto, mut wheel) = (false, false);
    let before = offset_now(ui, area_id(ui, scroll_id), 0);
    if tab.scroll_to_cursor {
        if let (Some(c), Some(state)) = (tab.cursor(), egui::scroll_area::State::load(ui.ctx(), area_id(ui, scroll_id))) {
            let x = (c / rows_per_col) as f32 * col_w;
            let off = state.offset.x;
            if x < off {
                area_sc = area_sc.horizontal_scroll_offset(x);
                auto = true;
            } else if x + col_w > off + body.width() {
                area_sc = area_sc.horizontal_scroll_offset(x + col_w - body.width());
                auto = true;
            }
        }
        tab.scroll_to_cursor = false;
    } else if let Some(x) = wheel_step(ui, cx.opts, area_id(ui, scroll_id), 0, body, col_w, 1.0) {
        area_sc = area_sc.horizontal_scroll_offset(x);
        wheel = true;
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
                let selected = tab.sel.set.contains(&e.path);
                let rad = widgets::radius(cx.opts.round_corners, 4);
                item_fill(ui, &p, r, rad, selected, if resp.hovered() { Lit::Hover } else { Lit::None });
                item_cursor(ui, cx, tab, i, r, rad, selected);
                let px = (icon * cx.ppp).round() as u32;
                let ir = Rect::from_center_size(Pos2::new(r.left() + 6.0 + icon / 2.0, r.center().y), Vec2::splat(icon));
                let busy = crate::ops::busy_info(&e.path);
                let faded = cx.cut.contains(&e.path) || e.hidden || busy.is_some();
                if let Some(t) = cx.icons.entry_icon(&e, px) {
                    ui.painter().image(t, ir, UV, icon_tint(faded));
                }
                item_overlay(ui, cx, &e, ir);
                let room = match busy {
                    Some(info) => busy_bar(ui, cx, r.shrink2(Vec2::new(0.0, 2.0)), info, rad, &e.path, ui.rect_contains_pointer(r), font.clone()) + 8.0,
                    None => 4.0,
                };
                let nr = Rect::from_min_max(Pos2::new(r.left() + icon + 14.0, r.top()), r.max - Vec2::new(room, 0.0));
                if renaming.as_ref() == Some(&e.path) {
                    rename_rect = Some(nr);
                } else {
                    let color = name_color(&p, selected, faded);
                    let job = highlighted(&display_name(&e, cx.opts), &tab.rows[i].hl, font.clone(), color, if selected { Color32::WHITE } else { p.highlight });
                    widgets::paint_truncated(ui, nr, job, false);
                }
                item_interact(ui, cx, tab, i, &resp, r, nr, Pick::Item);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 0);
    if by_hand(auto, wheel, before, out.state.offset.x) {
        tab.scrolled_by_hand();
    }
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(ncols as f32 * col_w, 0.0), &|i, band| {
        let (c, rr) = (i / rows_per_col, i % rows_per_col);
        band.intersects(Rect::from_min_size(Pos2::new(c as f32 * col_w, rr as f32 * row_h), Vec2::new(col_w - 6.0, row_h)))
    });
    rename_field(ui, cx, tab, rename_rect, &font);
    rows_per_col
}

pub(super) fn draw_icons_view(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, area: Rect, icon: f32) -> usize {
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
    background_interact(cx, tab, &bg);

    let scroll_id = egui::Id::new(("tiles", tab.id));
    let cursor_row = tab.cursor().map(|c| c / per_row);
    let pitch = tile_h + ui.spacing().item_spacing.y;
    let auto = scroll_offset(ui, area_id(ui, scroll_id), cursor_row, tab.scroll_to_cursor, pitch, body.height());
    let wheel = if auto.is_none() { wheel_step(ui, cx.opts, area_id(ui, scroll_id), 1, body, pitch, 1.0) } else { None };
    let before = offset_now(ui, area_id(ui, scroll_id), 1);
    let offset = auto.or(wheel);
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
                let selected = tab.sel.set.contains(&e.path);
                let rad = widgets::radius(cx.opts.round_corners, 6);
                item_fill(ui, &p, r, rad, selected, if resp.hovered() { Lit::Hover } else { Lit::None });
                item_cursor(ui, cx, tab, i, r, rad, selected);
                let ir = Rect::from_center_size(Pos2::new(r.center().x, r.top() + 8.0 + icon / 2.0), Vec2::splat(icon));
                let busy = crate::ops::busy_info(&e.path);
                let faded = cx.cut.contains(&e.path) || e.hidden || busy.is_some();
                let tex = if icon > 40.0 { cx.icons.entry_thumb(&e, px) } else { None }.or_else(|| cx.icons.entry_large_icon(&e, px.min(256)));
                if let Some(t) = tex {
                    if let Some(meta) = ui.ctx().tex_manager().read().meta(t) {
                        let [w, h] = meta.size;
                        let s = (icon / w.max(h) as f32).min(4.0);
                        let size = Vec2::new(w as f32 * s, h as f32 * s);
                        ui.painter().image(t, Rect::from_center_size(ir.center(), size), UV, icon_tint(faded));
                    }
                }
                item_overlay(ui, cx, &e, ir);
                let nr = Rect::from_min_max(Pos2::new(r.left() + 4.0, ir.bottom() + 6.0), Pos2::new(r.right() - 4.0, ir.bottom() + 6.0 + name_h));
                if let Some(info) = busy {
                    // A bar along the bottom of the tile.
                    let bar = Rect::from_min_max(Pos2::new(r.left() + 6.0, r.bottom() - 6.0 - cx.font_px - 6.0), Pos2::new(r.right() - 6.0, r.bottom() - 4.0));
                    busy_bar(ui, cx, bar, info, CornerRadius::same(3), &e.path, ui.rect_contains_pointer(r), FontId::proportional(cx.font_px * 0.9));
                }
                if renaming.as_ref() == Some(&e.path) {
                    rename_rect = Some(Rect::from_min_size(nr.min, Vec2::new(nr.width(), cx.font_px + 8.0)));
                } else {
                    let color = name_color(&p, selected, faded);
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
                item_interact(ui, cx, tab, i, &resp, r, nr, Pick::Item);
            }
        }
    });
    debug_assert_eq!(out.id, area_id(ui, scroll_id), "scroll area id");
    remember_wheel_max(ui, &out, 1);
    if by_hand(auto.is_some(), wheel.is_some(), before, out.state.offset.y) {
        tab.scrolled_by_hand();
    }
    rubber_band(ui, cx, tab, &bg, body, out.id, Vec2::new(0.0, nrows as f32 * pitch), &|i, band| {
        let (row, c) = (i / per_row, i % per_row);
        band.intersects(Rect::from_min_size(Pos2::new(c as f32 * tile_w, row as f32 * pitch), Vec2::new(tile_w - 6.0, tile_h - 6.0)))
    });
    rename_field(ui, cx, tab, rename_rect, &font);
    per_row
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

/// A row under the pointer (File Pilot's look): a light accent tint with a
/// 1 px accent outline.
/// What lights an item that is not chosen.
#[derive(Clone, Copy)]
enum Lit {
    None,
    /// Dragged items would go into it.
    Drop,
    /// Under the pointer.
    Hover,
    /// Every other row, with alternating rows.
    Alt,
}

/// The background of an item in `r`, the same in every view: the accent
/// when chosen, else as `lit` says. Whether anything was painted.
fn item_fill(ui: &Ui, p: &Palette, r: Rect, rad: CornerRadius, selected: bool, lit: Lit) -> bool {
    match lit {
        _ if selected => {
            ui.painter().rect_filled(r, rad, p.accent);
        }
        Lit::Drop => {
            ui.painter().rect_filled(r, rad, p.accent.gamma_multiply(0.5));
        }
        Lit::Hover => hover_row(ui, p, r, rad),
        Lit::Alt => {
            ui.painter().rect_filled(r, rad, p.alt_row);
        }
        Lit::None => return false,
    }
    true
}

/// The outline of the keyboard's cursor, on item `i` in `r` (not on a
/// chosen one, and only while the listing has the keys).
fn item_cursor(ui: &Ui, cx: &Ctx, tab: &Tab, i: usize, r: Rect, rad: CornerRadius, selected: bool) {
    if tab.cursor() == Some(i) && !selected && cx.keys {
        ui.painter().rect_stroke(r, rad, Stroke::new(1.0_f32, cx.pal.accent), StrokeKind::Inside);
    }
}

/// The overlay of an item (version control state, shortcuts...) over its
/// icon at `ir`, if it has one.
fn item_overlay(ui: &Ui, cx: &mut Ctx, e: &Entry, ir: Rect) {
    if let Some((o, or)) = overlay_at(cx, e, ir) {
        ui.painter().image(o, or, UV, Color32::WHITE);
    }
}

/// The color of an item's name: on the accent when chosen, faded while it
/// is cut, hidden or being worked on.
fn name_color(p: &Palette, selected: bool, faded: bool) -> Color32 {
    let c = if selected { p.on_accent() } else { p.text };
    if faded { c.gamma_multiply(0.55) } else { c }
}

/// The tint of an item's icon: faded as its name is.
fn icon_tint(faded: bool) -> Color32 {
    if faded { Color32::from_white_alpha(130) } else { Color32::WHITE }
}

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

#[cfg(test)]
mod tests {
    use super::*;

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
}
