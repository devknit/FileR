use super::*;

impl Inspector {
    pub(super) fn table_body(&mut self, bui: &mut Ui, f: &mut View, encoding: &str, truncated: &bool, table: &crate::csv::Table) {
        let (p, body, font_px, step, sel_fill, focused) = (f.p, f.body, f.font_px, f.step, f.sel_fill, f.focused);
        let (pressed, down, pointer, shift) = (f.pressed, f.down, f.pointer, f.shift);
        let navs = std::mem::take(&mut f.navs);
        let delta = f.delta;
        let scroll_by_keys = |ui: &Ui| scroll_with(ui, delta);
        let status = &mut f.status;
        let font = FontId::proportional(font_px);
        let key = (font_px, bui.ctx().pixels_per_point(), crate::i18n::current());
        if self.table_layout.as_ref().is_none_or(|l| l.key != key) {
            let painter = bui.painter();
            let mut widths = vec![0.0_f32; table.cols];
            for row in &table.rows {
                for (w, f) in widths.iter_mut().zip(row) {
                    if f.is_empty() {
                        continue;
                    }
                    let tw = painter.layout_no_wrap(crate::csv::cell_text(f), font.clone(), p.text).size().x;
                    *w = w.max(tw);
                }
            }
            let widths: Vec<f32> = widths.into_iter().map(|w| (w + 16.0).clamp(40.0, 320.0)).collect();
            let heights = table
                .rows
                .iter()
                .map(|row| {
                    let text_h = row
                        .iter()
                        .zip(&widths)
                        .filter(|(f, _)| !f.is_empty())
                        .map(|(f, w)| painter.layout(crate::csv::cell_text(f), font.clone(), p.text, w - 16.0).size().y)
                        .fold(font_px, f32::max);
                    text_h.ceil() + 8.0
                })
                .collect();
            self.table_layout = Some(TableLayout { key, widths, heights });
        }
        let TableLayout { widths, heights, .. } = self.table_layout.as_ref().unwrap();
        let q = self.filter.to_lowercase();
        let data = table.rows.get(1..).unwrap_or_default();
        let shown: Vec<(usize, &Vec<String>)> = data
            .iter()
            .enumerate()
            .filter(|(_, r)| q.is_empty() || r.iter().any(|f| f.to_lowercase().contains(&q)))
            .collect();
        let mut tops = Vec::with_capacity(shown.len() + 1);
        tops.push(0.0_f32);
        for (n, _) in &shown {
            tops.push(tops[tops.len() - 1] + heights[n + 1]);
        }
        let gutter = if self.line_numbers {
            let digits = data.len().max(1).to_string().len() as f32;
            digits * font_px * 0.62 + 16.0
        } else {
            0.0
        };
        let total_w = gutter + widths.iter().sum::<f32>();
        let letters = Rect::from_min_size(body.min, Vec2::new(body.width(), font_px + 8.0));
        let head_h = heights.first().copied().unwrap_or(font_px + 8.0).min((body.height() - letters.height()) / 2.0);
        let head = Rect::from_min_size(letters.left_bottom(), Vec2::new(body.width(), head_h));
        let rows_rect = Rect::from_min_max(Pos2::new(body.left(), head.bottom()), body.max);
        let ncols = widths.len();
        // The keys move the active cell through the header and the rows
        // shown (the k-th of them), Shift taking the cells on the way.
        if ncols > 0 && !navs.is_empty() {
            let last_k = shown.len();
            let row_of = |k: usize| if k == 0 { 0 } else { shown[k - 1].0 + 1 };
            let k_of = |r: usize| if r == 0 { 0 } else { (shown.partition_point(|(m, _)| m + 1 < r) + 1).min(last_k) };
            let page_rows = if shown.is_empty() { 1 } else { ((rows_rect.height() * shown.len() as f32 / tops[shown.len()]).floor() as usize).saturating_sub(1).max(1) };
            for &(n, shift, ctrl) in &navs {
                let (anchor, (r, c)) = match self.cell_sel {
                    Some(s) => s,
                    None => {
                        let start = (row_of(k_of(self.first_drawn)), 0);
                        self.cell_sel = Some((start, start));
                        self.cell_text = None;
                        self.caret_scroll = true;
                        if !(ctrl && matches!(n, Nav::Home | Nav::End)) {
                            continue;
                        }
                        (start, start)
                    }
                };
                let (k, c) = (k_of(r), c.min(ncols - 1));
                let (k, c) = match n {
                    Nav::Up => (if ctrl { 0 } else { k.saturating_sub(1) }, c),
                    Nav::Down => (if ctrl { last_k } else { (k + 1).min(last_k) }, c),
                    Nav::Left => (k, if ctrl { 0 } else { c.saturating_sub(1) }),
                    Nav::Right => (k, if ctrl { ncols - 1 } else { (c + 1).min(ncols - 1) }),
                    Nav::PageUp => (k.saturating_sub(page_rows), c),
                    Nav::PageDown => ((k + page_rows).min(last_k), c),
                    Nav::Home => (if ctrl { 0 } else { k }, 0),
                    Nav::End => (if ctrl { last_k } else { k }, ncols - 1),
                };
                let to = (row_of(k), c);
                self.cell_sel = Some((if shift { anchor } else { to }, to));
                self.cell_text = None;
                self.caret_scroll = true;
            }
        }
        // Under the table and its scroll bars (added after it): a press
        // or a drag on the cells, the column letters or the row numbers
        // chooses cells, columns or rows.
        let sel_resp = bui.interact(Rect::from_min_max(letters.min, body.max), bui.id().with("insp_table_sel"), Sense::click_and_drag());
        let cells = self.cell_sel.filter(|(a, b)| a != b).map(ordered_cells);
        let active = self.active_cell();
        let part = self.chosen_cell_text();
        let scroll_cell = if std::mem::take(&mut self.caret_scroll) { active } else { None };
        let active_stroke = if focused { Stroke::new(2.0_f32, p.accent) } else { Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6)) };
        let mut rui = bui.new_child(egui::UiBuilder::new().max_rect(rows_rect).layout(egui::Layout::top_down(egui::Align::Min)));
        rui.set_clip_rect(rows_rect);
        let ln = self.line_numbers;
        let paint_row = |ui: &Ui, r: Rect, n: Option<usize>, row: &[String]| {
            if let Some(n) = n.filter(|_| ln) {
                ui.painter().text(Pos2::new(r.left() + gutter - 8.0, r.top() + 4.0), Align2::RIGHT_TOP, n.to_string(), font.clone(), p.text_dim);
            }
            // The row in the table: the header is 0, the data from 1.
            let ri = n.unwrap_or(0);
            let mut x = r.left() + gutter;
            for (c, w) in widths.iter().enumerate() {
                let cell = Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(*w, r.height()));
                x += w;
                if cell.left() > ui.clip_rect().right() {
                    break;
                }
                if !ui.is_rect_visible(cell) {
                    continue;
                }
                let f = row.get(c).map_or("", String::as_str);
                if cells.is_some_and(|((r0, c0), (r1, c1))| (r0..=r1).contains(&ri) && (c0..=c1).contains(&c)) {
                    ui.painter().rect_filled(cell, 0.0, sel_fill);
                }
                ui.painter().vline(cell.right(), cell.y_range(), Stroke::new(1.0_f32, p.chrome));
                if !f.is_empty() {
                    let (galley, at) = cell_galley(ui, f, &font, p.text, cell, n.is_some());
                    let painter = ui.painter().with_clip_rect(cell.intersect(ui.clip_rect()));
                    if let Some((_, _, a, b)) = part.filter(|&(pr, pc, ..)| (pr, pc) == (ri, c)) {
                        paint_text_selection(&painter, &galley, at, 0, TextPos { line: 0, ch: a }, TextPos { line: 0, ch: b }, sel_fill, 0.0);
                    }
                    painter.galley(at, galley, p.text);
                }
                if active == Some((ri, c)) {
                    ui.painter().rect_stroke(cell, 0.0, active_stroke, egui::StrokeKind::Inside);
                }
            }
        };
        let mut first_row = self.first_drawn;
        let out = egui::ScrollArea::both().id_salt("insp_table").auto_shrink([false, false]).drag_to_scroll(false).show_viewport(&mut rui, |ui, viewport| {
            ui.set_min_size(Vec2::new(total_w, tops[tops.len() - 1]) + Vec2::splat(bar_room(ui)));
            let origin = ui.min_rect().min;
            // The active cell moved with the keys comes into view (the
            // header's always is, above the rows).
            if let Some((r, c)) = scroll_cell {
                let left = origin.x + if c == 0 { 0.0 } else { gutter + widths[..c].iter().sum::<f32>() };
                let right = origin.x + gutter + widths[..=c].iter().sum::<f32>();
                let (top, bottom) = match shown.iter().position(|(m, _)| m + 1 == r) {
                    Some(k) => (tops[k], tops[k + 1]),
                    None => (viewport.top(), viewport.top()),
                };
                let target = Rect::from_x_y_ranges(left..=right, origin.y + top..=origin.y + bottom).expand(bar_room(ui));
                ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
            }
            let first = tops.partition_point(|&t| t <= viewport.top()).saturating_sub(1);
            first_row = match shown.get(first) {
                Some((m, _)) if viewport.top() > 0.0 => m + 1,
                _ => 0,
            };
            for (k, (n, row)) in shown.iter().enumerate().skip(first) {
                if tops[k] > viewport.bottom() {
                    break;
                }
                let r = Rect::from_min_size(origin + Vec2::new(0.0, tops[k]), Vec2::new(total_w, tops[k + 1] - tops[k]));
                if n % 2 == 1 {
                    ui.painter().rect_filled(r, 0.0, p.alt_row);
                }
                paint_row(ui, r, Some(n + 1), row);
            }
            scroll_by_keys(ui);
        });
        if let Some(header) = table.rows.first() {
            let mut hui = bui.new_child(egui::UiBuilder::new().max_rect(head));
            hui.set_clip_rect(head);
            hui.painter().rect_filled(head, 0.0, p.chrome);
            let r = Rect::from_min_size(Pos2::new(head.left() - out.state.offset.x, head.top()), Vec2::new(total_w, heights[0]));
            paint_row(&hui, r, None, header);
        }
        let mut lui = bui.new_child(egui::UiBuilder::new().max_rect(letters));
        lui.set_clip_rect(letters);
        lui.painter().rect_filled(letters, 0.0, p.bg);
        let mut x = letters.left() - out.state.offset.x + gutter;
        for (c, w) in widths.iter().enumerate() {
            let cell = Rect::from_min_size(Pos2::new(x, letters.top()), Vec2::new(*w, letters.height()));
            x += w;
            if !lui.is_rect_visible(cell) {
                continue;
            }
            lui.painter().vline(cell.right(), cell.y_range(), Stroke::new(1.0_f32, p.chrome));
            lui.painter().text(cell.center(), Align2::CENTER_CENTER, crate::csv::column_name(c), font.clone(), p.text_dim);
        }
        // Where a point falls in the table: its column (none on the row
        // numbers) and its row (the header above the rows).
        self.first_drawn = first_row;
        let off = out.state.offset;
        let last_row = table.rows.len().saturating_sub(1);
        let col_at = |x: f32| -> Option<usize> {
            let mut cx = x - body.left() + off.x - gutter;
            if cx < 0.0 {
                return None;
            }
            for (c, w) in widths.iter().enumerate() {
                if cx < *w {
                    return Some(c);
                }
                cx -= w;
            }
            Some(ncols.saturating_sub(1))
        };
        let row_at = |y: f32| -> usize {
            if y < head.bottom() || shown.is_empty() {
                return 0;
            }
            let cy = y - rows_rect.top() + off.y;
            let k = tops.partition_point(|t| *t <= cy).saturating_sub(1).min(shown.len() - 1);
            shown[k].0 + 1
        };
        // The character of cell (`ri`, `c`) at a point, as its text is
        // drawn.
        let char_in = |ri: usize, c: usize, pos: Pos2| -> Option<usize> {
            let f = table.rows.get(ri)?.get(c)?;
            let left = rows_rect.left() - off.x + gutter + widths[..c].iter().sum::<f32>();
            let (top, h) = if ri == 0 {
                (head.top(), heights[0])
            } else {
                let k = shown.iter().position(|(m, _)| m + 1 == ri)?;
                (rows_rect.top() - off.y + tops[k], tops[k + 1] - tops[k])
            };
            let (galley, at) = cell_galley(bui, f, &font, p.text, Rect::from_min_size(Pos2::new(left, top), Vec2::new(widths[c], h)), ri > 0);
            Some(galley.cursor_from_pos(pos - at).ccursor.index)
        };
        if let Some(pos) = pointer.filter(|_| ncols > 0) {
            let to = |mode: Drag| {
                let c = col_at(pos.x).unwrap_or(0);
                match mode {
                    Drag::Cells => (row_at(pos.y), c),
                    Drag::Columns => (last_row, c),
                    Drag::Rows => (row_at(pos.y), ncols - 1),
                }
            };
            if pressed && sel_resp.hovered() {
                let (mode, from) = if pos.y < letters.bottom() {
                    (Drag::Columns, (0, col_at(pos.x).unwrap_or(0)))
                } else {
                    match col_at(pos.x) {
                        None => (Drag::Rows, (row_at(pos.y), 0)),
                        Some(c) => (Drag::Cells, (row_at(pos.y), c)),
                    }
                };
                self.cell_sel = Some(match self.cell_sel {
                    Some((a, _)) if shift => (a, to(mode)),
                    _ => (from, to(mode)),
                });
                // A press in a cell also puts the start of a choice of
                // its text there.
                self.cell_text = if mode == Drag::Cells && !shift { char_in(from.0, from.1, pos).map(|ch| (from.0, from.1, ch, ch)) } else { None };
                self.drag = Some(mode);
            } else if let Some(mode) = self.drag.filter(|_| down) {
                let t = to(mode);
                if let Some(s) = self.cell_sel.as_mut() {
                    s.1 = t;
                }
                if let Some(ct) = self.cell_text.as_mut().filter(|ct| (ct.0, ct.1) == t) {
                    if let Some(ch) = char_in(t.0, t.1, pos) {
                        ct.3 = ch;
                    }
                }
                self.drag_scroll = drag_past(rows_rect, pos, step, true);
                bui.ctx().request_repaint();
            }
            if sel_resp.double_clicked() && pos.y >= letters.bottom() {
                if let Some(c) = col_at(pos.x) {
                    let r = row_at(pos.y);
                    if let (Some(ch), Some(f)) = (char_in(r, c, pos), table.rows.get(r).and_then(|row| row.get(c))) {
                        let (a, b) = word_at(&crate::csv::cell_text(f), ch);
                        self.cell_sel = Some(((r, c), (r, c)));
                        self.cell_text = Some((r, c, a, b));
                        self.drag = None;
                    }
                }
            }
        }
        status.push(encoding.to_string());
        status.push(trf("inspector.rows", &[("count", &data.len())]));
        status.push(trf("inspector.columns", &[("count", &table.cols)]));
        if *truncated {
            status.push(tr("inspector.truncated"));
        }
    }
}
