use super::*;

impl Inspector {
    pub(super) fn image_body(&mut self, bui: &mut Ui, f: &mut View) {
        let (p, body) = (f.p, f.body);
        let delta = f.delta;
        let scroll_by_keys = |ui: &Ui| scroll_with(ui, delta);
        let status = &mut f.status;
        paint_checker(bui, body, p);
        if let Some(tex) = &self.image {
            let [w, h] = self.image_size;
            let (w, h) = (w as f32, h as f32);
            let fit_zoom = (body.width() / w).min(body.height() / h).min(1.0);
            let scroll = bui.ctx().input(|i| if i.modifiers.ctrl { i.raw_scroll_delta.y } else { 0.0 });
            if scroll != 0.0 && bui.rect_contains_pointer(body) {
                let base = if self.fit { fit_zoom } else { self.zoom };
                self.zoom = (base * if scroll > 0.0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.02, 32.0);
                self.fit = false;
            }
            let z = if self.fit { fit_zoom } else { self.zoom };
            let size = Vec2::new(w * z, h * z);
            let outline = self.outline;
            egui::ScrollArea::both().id_salt("insp_img").auto_shrink([false, false]).show(bui, |ui| {
                let avail = ui.available_size();
                let (r, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                let img_rect = Rect::from_center_size(r.center(), size);
                ui.painter().image(tex.id(), img_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                if outline {
                    ui.painter().rect_stroke(img_rect, 0.0, Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Outside);
                }
                scroll_by_keys(ui);
            });
            status.push(format!("{} × {}", w as u32, h as u32));
            f.zoom_label = Some(format!("{}%", (z * 100.0).round() as u32));
        } else {
            bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("status.loading"), FontId::proportional(12.0), p.text_dim);
        }
    }
}
