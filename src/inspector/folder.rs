use super::*;

impl Inspector {
    pub(super) fn folder_body(&mut self, bui: &mut Ui, f: &mut View, list: &[Entry]) {
        let (p, font_px) = (f.p, f.font_px);
        let delta = f.delta;
        let scroll_by_keys = |ui: &Ui| scroll_with(ui, delta);
        let icons = &mut *f.icons;
        let status = &mut f.status;
        let row_h = font_px + 12.0;
        let icon_px = crate::ui_chrome::small_icon_px(bui.ctx().pixels_per_point());
        egui::ScrollArea::vertical().id_salt("insp_folder").auto_shrink([false, false]).show_rows(bui, row_h, list.len(), |ui, range| {
            for e in &list[range] {
                let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                if let Some(t) = icons.entry_icon(e, icon_px) {
                    let ir = Rect::from_center_size(Pos2::new(r.left() + 18.0, r.center().y), Vec2::splat(16.0));
                    ui.painter().image(t, ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                }
                ui.painter().text(Pos2::new(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, &e.name, FontId::proportional(font_px), p.text);
            }
            scroll_by_keys(ui);
        });
        status.push(trf("inspector.items", &[("count", &list.len())]));
    }
}
