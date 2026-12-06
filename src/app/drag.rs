//! Files dragged: the card under the pointer, and the hand-off to
//! Windows' drag and drop outside the window. Files dropped on the window
//! from other programs are taken in `file_ops` (`handle_os_drop`).

use super::*;

impl App {
    /// While files are dragged: the dragged item under the pointer with what
    /// dropping would do ("+ Copy to Downloads"), as File Pilot shows it.
    /// Once the pointer leaves the window, Windows' own drag and drop takes
    /// over so other programs can take the files.
    pub(super) fn draw_drag(&mut self, ctx: &Context) {
        let hint = crate::tab::take_drop_hint(ctx);
        let outside = std::mem::take(&mut self.handoff_pending);
        let Some(payload) = egui::DragAndDrop::payload::<crate::tab::DragPaths>(ctx) else { return };
        let Some(pointer) = ctx.input(|i| i.pointer.latest_pos()) else { return };
        if !ctx.input(|i| i.pointer.primary_down()) {
            return;
        }
        let paths = payload.0.clone();
        if self.hwnd != 0 && !platform::primary_button_down() {
            // The button is up although egui thinks it is held (its release
            // went elsewhere): end the drag instead of carrying it on.
            egui::DragAndDrop::clear_payload(ctx);
            ctx.stop_dragging();
            self.inject_release = true;
            ctx.request_repaint();
            return;
        }
        if ctx.screen_rect().contains(pointer) {
            self.drag_returned = false;
            self.wins.file_cross = None;
        }
        if !ctx.screen_rect().contains(pointer) && self.hwnd != 0 && !paths.is_empty() {
            // Over another of our windows: FileR carries the drag on there.
            let over = self.window_under(ctx, None);
            if over.is_some_and(|w| w != self.wins.cur) {
                let mods = ctx.input(|i| i.modifiers);
                self.wins.file_cross = Some(crate::wins::FileCross { paths, mods });
                ctx.request_repaint();
                return;
            }
            self.wins.file_cross = None;
            if self.drag_returned {
                ctx.request_repaint();
                return;
            }
            if !outside {
                self.handoff_pending = true;
                ctx.request_repaint();
                return;
            }
            let image = crate::shell::item_image(&paths[0].to_string_lossy(), 96, true);
            let texts = [tr("drag.copy"), tr("drag.move"), tr("drag.link")];
            let out = crate::shell::drag_out(self.hwnd, &paths, image.as_ref(), &texts);
            ctx.request_repaint();
            if out.as_ref().is_ok_and(|o| o.returned) {
                // Back over the window with the button held: the drag goes
                // on inside, and the mouse is ours again for leaving later.
                self.drag_returned = true;
                platform::capture_mouse(self.hwnd);
                return;
            }
            egui::DragAndDrop::clear_payload(ctx);
            ctx.stop_dragging();
            self.inject_release = true;
            match out {
                Ok(o) => {
                    if o.effect != 0 {
                        for p in &mut self.panels {
                            p.tab_mut().reload();
                        }
                    }
                }
                Err(e) => self.toast(trf("drag.failed", &[("error", &e.message())]), true),
            }
            return;
        }
        let p = self.pal;
        let mods = ctx.input(|i| i.modifiers);
        let launch = hint.as_ref().is_some_and(|h| h.1);
        let label = match hint.and_then(|h| h.0) {
            Some(program) if launch => Some(trf("drag.open_with", &[("name", &fsutil::display_name(&program))])),
            Some(dest) => {
                let name = fsutil::display_name(&dest);
                match crate::tab::drop_op(&paths, &dest, mods) {
                    crate::tab::DropOp::Copy => Some(trf("drag.copy_to", &[("name", &name)])),
                    crate::tab::DropOp::Move => Some(trf("drag.move_to", &[("name", &name)])),
                    crate::tab::DropOp::Link => Some(trf("drag.link_to", &[("name", &name)])),
                    crate::tab::DropOp::Nothing => None,
                }
            }
            None => None,
        };
        let tex = self.icons.item_icon(&crate::ui_chrome::icon_source(&paths[0]), 96);
        // Painted on a layer of its own without widgets, so the rows and
        // tabs under the pointer keep seeing it (an Area here would take
        // the hit test and hide every drop target).
        {
            {
                let painter = ctx.layer_painter(egui::LayerId::new(egui::Order::Tooltip, egui::Id::new("drag_overlay")));
                let card = egui::Rect::from_min_size(pointer + egui::vec2(-50.0, -50.0), egui::vec2(100.0, 100.0));
                painter.rect(card, widgets::rr(4), egui::Color32::from_rgba_unmultiplied(250, 250, 250, 235), egui::Stroke::new(1.0_f32, egui::Color32::from_gray(200)), egui::StrokeKind::Inside);
                if let Some(t) = tex {
                    painter.image(t, card.shrink(10.0), egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), egui::Color32::WHITE);
                }
                if paths.len() > 1 {
                    let c = card.right_top() + egui::vec2(-4.0, 4.0);
                    painter.circle_filled(c, 11.0, p.accent);
                    painter.text(c, egui::Align2::CENTER_CENTER, paths.len().to_string(), egui::FontId::proportional(11.0), egui::Color32::WHITE);
                }
                if let Some(text) = &label {
                    let font = egui::FontId::proportional(11.0);
                    let galley = painter.layout_no_wrap(text.clone(), font, egui::Color32::from_gray(20));
                    let at = card.center_bottom() + egui::vec2(-6.0, 6.0);
                    let r = egui::Rect::from_min_size(at, galley.size() + egui::vec2(10.0, 4.0));
                    painter.rect(r, widgets::rr(2), egui::Color32::WHITE, egui::Stroke::new(1.0_f32, egui::Color32::from_gray(160)), egui::StrokeKind::Inside);
                    painter.galley(r.min + egui::vec2(5.0, 2.0), galley, egui::Color32::from_gray(20));
                }
            }
        }
    }
}
