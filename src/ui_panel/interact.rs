//! What the pointer does to the items of the listing: clicks, drags,
//! drops, the rubber band, renaming in place.

use super::*;
use super::column_ui::Pick;

/// Common interactions of an item (row or tile). Returns true when it was
/// double-clicked (or single-clicked with "single-click to open").
/// `name` is where the item's name is (its column in the details): a slow
/// second click there starts renaming. `shown` is where the item is drawn
/// (a row takes presses a little beyond it, in the gaps between rows).
#[allow(clippy::too_many_arguments)]
pub(super) fn item_interact(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, i: usize, resp: &egui::Response, shown: Rect, name: Rect, pick: Pick) {
    let e = tab.rows[i].e.clone();
    let busy = crate::ops::busy_of(&e.path).is_some();
    os_drag_note(ui, cx, &e, resp, shown, busy);
    // An item a copy or move is working on takes nothing: no click, menu,
    // drag or drop until the job is done.
    if busy {
        // Not-allowed over the item, but not over its × (which cancels).
        let over_x = ui.ctx().data(|d| d.get_temp::<u64>(egui::Id::new("busy_x_hover"))) == Some(ui.ctx().cumulative_pass_nr());
        if (resp.hovered() && !over_x) || resp.dnd_hover_payload::<DragPaths>().is_some() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        }
        if resp.dnd_hover_payload::<DragPaths>().is_some() {
            cx.pointer.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), None);
        }
        let _ = crate::tab::take_dropped_paths(resp);
        return;
    }
    if pick == Pick::Empty {
        empty_clicks(cx, tab, resp);
        item_drop(ui, cx, tab, &e, resp, shown);
        return;
    }
    let is_sel = tab.sel.set.contains(&e.path);
    // The only item selected before this click (a slow second click on it
    // starts renaming, as in Explorer).
    let only_selected = is_sel && tab.sel.set.len() == 1;
    if pick == Pick::Check && resp.clicked() {
        if !cx.active {
            cx.acts.push(Act::ActivatePanel(cx.panel));
        }
        tab.toggle_check(i);
        cx.pointer.last_click = None;
        cx.pointer.pending_rename = None;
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
        double = cx.pointer.last_click.take().is_some_and(|p| p == e.path) && widgets::double_clicked(&resp);
        cx.pointer.last_click = (!double).then(|| e.path.clone());
    }
    let open = double || (cx.opts.single_click_open && pick == Pick::Item && resp.clicked() && !cx.mods.ctrl && !cx.mods.shift);
    if open {
        cx.acts.push(Act::OpenEntry(cx.panel, e.clone()));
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
    if resp.drag_started_by(PointerButton::Primary) {
        let paths = if is_sel { tab.targets() } else { vec![e.path.clone()] };
        resp.dnd_set_drag_payload(DragPaths(paths));
    }
    item_drop(ui, cx, tab, &e, resp, shown);
}

/// While a drag from another program is over the window, item `e` (taking
/// the pointer as `resp`, drawn over `shown`) is noted for it if it takes a
/// drop otherwise than the listing (see `shell::OsDragFrame`): a folder's,
/// or one being worked on. One the drag goes into is tinted, as a drag in
/// FileR tints it (`item_drop`). Shortcuts and programs are not: what they
/// take is the shell's to say (`fsutil::file_drop`), not asked meanwhile.
fn os_drag_note(ui: &Ui, cx: &mut Ctx, e: &Entry, resp: &egui::Response, shown: Rect, busy: bool) {
    let Some(os) = cx.os.as_deref_mut() else { return };
    if os.note(resp.interact_rect, &e.path, e.is_dir, busy) {
        ui.painter().rect_filled(shown, widgets::radius(cx.opts.round_corners, 4), cx.pal.accent.gamma_multiply(0.35));
    }
}

/// Whether a drag from another program over the window goes into item
/// `path`, taking the pointer as `resp`.
pub(super) fn os_drag_into(cx: &Ctx, path: &Path, resp: &egui::Response) -> bool {
    cx.os.as_deref().is_some_and(|os| os.goes_into(resp.interact_rect, path))
}

/// As in Explorer: a folder takes a drop into it, a program (or a shortcut
/// to one) opens the items, any other file passes the drop on to the
/// listing's folder. An item being dragged takes nothing, nor a shortcut
/// whose target is still being read (see `fsutil::file_drop`). The tint is drawn
/// over `shown`, the item as drawn.
fn item_drop(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, e: &Entry, resp: &egui::Response, shown: Rect) {
    let hovering = resp.dnd_hover_payload::<DragPaths>();
    let dropped = crate::tab::take_dropped_paths(resp);
    let payload = hovering.clone().or_else(|| dropped.clone());
    let own = payload.as_ref().is_some_and(|pl| pl.0.contains(&e.path));
    // Asked of the shell (the kind's drop handler; where a shortcut leads).
    let on_file = if payload.is_some() && !own && !e.is_dir { fsutil::file_drop(e, ui.ctx()) } else { None };
    let reading = matches!(on_file, Some(fsutil::FileDrop::Reading));
    let into = match &on_file {
        Some(fsutil::FileDrop::Folder(f)) => Some(f.clone()),
        _ if e.is_dir => Some(e.path.clone()),
        _ => None,
    };
    let handler = matches!(on_file, Some(fsutil::FileDrop::Handler));
    if hovering.is_some() {
        let rad = widgets::radius(cx.opts.round_corners, 4);
        if own {
            cx.pointer.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::NotAllowed);
        } else if reading {
            cx.pointer.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), None);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Progress);
        } else if let Some(f) = &into {
            cx.pointer.drag_over_item = true;
            crate::tab::set_drop_hint(ui.ctx(), Some(f.clone()));
            ui.painter().rect_filled(shown, rad, cx.pal.accent.gamma_multiply(0.35));
        } else if handler {
            cx.pointer.drag_over_item = true;
            crate::tab::set_launch_hint(ui.ctx(), e.path.clone());
            ui.painter().rect_filled(shown, rad, cx.pal.accent.gamma_multiply(0.35));
        } else {
            cx.pointer.drag_over_file = true;
        }
    }
    if let Some(payload) = dropped {
        // The panel dropped on becomes active (its status bar shows the
        // progress).
        if own || reading {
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
        cx.pointer.pending_rename = Some((path.to_path_buf(), now + wait));
        ui.ctx().request_repaint_after(crate::repaint::once_due(std::time::Duration::from_secs_f64(wait)));
        return;
    }
    let Some((p, due)) = &cx.pointer.pending_rename else { return };
    if p != path {
        return;
    }
    let interrupted = ui.input(|i| i.pointer.any_pressed() || i.events.iter().any(|e| matches!(e, egui::Event::Key { pressed: true, .. })));
    let still_alone = tab.sel.set.len() == 1 && tab.sel.set.contains(path);
    if interrupted || !still_alone || tab.renaming.is_some() || now > due + 1.0 {
        cx.pointer.pending_rename = None;
    } else if now >= *due {
        cx.pointer.pending_rename = None;
        tab.start_rename();
        // The row was drawn before renaming started, and nothing else (no
        // input: the pointer may be still) asks for the frame to draw the
        // field in (#552).
        ui.ctx().request_repaint();
    } else {
        ui.ctx().request_repaint_after(crate::repaint::once_due(std::time::Duration::from_secs_f64(due - now)));
    }
}

pub(super) fn background_interact(cx: &mut Ctx, tab: &mut Tab, resp: &egui::Response) {
    empty_clicks(cx, tab, resp);
    // Drops on the empty part are taken after the items were drawn (see
    // `rubber_band`): the background contains the pointer under every item.
    cx.pointer.drag_over_item = false;
}

/// Clicks on the empty part of a listing (or on a column of a row other
/// than its checkbox and name): a click clears the selection, a double
/// click goes up (an option), a right click opens the folder's menu.
fn empty_clicks(cx: &mut Ctx, tab: &mut Tab, resp: &egui::Response) {
    if resp.clicked() {
        cx.pointer.last_click = None;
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

impl super::Pointer {
    /// Cancels what the left button drags in the listing of `tab` (see
    /// `App::cancel_drags`): the rubber band, and a column moved by its
    /// header, which goes back where it was if `tab` is `shown` (one not
    /// shown keeps its columns as they are, the drag merely forgotten).
    pub fn cancel_drags(&mut self, ctx: &egui::Context, tab: &mut Tab, shown: bool) {
        self.band = None;
        self.band_pending = None;
        let from = ctx.data_mut(|d| {
            d.remove_temp::<(usize, f32)>(super::column_ui::col_drag_id(tab.id))?;
            d.remove_temp::<Vec<usize>>(super::column_ui::col_drag_from_id(tab.id))
        });
        if let Some(from) = from.filter(|_| shown) {
            tab.columns = from;
        }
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
pub(super) fn rubber_band(ui: &Ui, cx: &mut Ctx, tab: &mut Tab, bg: &egui::Response, view: Rect, scroll_id: egui::Id, content: Vec2, hits: &dyn Fn(usize, Rect) -> bool) {
    let scroll = egui::scroll_area::State::load(ui.ctx(), scroll_id).map_or(Vec2::ZERO, |s| s.offset);
    let to_content = |p: Pos2| (p - view.min + scroll).to_pos2();
    let over_file = std::mem::take(&mut cx.pointer.drag_over_file);
    if !cx.pointer.drag_over_item {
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
    if let Some(p) = cx.pointer.band_pending.take() {
        let base = if cx.mods.ctrl || cx.mods.command { tab.sel.set.clone() } else { HashSet::new() };
        cx.pointer.band = Some(super::Band { origin: to_content(p), base });
    }
    if bg.drag_started_by(PointerButton::Primary) && tab.renaming.is_none() {
        if let Some(p) = bg.interact_pointer_pos() {
            if !cx.active {
                cx.acts.push(Act::ActivatePanel(cx.panel));
            }
            let base = if cx.mods.ctrl || cx.mods.command { tab.sel.set.clone() } else { HashSet::new() };
            cx.pointer.band = Some(super::Band { origin: to_content(p), base });
        }
    }
    let Some(band) = &cx.pointer.band else { return };
    if !ui.input(|i| i.pointer.primary_down()) {
        cx.pointer.band = None;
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
    tab.sel.set = selected;
    if let Some(i) = last {
        // As in Explorer, Shift then goes on from where the band left the
        // cursor.
        tab.move_cursor_and_anchor(i);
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

/// The field renaming an item, in `r` (the item's name). With `r` `None`
/// (the item scrolled out of view) it is kept, unseen: it keeps the focus
/// and the letters typed, a click elsewhere ends it, and a letter typed
/// scrolls the item back into view (as in Explorer). With the item gone
/// from the listing, the rename ends.
pub(super) fn rename_field(ui: &mut Ui, cx: &mut Ctx, tab: &mut Tab, r: Option<Rect>, font: &FontId) {
    if r.is_none() && tab.settled() && tab.renaming.as_ref().is_some_and(|rn| tab.index_of(&rn.path).is_none()) {
        tab.renaming = None;
    }
    let Some(rn) = tab.renaming.as_mut() else { return };
    let id = egui::Id::new(("rename", tab.id));
    let hidden = r.is_none();
    let r = r.unwrap_or_else(|| Rect::from_min_size(ui.max_rect().min, Vec2::new(200.0, font.size + 8.0)));
    if !hidden {
        ui.painter().rect(r, CornerRadius::same(3), cx.pal.bg, Stroke::new(1.0_f32, cx.pal.accent), StrokeKind::Inside);
    }
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(4.0, 1.0))));
    if hidden {
        // Drawn nowhere, and never under the pointer: any press ends it.
        child.set_clip_rect(Rect::NOTHING);
    }
    let resp = child.add(egui::TextEdit::singleline(&mut rn.text).id(id).frame(false).font(font.clone()).desired_width(r.width() - 8.0));
    widgets::edit_menu(&resp, &mut rn.text, true);
    if hidden && resp.has_focus() {
        // egui keeps the IME on only for a field seen: kept on, its window
        // at the top left of the listing.
        widgets::keep_ime(ui.ctx(), ui.layer_id(), r);
    }
    // The focus is given in a frame without an arrow (see
    // `widgets::give_focus`), the listing taking no keys meanwhile (see
    // `handle_keys`).
    let pending = rn.focus.pending();
    // Drawn without the focus, the field took none of the letters typed.
    let unfocused = !resp.has_focus();
    if widgets::give_focus(&resp, &mut rn.focus) {
        let is_dir = tab.rows.iter().find(|row| row.e.path == rn.path).is_some_and(|row| row.e.is_dir);
        let n = if is_dir {
            rn.text.chars().count()
        } else {
            Path::new(&rn.text).file_stem().map(|s| s.to_string_lossy().chars().count()).unwrap_or(0)
        };
        if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
            state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
            state.store(ui.ctx(), id);
        }
    }
    let typed = (hidden && resp.changed()).then(|| rn.path.clone());
    if pending {
        if unfocused {
            widgets::take_typed(&resp, &mut rn.text);
        }
    } else if resp.lost_focus() && !widgets::edit_menu_open(ui.ctx()) {
        let cancel = ui.input(|i| i.key_pressed(egui::Key::Escape));
        let (path, text) = (rn.path.clone(), rn.text.clone());
        tab.renaming = None;
        if !cancel {
            cx.acts.push(Act::Rename(cx.panel, path, text));
        }
    }
    if let Some(i) = typed.and_then(|p| tab.index_of(&p)) {
        tab.set_cursor(i);
        tab.scroll_to_cursor = true;
    }
}
