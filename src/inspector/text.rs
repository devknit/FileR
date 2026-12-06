use super::*;

impl Inspector {
    pub(super) fn text_body(&mut self, bui: &mut Ui, f: &mut View, lines: &[String], encoding: &str, truncated: &bool, wrapped: &std::sync::Mutex<Wrapped>) {
        let (p, body, font_px, step, sel_fill, focused) = (f.p, f.body, f.font_px, f.step, f.sel_fill, f.focused);
        let (pressed, down, pointer, shift, now) = (f.pressed, f.down, f.pointer, f.shift, f.now);
        let mono = f.mono.clone();
        let navs = std::mem::take(&mut f.navs);
        let delta = f.delta;
        let scroll_by_keys = |ui: &Ui| scroll_with(ui, delta);
        let status = &mut f.status;
        let q = self.filter.to_lowercase();
        let shown: Vec<(usize, &String)> = lines.iter().enumerate().filter(|(_, l)| line_shown(l, &q)).collect();
        let gutter = if self.line_numbers {
            let digits = lines.len().max(1).to_string().len() as f32;
            digits * font_px * 0.62 + 22.0
        } else {
            10.0
        };
        let row_h = font_px + 4.0;
        let wrap = self.wrap;
        let ln = self.line_numbers;
        let nums: Vec<usize> = shown.iter().map(|(n, _)| *n).collect();
        if !nums.is_empty() && !navs.is_empty() {
            let wrap_w = if self.wrap_w > 0.0 { self.wrap_w } else { (body.width() - gutter).max(20.0) };
            let layout = |n: usize| -> Arc<egui::Galley> {
                if wrap {
                    bui.painter().layout(lines[n].clone(), mono.clone(), p.text, wrap_w)
                } else {
                    bui.painter().layout_no_wrap(lines[n].clone(), mono.clone(), p.text)
                }
            };
            let page_rows = ((body.height() / (row_h + bui.spacing().item_spacing.y)).floor() as usize).saturating_sub(1).max(1);
            for &(n, shift, ctrl) in &navs {
                let (anchor, caret) = match self.text_sel {
                    Some(s) => s,
                    None => {
                        let line = nums[nums.partition_point(|&m| m < self.first_drawn).min(nums.len() - 1)];
                        let start = TextPos { line, ch: 0 };
                        self.text_sel = Some((start, start));
                        self.caret_scroll = true;
                        if !(ctrl && matches!(n, Nav::Home | Nav::End)) {
                            continue;
                        }
                        (start, start)
                    }
                };
                let (lo, hi) = if anchor <= caret { (anchor, caret) } else { (caret, anchor) };
                let to = if !shift && !ctrl && lo != hi && matches!(n, Nav::Left | Nav::Right) {
                    self.want_x = None;
                    if n == Nav::Left {
                        lo
                    } else {
                        hi
                    }
                } else {
                    caret_moved(caret, n, ctrl, page_rows, lines, &nums, &layout, &mut self.want_x)
                };
                self.text_sel = Some((if shift { anchor } else { to }, to));
                self.caret_scroll = true;
            }
            self.caret_time = now;
        }
        // Under the rows and the scroll bars (added after it): a press
        // or a drag on the text chooses it.
        let sel_resp = bui.interact(body, bui.id().with("insp_text_sel"), Sense::click_and_drag());
        let sel = self.text_sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) }).filter(|(a, b)| a != b);
        let caret = self.caret();
        let caret_on = caret.is_some() && caret_shown(bui, focused, self.caret_time);
        let scroll_caret = if std::mem::take(&mut self.caret_scroll) { caret } else { None };
        let line_end_w = font_px * 0.4;
        // The lines drawn: the line, its text, where the text is and the
        // row it is in.
        let mut drawn: Vec<(usize, Arc<egui::Galley>, Pos2, Rect)> = Vec::new();
        let mut draw_line = |ui: &Ui, n: usize, galley: Arc<egui::Galley>, r: Rect| {
            if ln {
                ui.painter().text(Pos2::new(r.left() + gutter - 10.0, r.top() + row_h / 2.0), Align2::RIGHT_CENTER, (n + 1).to_string(), mono.clone(), p.text_dim);
            }
            let at = text_origin(&galley, r, gutter, row_h);
            if let Some((a, b)) = sel {
                paint_text_selection(ui.painter(), &galley, at, n, a, b, sel_fill, line_end_w);
            }
            ui.painter().galley(at, galley.clone(), p.text);
            if let Some(c) = caret.filter(|c| caret_on && c.line == n) {
                ui.painter().rect_filled(caret_rect(&galley, at, c.ch), 0.0, p.text);
            }
            drawn.push((n, galley, at, r));
        };
        let to_caret = |ui: &Ui, cr: Rect, line: Rect| {
            let margin = step * 2.0;
            let left = if cr.left() - line.left() < gutter + margin * 2.0 { line.left() } else { cr.left() - margin };
            let target = Rect::from_x_y_ranges(left..=cr.right() + margin, line.y_range()).expand2(Vec2::new(0.0, bar_room(ui)));
            ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
        };
        if wrap {
            let mut wrapped = wrapped.lock().unwrap_or_else(|e| e.into_inner());
            egui::ScrollArea::vertical().id_salt("insp_text").auto_shrink([false, false]).drag_to_scroll(false).show(bui, |ui| {
                let w = (ui.available_width() - gutter).max(20.0);
                self.wrap_w = w;
                let key = ([w, font_px, ui.ctx().pixels_per_point()], crate::i18n::current());
                if wrapped.key.as_ref() != Some(&key) || wrapped.heights.len() != lines.len() {
                    wrapped.key = Some(key);
                    wrapped.heights = vec![None; lines.len()];
                }
                let layout = |ui: &Ui, n: usize| ui.painter().layout(lines[n].clone(), mono.clone(), p.text, w);
                // Where each line shown starts (from the top of the text),
                // and where the text ends: the lines are laid out only to
                // know their heights, once, then only those in view.
                let spacing = ui.spacing().item_spacing.y;
                let mut tops = Vec::with_capacity(shown.len() + 1);
                let mut y = 0.0;
                for (n, _) in &shown {
                    tops.push(y);
                    let h = *wrapped.heights[*n].get_or_insert_with(|| layout(ui, *n).size().y.max(row_h));
                    y += h + spacing;
                }
                tops.push(y);
                let height = |k: usize| tops[k + 1] - tops[k] - spacing;
                let origin = ui.cursor().min;
                let view = ui.clip_rect();
                let first = tops[1..].partition_point(|&t| origin.y + t - spacing < view.top());
                let end = tops[..shown.len()].partition_point(|&t| origin.y + t <= view.bottom()).max(first);
                let row_w = gutter + w;
                if let Some(c) = scroll_caret {
                    let k = nums.partition_point(|&m| m < c.line);
                    if nums.get(k) == Some(&c.line) {
                        let r = Rect::from_min_size(Pos2::new(origin.x, origin.y + tops[k]), Vec2::new(row_w, height(k)));
                        let galley = layout(ui, c.line);
                        let cr = caret_rect(&galley, text_origin(&galley, r, gutter, row_h), c.ch);
                        to_caret(ui, cr, cr);
                    }
                }
                // The room of the lines above and below those in view (the
                // spacing after it given by the next).
                if first > 0 {
                    ui.allocate_exact_size(Vec2::new(row_w, tops[first] - spacing), Sense::hover());
                }
                for (k, (n, _)) in shown.iter().enumerate().take(end).skip(first) {
                    let galley = layout(ui, *n);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(row_w, height(k)), Sense::hover());
                    draw_line(ui, *n, galley, r);
                }
                if end < shown.len() {
                    ui.allocate_exact_size(Vec2::new(row_w, tops[shown.len()] - tops[end] - spacing), Sense::hover());
                }
                scroll_by_keys(ui);
            });
        } else {
            // A row more than the lines, empty, so the last line can
            // come out from under the scroll bar.
            egui::ScrollArea::both().id_salt("insp_text").auto_shrink([false, false]).drag_to_scroll(false).show_rows(bui, row_h, shown.len() + 1, |ui, range| {
                // The caret's row, drawn or not: rows are as high as
                // `row_h` and the spacing.
                if let Some(c) = scroll_caret {
                    let k = nums.partition_point(|&m| m < c.line);
                    if nums.get(k) == Some(&c.line) {
                        let y = ui.max_rect().top() + (k as f32 - range.start as f32) * (row_h + ui.spacing().item_spacing.y);
                        let r = Rect::from_min_size(Pos2::new(ui.max_rect().left(), y), Vec2::new(gutter, row_h));
                        let galley = ui.painter().layout_no_wrap(lines[c.line].clone(), mono.clone(), p.text);
                        to_caret(ui, caret_rect(&galley, text_origin(&galley, r, gutter, row_h), c.ch), r);
                    }
                }
                for (n, l) in &shown[range.start.min(shown.len())..range.end.min(shown.len())] {
                    let galley = ui.painter().layout_no_wrap(l.to_string(), mono.clone(), p.text);
                    let (r, _) = ui.allocate_exact_size(Vec2::new(gutter + galley.size().x + 20.0, row_h), Sense::hover());
                    draw_line(ui, *n, galley, r);
                }
                scroll_by_keys(ui);
            });
        }
        if let Some(d) = drawn.iter().find(|d| d.3.bottom() > body.top() + 1.0) {
            self.first_drawn = d.0;
        }
        // Where a point falls in the text: above the lines drawn, the
        // start of the first; below them, the end of the last.
        let hit = |pos: Pos2| -> Option<TextPos> {
            let first = drawn.first()?;
            let last = drawn.last()?;
            if pos.y < first.3.top() {
                return Some(TextPos { line: first.0, ch: 0 });
            }
            if pos.y >= last.3.bottom() {
                return Some(TextPos { line: last.0, ch: last.1.text().chars().count() });
            }
            let (n, galley, at, _) = drawn.iter().find(|d| pos.y < d.3.bottom() + 2.0)?;
            Some(TextPos { line: *n, ch: galley.cursor_from_pos(pos - *at).ccursor.index })
        };
        if let Some(pos) = pointer {
            if pressed && sel_resp.hovered() {
                if let Some(t) = hit(pos) {
                    self.text_sel = Some(match self.text_sel {
                        Some((a, _)) if shift => (a, t),
                        _ => (t, t),
                    });
                    self.drag = Some(Drag::Cells);
                    self.want_x = None;
                    self.caret_time = now;
                }
            } else if self.drag.is_some() && down {
                if let (Some(t), Some(s)) = (hit(pos), self.text_sel.as_mut()) {
                    s.1 = t;
                }
                self.drag_scroll = drag_past(body, pos, step, !wrap);
                bui.ctx().request_repaint();
            }
            if sel_resp.double_clicked() {
                if let Some(t) = hit(pos) {
                    let (from, to) = word_at(&lines[t.line], t.ch);
                    self.text_sel = Some((TextPos { line: t.line, ch: from }, TextPos { line: t.line, ch: to }));
                    self.drag = None;
                }
            }
        }
        status.push(encoding.to_string());
        status.push(trf("inspector.lines", &[("count", &lines.len())]));
        if *truncated {
            status.push(tr("inspector.truncated"));
        }
    }
}

/// The heights of a text's lines wrapped (each once laid out), and the width,
/// font size, scale and language (its fallback fonts) they are for.
#[derive(Default)]
pub(super) struct Wrapped {
    key: Option<([f32; 3], String)>,
    heights: Vec<Option<f32>>,
}
