use super::*;

/// How long the zoom and the part of an SVG (a PDF) shown stay the same
/// before it is drawn again for them: not at each step of a zoom or a
/// scroll, nor while it is scrolled past what was drawn.
const REDRAW_AFTER: std::time::Duration = std::time::Duration::from_millis(150);

impl Inspector {
    /// The image shown; a video's with its bar under it (`playing`).
    pub(super) fn image_body(&mut self, bui: &mut Ui, f: &mut View) {
        let body = f.body;
        let Some(part) = self.video_part() else { return self.picture_body(bui, f) };
        // No room for its bar: not played.
        if body.height() <= super::playing::BAR * 2.0 {
            self.playing = None;
            return self.picture_body(bui, f);
        }
        self.take_played(bui.ctx());
        let bar = Rect::from_min_max(Pos2::new(body.left(), body.bottom() - super::playing::BAR), body.max);
        let area = Rect::from_min_max(body.min, Pos2::new(body.right(), bar.top()));
        let mut iui = bui.new_child(egui::UiBuilder::new().max_rect(area).layout(egui::Layout::top_down(egui::Align::Min)));
        iui.set_clip_rect(area.intersect(bui.clip_rect()));
        f.body = area;
        self.picture_body(&mut iui, f);
        f.body = body;
        self.resize_played(bui.ctx(), &part);
        self.video_bar(bui, f, bar, &part);
    }

    fn picture_body(&mut self, bui: &mut Ui, f: &mut View) {
        let (p, body) = (f.p, f.body);
        let delta = f.delta;
        let scroll_by_keys = |ui: &Ui| scroll_with(ui, delta);
        paint_checker(bui, body, p);
        if let Some(tex) = &self.image {
            // An SVG's pixels are of a part of it, drawn for the zoom shown
            // (at 100 %, its own size in points): what was drawn for another
            // zoom is shown scaled until it is drawn again.
            let part = self.source.as_ref().and_then(|s| s.part.clone());
            let [w, h] = match &part {
                Some(p) => p.full,
                None => self.image_size.map(|v| v as f32),
            };
            let fit_zoom = (body.width() / w).min(body.height() / h).min(1.0);
            let scroll = bui.ctx().input(|i| if i.modifiers.ctrl { i.raw_scroll_delta.y } else { 0.0 });
            let mut offset = None;
            if scroll != 0.0 && bui.rect_contains_pointer(body) {
                let base = if self.fit { fit_zoom } else { self.zoom };
                self.zoom = (base * if scroll > 0.0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.02, 32.0);
                self.fit = false;
                // Zoomed about the pointer: the point of it under the
                // pointer is scrolled back under it, as far as it can be (a
                // smaller one is shown in the middle).
                if let (Some((was, z0, view)), Some(at)) = (self.image_at, bui.ctx().pointer_hover_pos()) {
                    let size = Vec2::new(w, h) * self.zoom;
                    let content = size.max(view.size());
                    let under = (at - was.min) / z0;
                    let wanted = (view.min - at) + (content - size) / 2.0 + under * self.zoom;
                    offset = Some(wanted.clamp(Vec2::ZERO, content - view.size()));
                }
            }
            let z = if self.fit { fit_zoom } else { self.zoom };
            let size = Vec2::new(w * z, h * z);
            // A video played: its last frame, whole.
            let frame = self.played_frame();
            let outline = self.outline;
            let mut seen = None;
            let mut drawn_at = None;
            let mut area = egui::ScrollArea::both().id_salt("insp_img").auto_shrink([false, false]);
            if let Some(o) = offset {
                area = area.scroll_offset(o);
            }
            let shown = area.show(bui, |ui| {
                let avail = ui.available_size();
                let (r, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                let img_rect = Rect::from_center_size(r.center(), size);
                drawn_at = Some(img_rect);
                let tex_rect = match &part {
                    Some(p) => {
                        let [x, y, pw, ph] = p.shows;
                        Rect::from_min_size(img_rect.min + Vec2::new(x, y) * z, Vec2::new(pw, ph) * z)
                    }
                    None => img_rect,
                };
                let uv = Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0));
                match frame {
                    Some(frame) => ui.painter().image(frame, img_rect, uv, Color32::WHITE),
                    None => ui.painter().image(tex.id(), tex_rect, uv, Color32::WHITE),
                };
                if outline {
                    ui.painter().rect_stroke(img_rect, 0.0, Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Outside);
                }
                // What is seen of it, in its units: within it (at its edges,
                // the points of a large one do not add up to it).
                let vis = ui.clip_rect().intersect(img_rect);
                if vis.is_positive() {
                    let within = |v: Vec2| Vec2::new(v.x.clamp(0.0, w), v.y.clamp(0.0, h));
                    let (a, b) = (within((vis.min - img_rect.min) / z), within((vis.max - img_rect.min) / z));
                    seen = Some([a.x, a.y, b.x - a.x, b.y - a.y]);
                }
                scroll_by_keys(ui);
            });
            self.image_at = drawn_at.map(|r| (r, z, shown.inner_rect));
            if let (Some(part), Some(seen)) = (part, seen) {
                // A PSD's no larger than its pixels: past them, scaled.
                let scale = z * bui.ctx().pixels_per_point();
                let scale = part.doc.kind().most_scale().map_or(scale, |most| scale.min(most));
                #[cfg(test)]
                {
                    self.svg_seen = Some((seen, scale));
                }
                self.redraw(bui.ctx(), &part, scale, seen);
                if let Some((_, why, _)) = self.redraw_failed.as_ref().filter(|(s, _, _)| same_scale(*s, scale)) {
                    f.status.push(why.clone());
                }
            }
            f.status.push(format!("{} × {}", w.round() as u32, h.round() as u32));
            // One page: told (more are turned in the footer).
            if self.pages == Some(1) {
                f.status.push(trf("inspector.page", &[("page", &1), ("count", &1)]));
            }
            if let Some(src) = &self.source {
                f.status.extend(src.notes.iter().cloned());
            }
            f.zoom_label = Some(format!("{}%", (z * 100.0).round() as u32));
        } else {
            bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("status.loading"), FontId::proportional(12.0), p.text_dim);
        }
    }

    /// Draws the SVG shown again once its pixels no longer do for how it is
    /// shown (at `scale` pixels for each of its units, `seen` of it seen):
    /// drawn at another scale, or of a part not covering what is seen. Not
    /// at once: once what it is to be drawn as stayed the same for
    /// `REDRAW_AFTER`. What was drawn is shown until it comes; it is not
    /// asked for again as it was drawn.
    fn redraw(&mut self, ctx: &egui::Context, part: &Part, scale: f32, seen: [f32; 4]) {
        if let Some((rx, _, _, view)) = &self.redraw_rx {
            match rx.try_recv() {
                Ok(Decode::Image(img, drawn)) => {
                    self.redraw_rx = None;
                    self.forget_compose();
                    self.source = Some(img);
                    self.drawn = Some(drawn);
                    self.uploaded = None;
                    ctx.request_repaint();
                    return;
                }
                Ok(Decode::NotDrawn(why, short_of) | Decode::Shell(why, short_of)) => {
                    self.redraw_failed = Some((view.scale, why, short_of));
                    self.redraw_rx = None;
                }
                Ok(_) | Err(TryRecvError::Disconnected) => {
                    self.redraw_failed = Some((view.scale, tr("inspector.picture_too_heavy"), None));
                    self.redraw_rx = None;
                }
                Err(TryRecvError::Empty) => {}
            }
        }
        let max_side = ctx.input(|i| i.max_texture_side).max(1) as u32;
        let cap = self.svg_cap(ctx);
        let does = |asked: f32, of: Option<[f32; 4]>| same_scale(asked, scale) && of.is_none_or(|p| crate::render::covers(p, seen));
        // What is shown, or what is being drawn, does.
        if does(part.asked, part.of) {
            self.redraw_want = None;
            if self.redraw_rx.is_some() {
                self.forget_redraw_asked();
            }
            return;
        }
        let whole = crate::render::whole_fits(part.full, scale, cap, max_side);
        let view = crate::render::View { scale, fit: None, part: (!whole).then(|| crate::render::part_around(part.full, seen, scale, cap, max_side)), cap };
        let asked = self.redraw_rx.as_ref().map(|(_, _, _, v)| *v);
        if asked.is_some_and(|v| v == view || does(v.scale, v.part)) || self.redraw_failed.as_ref().is_some_and(|(s, _, _)| same_scale(*s, scale)) {
            return;
        }
        // Drawn so, it is what is shown (to the last bits of an `f32`, it
        // does not do): it would be drawn alike again and again.
        if view == part.view {
            self.redraw_want = None;
            self.forget_redraw_asked();
            return;
        }
        let now = std::time::Instant::now();
        let since = match self.redraw_want {
            Some((v, since)) if v == view => since,
            _ => now,
        };
        let want = (view, since);
        self.redraw_want = Some(want);
        let waited = now - since;
        if waited < REDRAW_AFTER {
            ctx.request_repaint_after(crate::repaint::once_due(REDRAW_AFTER - waited));
            return;
        }
        // Asked: the drawing under way for another zoom is no longer wanted
        // (its worker is ended).
        self.forget_redraw_asked();
        self.redraw_want = None;
        let Some(path) = self.path.clone() else { return };
        let (tx, rx) = channel();
        let wanted = Arc::new(());
        let serial = next_serial();
        let shown = match part.doc.kind() {
            crate::render::Kind::Svg => Shown::Svg(want.0),
            crate::render::Kind::Pdf => Shown::Document(want.0),
            crate::render::Kind::Psd => Shown::Psd(want.0),
            crate::render::Kind::Video => Shown::Video(want.0),
        };
        let job = DecodeJob { serial, path, max_side, shown, on: self.channels, memory: self.memory, page: self.page, tx, ctx: ctx.clone(), wanted: Arc::downgrade(&wanted) };
        painters().ask(serial, job, PaintSource::Kept(part.doc.clone(), part.look.clone()));
        self.redraw_rx = Some((rx, wanted, serial, want.0));
        self.redraw_memory = self.memory;
        #[cfg(test)]
        {
            self.redraws += 1;
        }
    }
}

/// Whether two scales draw alike.
fn same_scale(a: f32, b: f32) -> bool {
    (a / b - 1.0).abs() < 0.002
}
