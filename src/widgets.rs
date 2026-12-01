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

/// The primary button's clicks in the window being drawn, kept for
/// `double_clicked`: the click waiting for a second one (where and when),
/// and where the first click was when this frame's click is the second.
#[derive(Clone, Copy, Default)]
struct Clicks {
    pending: Option<(egui::Pos2, f64)>,
    double_from: Option<egui::Pos2>,
}

/// Notes the releases of the primary button for `double_clicked`.
pub fn note_clicks(ctx: &egui::Context) {
    let (releases, now): (Vec<egui::Pos2>, f64) = ctx.input(|i| {
        let releases = i
            .events
            .iter()
            .filter_map(|e| match e {
                egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed: false, .. } => Some(*pos),
                _ => None,
            })
            .collect();
        (releases, i.time)
    });
    let id = clicks_id(ctx);
    ctx.data_mut(|d| {
        let mut c = d.get_temp::<Clicks>(id).unwrap_or_default();
        c.double_from = None;
        for p in releases {
            (c.pending, c.double_from) = next_click(c.pending, p, now, crate::platform::double_click_time());
        }
        d.insert_temp(id, c);
    });
}

/// After a click at `p` (at `now`): the click left waiting, and where the
/// first click was if this one makes a double click. A double click uses up
/// both clicks, so the next click starts again (quick double clicks each
/// count, as in Windows; egui counts the third and fourth as a triple).
fn next_click(pending: Option<(egui::Pos2, f64)>, p: egui::Pos2, now: f64, limit: f64) -> (Option<(egui::Pos2, f64)>, Option<egui::Pos2>) {
    match pending {
        Some((first, at)) if now - at <= limit => (None, Some(first)),
        _ => (Some((p, now)), None),
    }
}

/// A double click on `resp`, with both clicks on it, within the system's
/// double-click time: the first of two quick clicks may be anywhere (in the
/// sidebar, then on the listing).
pub fn double_clicked(resp: &Response) -> bool {
    resp.clicked() && resp.ctx.data(|d| d.get_temp::<Clicks>(clicks_id(&resp.ctx))).and_then(|c| c.double_from).is_some_and(|p| resp.rect.contains(p))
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
    use super::next_click;
    use egui::Pos2;

    #[test]
    fn quick_double_clicks_each_count() {
        let p = Pos2::new(10.0, 10.0);
        let mut pending = None;
        let mut doubles = Vec::new();
        for (n, t) in [0.0, 0.1, 0.2, 0.3, 0.4, 0.5].into_iter().enumerate() {
            let (next, double) = next_click(pending, p, t, 0.5);
            pending = next;
            if double.is_some() {
                doubles.push(n);
            }
        }
        assert_eq!(doubles, vec![1, 3, 5], "each second click makes a double click");
        let (pending, double) = next_click(Some((p, 0.0)), p, 0.6, 0.5);
        assert!(double.is_none(), "too late for a double click");
        assert_eq!(pending, Some((p, 0.6)), "it waits for a second click");
    }
}
