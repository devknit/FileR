//! Files dragged: the card under the pointer, and the hand-off to
//! Windows' drag and drop outside the window. Files dropped on the window
//! from other programs are taken in `file_ops` (`handle_os_drop`).

use super::*;

/// Size of the dragged item's icon, on the card and handed to Windows.
const DRAG_IMAGE_PX: u32 = 96;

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
            let over = self.window_under(None);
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
            let image = self.drag_image(&paths[0]);
            let texts = [tr("drag.copy"), tr("drag.move"), tr("drag.link")];
            let out = crate::shell::drag_out(self.hwnd, &paths, image.as_deref(), &texts);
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
        // Asked for while the card is shown, so it is ready on leaving (and
        // before the card's icon, so that one job makes both).
        let _ = self.drag_image(&paths[0]);
        let tex = self.icons.item_icon(&crate::ui_chrome::icon_source(&paths[0]), DRAG_IMAGE_PX);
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

    /// The image handed to Windows for a drag leaving the window: the icon
    /// on the card, made by the icon workers (a thumbnail handler would
    /// hold the window here, and ignore the Thumbnails setting). `None`
    /// until made: the drag then leaves without an image.
    fn drag_image(&mut self, path: &Path) -> Option<Arc<crate::shell::Image>> {
        self.icons.item_pixels(&crate::ui_chrome::icon_source(path), DRAG_IMAGE_PX)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 64x64 bitmap file all in red, whose thumbnail is red all over.
    fn red_bmp(path: &Path) {
        let (w, h) = (64u32, 64u32);
        let size = 54 + w * h * 3;
        let mut b = Vec::with_capacity(size as usize);
        b.extend_from_slice(b"BM");
        b.extend_from_slice(&size.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&54u32.to_le_bytes());
        b.extend_from_slice(&40u32.to_le_bytes());
        b.extend_from_slice(&w.to_le_bytes());
        b.extend_from_slice(&h.to_le_bytes());
        b.extend_from_slice(&1u16.to_le_bytes());
        b.extend_from_slice(&24u16.to_le_bytes());
        b.extend_from_slice(&[0u8; 24]);
        for _ in 0..w * h {
            b.extend_from_slice(&[0, 0, 255]);
        }
        std::fs::write(path, b).unwrap();
    }

    #[test]
    fn the_image_of_a_drag_out_is_the_cards_icon_made_off_the_ui_thread() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        crate::shell::com_init();
        let dir = std::env::temp_dir().join(format!("filer_drag_image_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let bmp = dir.join("red.bmp");
        red_bmp(&bmp);
        let ctx = Context::default();
        let mut app = App::with_context(ctx.clone(), 0, Options::default(), State::default(), None);
        app.icons.configure(crate::settings::Thumbnails::Always, 64);
        // Asking does not make the image on this (the UI) thread.
        assert!(app.drag_image(&bmp).is_none(), "made on the UI thread");
        let start = Instant::now();
        let img = loop {
            app.icons.poll(&ctx);
            if let Some(img) = app.drag_image(&bmp) {
                break img;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "the image never came");
            std::thread::sleep(Duration::from_millis(20));
        };
        assert!(img.width > 0 && img.rgba.len() == img.width * img.height * 4);
        // The icon, as on the card, not the thumbnail (red all over).
        let red = img.rgba.chunks_exact(4).filter(|p| p[0] > 200 && p[1] < 60 && p[2] < 60).count();
        assert!(red * 2 < img.width * img.height, "a thumbnail: {red} of {} pixels red", img.width * img.height);
        // Leaving the window again takes the same pixels, not made again.
        assert!(Arc::ptr_eq(&img, &app.drag_image(&bmp).unwrap()));
        drop(app);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
