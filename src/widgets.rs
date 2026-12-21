//! Small custom-painted widgets shared by the UI.

use crate::theme::{icon_font, Palette};
use egui::text::LayoutJob;
use egui::{Align2, Color32, CornerRadius, FontId, Rect, Response, Sense, Stroke, StrokeKind, TextFormat, Ui, Vec2};

static ROUND: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// The "Round Corners" option, read by widgets that are not handed it.
pub fn set_round(on: bool) {
    ROUND.store(on, std::sync::atomic::Ordering::Relaxed);
}

pub fn is_round() -> bool {
    ROUND.load(std::sync::atomic::Ordering::Relaxed)
}

/// The primary button's presses in the window being drawn, kept for
/// `double_clicked`: the press waiting for a second one (where and when),
/// and where the first press was when the latest press made a double click
/// (kept until the next press: the click ends on a later release).
#[derive(Clone, Copy, Default)]
struct Clicks {
    pending: Option<(egui::Pos2, f64)>,
    double_from: Option<egui::Pos2>,
}

/// Notes the presses of the mouse buttons for `double_clicked`. As in
/// Windows, a double click is told by the presses: the second within the
/// system's double-click time of the first and within its double-click area
/// around it; a press of another button starts again.
pub fn note_clicks(ctx: &egui::Context) {
    let (presses, now, ppp): (Vec<(egui::Pos2, bool)>, f64, f32) = ctx.input(|i| {
        let presses = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PointerButton { pos, button, pressed: true, .. } => Some((*pos, *button == egui::PointerButton::Primary)),
                _ => None,
            })
            .collect();
        (presses, i.time, i.pixels_per_point)
    });
    if presses.is_empty() {
        return;
    }
    let (w, h) = crate::platform::double_click_size();
    let slop = Vec2::new(w / 2.0 / ppp, h / 2.0 / ppp);
    let limit = crate::platform::double_click_time();
    let id = clicks_id(ctx);
    ctx.data_mut(|d| {
        let mut c = d.get_temp::<Clicks>(id).unwrap_or_default();
        for (p, primary) in presses {
            (c.pending, c.double_from) = if primary { next_press(c.pending, p, now, limit, slop) } else { (None, None) };
        }
        d.insert_temp(id, c);
    });
}

/// After a press at `p` (at `now`): the press left waiting, and where the
/// first press was if this one makes a double click. A double click uses up
/// both presses, so the next press starts again (quick double clicks each
/// count, as in Windows; egui counts the third and fourth as a triple).
fn next_press(pending: Option<(egui::Pos2, f64)>, p: egui::Pos2, now: f64, limit: f64, slop: Vec2) -> (Option<(egui::Pos2, f64)>, Option<egui::Pos2>) {
    match pending {
        Some((first, at)) if now - at < limit && (p.x - first.x).abs() <= slop.x && (p.y - first.y).abs() <= slop.y => (None, Some(first)),
        _ => (Some((p, now)), None),
    }
}

/// A double click on `resp`, ending with this release: its second press
/// made a double click (see `note_clicks`) with the first on `resp` too.
pub fn double_clicked(resp: &Response) -> bool {
    resp.clicked()
        && resp.ctx.input(|i| i.pointer.primary_released())
        && resp.ctx.data(|d| d.get_temp::<Clicks>(clicks_id(&resp.ctx))).and_then(|c| c.double_from).is_some_and(|p| resp.rect.contains(p))
}

fn clicks_id(ctx: &egui::Context) -> egui::Id {
    egui::Id::new("primary_releases").with(ctx.viewport_id())
}

/// Corner radius `r` when corners are rounded, square otherwise.
pub fn rr(r: u8) -> CornerRadius {
    radius(true, r)
}

pub fn radius(round: bool, r: u8) -> CornerRadius {
    if round && is_round() {
        CornerRadius::same(r)
    } else {
        CornerRadius::ZERO
    }
}

pub fn paint_glyph(ui: &Ui, center: egui::Pos2, g: char, size: f32, color: Color32) {
    use crate::theme::glyph;
    if g == glyph::SHIFT_LEFT || g == glyph::SHIFT_RIGHT || g == glyph::FIT_WIDTH {
        let s = Stroke::new(1.2_f32, color);
        let h = size * 0.32;
        let pr = ui.painter();
        match g {
            glyph::FIT_WIDTH => {
                let w = size * 0.5;
                pr.vline(center.x - w, (center.y - h)..=(center.y + h), s);
                pr.vline(center.x + w, (center.y - h)..=(center.y + h), s);
                pr.hline((center.x - w + 2.0)..=(center.x + w - 2.0), center.y, s);
                for dir in [-1.0_f32, 1.0] {
                    let tip = egui::Pos2::new(center.x + dir * (w - 2.0), center.y);
                    pr.line_segment([tip, tip + Vec2::new(-dir * h * 0.7, -h * 0.7)], s);
                    pr.line_segment([tip, tip + Vec2::new(-dir * h * 0.7, h * 0.7)], s);
                }
            }
            _ => {
                let dir = if g == glyph::SHIFT_LEFT { -1.0_f32 } else { 1.0 };
                for k in [-1.0_f32, 1.0] {
                    let tip = egui::Pos2::new(center.x + k * size * 0.17 + dir * h * 0.5, center.y);
                    pr.line_segment([tip, tip + Vec2::new(-dir * h, -h)], s);
                    pr.line_segment([tip, tip + Vec2::new(-dir * h, h)], s);
                }
            }
        }
        return;
    }
    // Drawn glyphs that the icon font lacks.
    if g == glyph::SPLIT_V || g == glyph::SPLIT_H || g == glyph::NEW_TAB {
        let r = Rect::from_center_size(center, Vec2::new(size * 0.95, size * 0.8));
        let s = Stroke::new(1.0_f32, color);
        ui.painter().rect_stroke(r, rr(2), s, StrokeKind::Inside);
        match g {
            glyph::SPLIT_V => {
                ui.painter().vline(r.center().x, r.y_range(), s);
            }
            glyph::SPLIT_H => {
                ui.painter().hline(r.x_range(), r.center().y, s);
            }
            _ => {
                ui.painter().hline(r.x_range(), r.top() + size * 0.25, s);
                let c = r.center() + Vec2::new(0.0, size * 0.1);
                ui.painter().hline((c.x - size * 0.18)..=(c.x + size * 0.18), c.y, s);
                ui.painter().vline(c.x, (c.y - size * 0.18)..=(c.y + size * 0.18), s);
            }
        }
        return;
    }
    ui.painter()
        .text(center, Align2::CENTER_CENTER, g, icon_font(size), color);
}

/// Radio button of dropdown choices.
pub fn paint_radio(ui: &Ui, p: &Palette, center: egui::Pos2, on: bool, highlighted: bool) {
    let ring = if highlighted { Color32::WHITE } else { p.text_dim };
    if is_round() {
        ui.painter().circle_stroke(center, 7.0, Stroke::new(1.0_f32, ring));
        if on {
            ui.painter().circle_filled(center, 3.5, ring);
        }
    } else {
        let r = Rect::from_center_size(center, Vec2::splat(14.0));
        ui.painter().rect_stroke(r, CornerRadius::ZERO, Stroke::new(1.0_f32, ring), StrokeKind::Inside);
        if on {
            ui.painter().rect_filled(r.shrink(4.0), CornerRadius::ZERO, ring);
        }
    }
}

/// Square icon button. `on` draws it in the pressed / accent state.
pub fn icon_button(ui: &mut Ui, p: &Palette, g: char, side: f32, enabled: bool, on: bool, round: bool) -> Response {
    let (rect, resp) = ui.allocate_exact_size(Vec2::splat(side), if enabled { Sense::click() } else { Sense::hover() });
    paint_icon_button(ui, p, rect, &resp, g, enabled, on, round);
    resp
}

#[allow(clippy::too_many_arguments)]
pub fn paint_icon_button(ui: &Ui, p: &Palette, rect: Rect, resp: &Response, g: char, enabled: bool, on: bool, round: bool) {
    if on {
        ui.painter().rect_filled(rect.shrink(2.0), radius(round, 4), p.accent.gamma_multiply(0.55));
    } else if enabled && resp.hovered() {
        ui.painter().rect_filled(rect.shrink(2.0), radius(round, 4), p.hover);
    }
    let color = if !enabled {
        p.icon_disabled
    } else if on {
        p.text
    } else {
        p.text
    };
    paint_glyph(ui, rect.center(), g, (rect.height() * 0.46).clamp(10.0, 18.0), color);
}

/// iOS-style switch, read-only (the caller toggles the value on click).
pub fn paint_switch(ui: &Ui, p: &Palette, rect: Rect, on: bool) {
    let r = rect.height() / 2.0;
    let fill = if on { p.accent } else { p.control };
    ui.painter().rect_filled(rect, rr(r as u8), fill);
    let knob_x = if on { rect.right() - r } else { rect.left() + r };
    let c = egui::pos2(knob_x, rect.center().y);
    let knob = if on { Color32::from_gray(235) } else { p.text_dim };
    if is_round() {
        ui.painter().circle_filled(c, r - 3.0, knob);
    } else {
        ui.painter().rect_filled(Rect::from_center_size(c, Vec2::splat((r - 3.0) * 2.0)), CornerRadius::ZERO, knob);
    }
    let g = if on { crate::theme::glyph::ACCEPT } else { crate::theme::glyph::CLOSE };
    paint_glyph(ui, c, g, r * 0.9, if on { p.accent } else { p.control });
}

/// Rounded key label such as "Ctrl+T".
pub fn chip(ui: &Ui, p: &Palette, right: f32, cy: f32, text: &str, font: FontId) -> f32 {
    let galley = ui.painter().layout_no_wrap(text.to_string(), font, p.text_dim);
    let w = galley.size().x + 12.0;
    let rect = Rect::from_center_size(egui::pos2(right - w / 2.0, cy), Vec2::new(w, galley.size().y + 6.0));
    ui.painter().rect(rect, rr(4), p.chrome, Stroke::new(1.0_f32, p.border), StrokeKind::Inside);
    ui.painter().galley(rect.center() - galley.size() / 2.0, galley, p.text_dim);
    w
}

/// Text with highlighted character ranges.
pub fn highlighted(text: &str, ranges: &[(usize, usize)], font: FontId, color: Color32, hl: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    if ranges.is_empty() {
        job.append(text, 0.0, TextFormat::simple(font, color));
        return job;
    }
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let byte_at = |ci: usize| chars.get(ci).map(|c| c.0).unwrap_or(text.len());
    let mut pos = 0usize;
    for &(s, e) in ranges {
        let (bs, be) = (byte_at(s), byte_at(e));
        if bs > pos {
            job.append(&text[pos..bs], 0.0, TextFormat::simple(font.clone(), color));
        }
        if be > bs {
            job.append(&text[bs..be], 0.0, TextFormat::simple(font.clone(), hl));
        }
        pos = be;
    }
    if pos < text.len() {
        job.append(&text[pos..], 0.0, TextFormat::simple(font, color));
    }
    job
}

/// Draws a galley clipped to `max_w`, ending with "…" when it does not fit.
pub fn paint_truncated(ui: &Ui, rect: Rect, job: LayoutJob, align_right: bool) {
    let mut job = job;
    job.wrap = egui::text::TextWrapping::truncate_at_width(rect.width().max(1.0));
    let galley = ui.painter().layout_job(job);
    let y = rect.center().y - galley.size().y / 2.0;
    let x = if align_right {
        rect.right() - galley.size().x
    } else {
        rect.left()
    };
    ui.painter().with_clip_rect(rect).galley(egui::pos2(x, y), galley, Color32::WHITE);
}

pub fn simple_job(text: &str, font: FontId, color: Color32) -> LayoutJob {
    LayoutJob::simple_singleline(text.to_string(), font, color)
}

/// Three vertical dots ("more" menu).
pub fn paint_more(ui: &Ui, center: egui::Pos2, color: Color32) {
    for dy in [-5.0, 0.0, 5.0] {
        ui.painter().circle_filled(center + Vec2::new(0.0, dy), 1.5, color);
    }
}

const EDIT_MENU_PASS: &str = "edit_menu_pass";

/// Whether an arrow key was pressed in this frame.
pub fn arrow_pressed(ctx: &egui::Context) -> bool {
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp};
    ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Key { key: ArrowUp | ArrowDown | ArrowLeft | ArrowRight, pressed: true, .. })))
}

/// The focus of a field renaming an item (see `give_focus`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FieldFocus {
    /// Given.
    Held,
    /// To be given, the name chosen (the field just shown).
    Give,
    /// To be given again, the text and its cursor kept.
    Again,
}

impl FieldFocus {
    /// Whether the focus is still to be given (the field taking the keys).
    pub fn pending(self) -> bool {
        self != FieldFocus::Held
    }
}

/// Keeps the IME on for a field in `rect` of `layer` this frame, its window
/// at the field's left: egui keeps it on only for a field with the focus,
/// and seen.
pub fn keep_ime(ctx: &egui::Context, layer: egui::LayerId, rect: Rect) {
    let to_global = ctx.layer_transform_to_global(layer).unwrap_or_default();
    let cursor = Rect::from_min_size(rect.left_top(), Vec2::new(1.0, rect.height()));
    ctx.output_mut(|o| o.ime = Some(egui::output::IMEOutput { rect: to_global * rect, cursor_rect: to_global * cursor }));
}

/// In the input of the window `ctx` draws, before its fields see it: what
/// the IME showed being converted is cleared as the conversion is cancelled
/// (Escape, or its letters all deleted; #646). winit tells that as letters
/// converted of none and no cursor, which egui-winit takes for the IME
/// turned off (`ImeEvent::Disabled`) and tells nothing more of: the field
/// kept the letters shown, as if typed. Called once a frame, first.
pub fn clear_cancelled_conversion(ctx: &egui::Context) {
    let id = egui::Id::new(("conversion shown", ctx.viewport_id()));
    let mut shown = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ctx.input_mut(|i| cleared_if_cancelled(&mut i.events, &mut shown));
    ctx.data_mut(|d| d.insert_temp(id, shown));
}

/// `events` with letters converted of none told before the IME is turned
/// off while letters are `shown` being converted (as egui-winit tells a
/// conversion cancelled), unless the letters are committed (as it tells a
/// conversion committed: turned off, then the letters committed). `shown`
/// is kept from one frame's events to the next.
fn cleared_if_cancelled(events: &mut Vec<egui::Event>, shown: &mut bool) {
    use egui::{Event, ImeEvent};
    let mut i = 0;
    while i < events.len() {
        match &events[i] {
            Event::Ime(ImeEvent::Preedit(text)) => *shown = !text.is_empty(),
            Event::Ime(ImeEvent::Commit(_)) => *shown = false,
            Event::Ime(ImeEvent::Disabled) if *shown => {
                *shown = false;
                let committed = matches!(events.get(i + 1), Some(Event::Ime(ImeEvent::Commit(text))) if !text.is_empty());
                if !committed {
                    events.insert(i, Event::Ime(ImeEvent::Preedit(String::new())));
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
}

/// Gives the focus to the field of `resp` while `focus` says so, in a frame
/// without an arrow (an arrow pressed as the field is shown is dropped).
/// egui moves the focus with an arrow (to a widget beside the field) in the
/// frame it is given and in the next, before the field keeps the arrows to
/// itself: an arrow in the next frame has it given again. Returns whether it
/// was given for the first time, or letters came with the arrow before it
/// was (the caller chooses the name, then `take_typed`).
pub fn give_focus(resp: &egui::Response, focus: &mut FieldFocus) -> bool {
    let ctx = &resp.ctx;
    let given = resp.id.with("focus_given");
    // Each window counts its own passes.
    let pass = (ctx.viewport_id(), ctx.cumulative_pass_nr());
    if *focus != FieldFocus::Held {
        // The IME on from the frame the field is shown, not only once it
        // has the focus (a frame or a key later): a letter typed meanwhile
        // goes through it, as in Explorer (#357).
        keep_ime(ctx, resp.layer_id, resp.rect);
    }
    if *focus == FieldFocus::Held {
        if arrow_pressed(ctx) && resp.has_focus() && ctx.data(|d| d.get_temp::<(egui::ViewportId, u64)>(given)) == Some((pass.0, pass.1.wrapping_sub(1))) {
            *focus = FieldFocus::Again;
        }
        return false;
    }
    if arrow_pressed(ctx) {
        // The letters typed with it replace the name chosen (`take_typed`),
        // kept when the focus is given.
        if *focus == FieldFocus::Give && ctx.input(|i| i.events.iter().any(|e| matches!(e, egui::Event::Text(_)))) {
            *focus = FieldFocus::Again;
            return true;
        }
        return false;
    }
    let first = *focus == FieldFocus::Give;
    *focus = FieldFocus::Held;
    resp.request_focus();
    ctx.data_mut(|d| d.insert_temp(given, pass));
    first
}

/// Puts the letters typed in this frame into the field of `resp` (`text`,
/// its text) at its cursor, in place of what is chosen, for a field drawn
/// before it had the focus (it took none of them). Returns whether any came.
pub fn take_typed(resp: &egui::Response, text: &mut String) -> bool {
    use egui::text::{CCursor, CCursorRange};
    let ctx = &resp.ctx;
    let typed: String = ctx.input_mut(|i| {
        let mut typed = String::new();
        i.events.retain(|e| match e {
            egui::Event::Text(t) => {
                typed.push_str(t);
                false
            }
            _ => true,
        });
        typed
    });
    let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
    if typed.is_empty() {
        return false;
    }
    let mut state = egui::TextEdit::load_state(ctx, resp.id).unwrap_or_default();
    let n = text.chars().count();
    let (a, b) = state.cursor.char_range().map_or((n, n), |r| {
        let (p, s) = (r.primary.index.min(n), r.secondary.index.min(n));
        (p.min(s), p.max(s))
    });
    let byte = |k: usize| text.char_indices().nth(k).map_or(text.len(), |(at, _)| at);
    let (start, end) = (byte(a), byte(b));
    text.replace_range(start..end, &typed);
    state.cursor.set_char_range(Some(CCursorRange::one(CCursor::new(a + typed.chars().count()))));
    state.store(ctx, resp.id);
    true
}

/// Whether the menu of a text field was open in this frame (an item may have
/// closed it already): a press in it is not one outside the field.
pub fn edit_menu_open(ctx: &egui::Context) -> bool {
    ctx.is_context_menu_open() || ctx.data(|d| d.get_temp::<u64>(egui::Id::new(EDIT_MENU_PASS))) == Some(ctx.cumulative_pass_nr())
}

/// The menu of a text field on a right click (as Explorer's): undo, cut,
/// copy, paste, delete and select all, on `text`, the field's text, and its
/// selection. `resp` is the field's response; `single_line` pastes the
/// clipboard's text on one line. Returns whether the text changed. While the
/// menu is open the field loses its focus to the menu, and gets it back
/// after an item.
pub fn edit_menu(resp: &Response, text: &mut String, single_line: bool) -> bool {
    use egui::text::{CCursor, CCursorRange};
    use egui::text_edit::TextEditState;
    let (ctx, id) = (resp.ctx.clone(), resp.id);
    let before = text.clone();
    if ctx.is_context_menu_open() {
        // Not inside `data_mut`: the context is locked there.
        let pass = ctx.cumulative_pass_nr();
        ctx.data_mut(|d| d.insert_temp(egui::Id::new(EDIT_MENU_PASS), pass));
    }
    // The field moves its cursor on a right click too: the selection from
    // before it is kept (Explorer's menu works on it).
    let kept = id.with("edit_menu_selection");
    let right = resp.hovered() && ctx.input(|i| i.pointer.secondary_pressed() || i.pointer.secondary_down() || i.pointer.secondary_released());
    if let Some(mut state) = TextEditState::load(&ctx, id) {
        if right {
            if let Some(r) = ctx.data(|d| d.get_temp::<CCursorRange>(kept)) {
                state.cursor.set_char_range(Some(r));
                state.store(&ctx, id);
            }
        } else if !resp.context_menu_opened() {
            if let Some(r) = state.cursor.char_range() {
                ctx.data_mut(|d| d.insert_temp(kept, r));
            }
        }
    }
    resp.context_menu(|ui| {
        let mut state = TextEditState::load(&ctx, id).unwrap_or_default();
        let range = state.cursor.char_range().unwrap_or(CCursorRange::one(CCursor::new(text.chars().count())));
        let (a, b) = (range.primary.index.min(range.secondary.index), range.primary.index.max(range.secondary.index));
        let byte = |i: usize| text.char_indices().nth(i).map_or(text.len(), |(at, _)| at);
        let (from, to) = (byte(a), byte(b));
        let selected = a != b;
        let mut undoer = state.undoer();
        let can_undo = undoer.has_undo(&(range, text.clone()));
        let item = |ui: &mut Ui, key: &str, keys: &str, on: bool| ui.add_enabled(on, egui::Button::new(crate::i18n::tr(key)).shortcut_text(keys)).clicked();
        let mut cursor: Option<CCursorRange> = None;
        if item(ui, "edit.undo", "Ctrl+Z", can_undo) {
            if let Some((r, t)) = undoer.undo(&(range, text.clone())).cloned() {
                *text = t;
                cursor = Some(r);
                state.set_undoer(undoer);
            }
        }
        ui.separator();
        if item(ui, "edit.cut", "Ctrl+X", selected) {
            ctx.copy_text(text[from..to].to_string());
            text.replace_range(from..to, "");
            cursor = Some(CCursorRange::one(CCursor::new(a)));
        }
        if item(ui, "edit.copy", "Ctrl+C", selected) {
            ctx.copy_text(text[from..to].to_string());
            cursor = Some(range);
        }
        let clip = crate::platform::clipboard_get_text().map(|t| if single_line { t.replace(['\r', '\n'], "") } else { t });
        if item(ui, "edit.paste", "Ctrl+V", clip.as_ref().is_some_and(|t| !t.is_empty())) {
            if let Some(t) = clip {
                text.replace_range(from..to, &t);
                cursor = Some(CCursorRange::one(CCursor::new(a + t.chars().count())));
            }
        }
        if item(ui, "edit.delete", "Del", selected) {
            text.replace_range(from..to, "");
            cursor = Some(CCursorRange::one(CCursor::new(a)));
        }
        ui.separator();
        if item(ui, "edit.select_all", "Ctrl+A", !text.is_empty()) {
            cursor = Some(CCursorRange::two(CCursor::new(0), CCursor::new(text.chars().count())));
        }
        if let Some(r) = cursor {
            state.cursor.set_char_range(Some(r));
            state.store(&ctx, id);
            ctx.memory_mut(|m| m.request_focus(id));
            ui.close_menu();
        }
    });
    *text != before
}

/// Checkbox square used for selection boxes.
pub fn paint_check(ui: &Ui, p: &Palette, rect: Rect, checked: bool) {
    if checked {
        ui.painter().rect_filled(rect, rr(3), p.accent);
        paint_glyph(ui, rect.center(), crate::theme::glyph::ACCEPT, rect.height() * 0.75, Color32::WHITE);
    } else {
        ui.painter().rect_stroke(rect, rr(3), Stroke::new(1.0_f32, p.text_dim), StrokeKind::Inside);
    }
}

#[cfg(test)]
mod tests {
    use super::next_press;
    use egui::{Pos2, Vec2};

    const SLOP: Vec2 = Vec2::new(2.0, 2.0);

    /// A conversion cancelled is cleared, one committed is not (#646): as
    /// egui-winit tells them on Windows.
    #[test]
    fn a_conversion_cancelled_is_cleared() {
        use super::cleared_if_cancelled;
        use egui::{Event, ImeEvent};
        let ime = |e: ImeEvent| Event::Ime(e);
        let pre = |t: &str| ime(ImeEvent::Preedit(t.into()));
        let mut shown = false;
        let mut typed = vec![ime(ImeEvent::Enabled), pre("か")];
        cleared_if_cancelled(&mut typed, &mut shown);
        assert_eq!(typed, vec![ime(ImeEvent::Enabled), pre("か")]);
        assert!(shown, "kept for the next frame");
        let mut cancelled = vec![ime(ImeEvent::Disabled), ime(ImeEvent::Disabled)];
        cleared_if_cancelled(&mut cancelled, &mut shown);
        assert_eq!(cancelled, vec![pre(""), ime(ImeEvent::Disabled), ime(ImeEvent::Disabled)]);
        assert!(!shown);
        let mut shown = true;
        let committed = vec![ime(ImeEvent::Disabled), ime(ImeEvent::Commit("漢字".into())), ime(ImeEvent::Disabled)];
        let mut events = committed.clone();
        cleared_if_cancelled(&mut events, &mut shown);
        assert_eq!(events, committed, "committed, not cleared");
        assert!(!shown);
        let mut shown = true;
        let mut none = vec![ime(ImeEvent::Disabled), ime(ImeEvent::Commit(String::new())), ime(ImeEvent::Disabled)];
        cleared_if_cancelled(&mut none, &mut shown);
        assert_eq!(none[0], pre(""), "nothing committed: cleared");
        let mut shown = false;
        let mut off = vec![ime(ImeEvent::Disabled)];
        cleared_if_cancelled(&mut off, &mut shown);
        assert_eq!(off, vec![ime(ImeEvent::Disabled)], "nothing shown: as it was");
        let mut shown = true;
        let mut emptied = vec![pre(""), ime(ImeEvent::Disabled)];
        cleared_if_cancelled(&mut emptied, &mut shown);
        assert_eq!(emptied, vec![pre(""), ime(ImeEvent::Disabled)], "cleared by the IME itself");
    }

    #[test]
    fn quick_double_clicks_each_count() {
        let p = Pos2::new(10.0, 10.0);
        let mut pending = None;
        let mut doubles = Vec::new();
        for (n, t) in [0.0, 0.1, 0.2, 0.3, 0.4, 0.45].into_iter().enumerate() {
            let (next, double) = next_press(pending, p, t, 0.5, SLOP);
            pending = next;
            if double.is_some() {
                doubles.push(n);
            }
        }
        assert_eq!(doubles, vec![1, 3, 5], "each second press makes a double click");
        let (pending, double) = next_press(Some((p, 0.0)), p, 0.5, 0.5, SLOP);
        assert!(double.is_none(), "too late for a double click");
        assert_eq!(pending, Some((p, 0.5)), "it waits for a second press");
    }

    #[test]
    fn the_second_press_must_be_near_the_first() {
        let p = Pos2::new(10.0, 10.0);
        let (_, double) = next_press(Some((p, 0.0)), Pos2::new(12.0, 8.0), 0.1, 0.5, SLOP);
        assert_eq!(double, Some(p), "within the area");
        let (pending, double) = next_press(Some((p, 0.0)), Pos2::new(13.0, 10.0), 0.1, 0.5, SLOP);
        assert!(double.is_none(), "too far for a double click");
        assert_eq!(pending, Some((Pos2::new(13.0, 10.0), 0.1)), "it starts again from there");
    }
}
