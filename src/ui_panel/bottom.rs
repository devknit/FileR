//! The bar at the bottom of a panel: the filter, the counts, the view
//! and the jobs running.

use super::*;

impl App {
    // ------------------------------------------------------------ bottom bar

    pub(super) fn draw_bottom_bar(&mut self, ui: &mut Ui, pi: usize, r: Rect) {
        let p = self.pal;
        let round = self.opts.round_corners;
        let id = self.panels[pi].id;
        let font = FontId::proportional(self.font_px());
        ui.painter().rect_filled(r, 0.0, p.bg);
        let inner = r.shrink2(Vec2::new(6.0, 4.0));

        // Filter box
        let filter_w = (inner.width() * 0.4).clamp(150.0, 320.0);
        let fb = Rect::from_min_size(inner.min, Vec2::new(filter_w, inner.height()));
        let (total, has_filter, subfolders, loading) = {
            let t = self.panels[pi].tab();
            (t.counts.dirs + t.counts.files, !t.filter.is_empty(), t.subfolders, t.is_loading())
        };
        let te_id = egui::Id::new(("filter_te", id));
        let typed_in = ui.memory(|m| m.has_focus(te_id)) || (self.filter_focus && id == self.active_panel);
        let look = filter_look(&p, has_filter || typed_in);
        ui.painter().rect_filled(fb, widgets::radius(round, 6), look.fill);
        paint_glyph(ui, Pos2::new(fb.left() + 14.0, fb.center().y), glyph::SEARCH, 12.0, look.dim);
        let buttons = if has_filter { 5 } else { 1 };
        let btn_w = 26.0;
        let te_rect = Rect::from_min_max(Pos2::new(fb.left() + 26.0, fb.top() + 3.0), Pos2::new(fb.right() - btn_w * buttons as f32 - 4.0, fb.bottom() - 2.0));
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(te_rect).id_salt(("filter", id)));
        let mut text = self.panels[pi].tab().filter.clone();
        let resp = fui.add(
            egui::TextEdit::singleline(&mut text)
                .id(te_id)
                .frame(false)
                .font(font.clone())
                .hint_text(egui::RichText::new(trf("filter.hint", &[("count", &total)])).color(look.dim))
                .desired_width(te_rect.width()),
        );
        let menu_changed = widgets::edit_menu(&resp, &mut text, true);
        // A press outside the filter box leaves it (its text stays): the
        // keys go back to the listing.
        let pressed_outside = ui.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pos| !fb.contains(pos)));
        if self.filter_focus && id == self.active_panel && pressed_outside && !widgets::edit_menu_open(ui.ctx()) {
            self.filter_focus = false;
            resp.surrender_focus();
        }
        if self.filter_focus && id == self.active_panel {
            if !resp.has_focus() {
                resp.request_focus();
                if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), te_id) {
                    let n = text.chars().count();
                    state.cursor.set_char_range(Some(egui::text::CCursorRange::one(egui::text::CCursor::new(n))));
                    state.store(ui.ctx(), te_id);
                }
            }
        }
        if resp.gained_focus() {
            self.filter_focus = true;
        } else if !self.filter_focus && id == self.active_panel && resp.has_focus() {
            resp.surrender_focus();
        }
        if resp.lost_focus() && !widgets::edit_menu_open(ui.ctx()) {
            self.filter_focus = false;
        }
        if resp.changed() || menu_changed {
            self.panels[pi].tab_mut().set_filter(text);
        }
        let mut bx = fb.right() - btn_w - 2.0;
        let mut add_btn = |ui: &mut Ui, g: char, on: bool, tip: String| -> bool {
            let br = Rect::from_min_size(Pos2::new(bx, fb.top() + 1.0), Vec2::new(btn_w, fb.height() - 2.0));
            bx -= btn_w;
            let resp = ui.interact(br, ui.id().with(("fbtn", id, g as u32)), Sense::click());
            paint_icon_button(ui, &p, br, &resp, g, true, on, round);
            resp.on_hover_text(tip).clicked()
        };
        if has_filter {
            if add_btn(ui, glyph::CLOSE, false, tr("filter.clear")) {
                self.panels[pi].tab_mut().set_filter(String::new());
                self.filter_focus = false;
            }
            if add_btn(ui, glyph::RETURN, false, tr("cmd.activate")) {
                self.acts.push(Act::Cmd(Cmd::Activate));
            }
            if add_btn(ui, glyph::ACCEPT, false, tr("filter.select_matches")) {
                self.panels[pi].tab_mut().select_all();
            }
            if add_btn(ui, glyph::CLEAR_FILTER, false, tr("filter.types")) {
                self.acts.push(Act::Cmd(Cmd::TypesDropdown));
            }
        }
        if add_btn(ui, glyph::SUBFOLDERS, subfolders, tr("cmd.toggle_subfolders")) {
            self.acts.push(Act::Cmd(Cmd::ToggleSubfolders));
        }

        // Right cluster: folder / file counts (click to hide them), folder
        // order, view and zoom -- laid out like File Pilot's.
        let t = self.panels[pi].tab();
        let c = t.counts;
        let (hide_dirs, hide_files, order) = (t.hide_dirs, t.hide_files, t.folder_order);
        let frac = |shown: usize, total: usize| {
            if shown == total {
                short_count(total)
            } else {
                format!("{}/{}", short_count(shown), short_count(total))
            }
        };
        let dirs = frac(c.dirs, c.dirs_total);
        let files = frac(c.files, c.files_total);
        let any_hidden = c.dirs < c.dirs_total || c.files < c.files_total;
        let sel = t.sel.set.len();
        let view_label = tr(t.view.label_key());
        let zoom = t.zoom;
        let view_glyph = match t.view {
            ViewMode::Details => glyph::LIST,
            ViewMode::Tree => glyph::TREE,
            ViewMode::List => glyph::LIST,
            _ => glyph::IMAGE,
        };
        let galley = |s: &str| ui.painter().layout_no_wrap(s.to_string(), font.clone(), p.text).size().x;
        let sel_text = if sel > 1 { trf("status.selected", &[("count", &sel)]) } else { String::new() };
        let dir_w = 26.0 + galley(&dirs) + 6.0;
        let file_w = 26.0 + galley(&files) + 6.0;
        let view_w = 26.0 + galley(&view_label) + 8.0;
        let cluster_w = 6.0 + dir_w + 2.0 + file_w + 4.0 + 30.0 + 8.0 + view_w + 6.0 + 46.0;
        let cl = Rect::from_min_max(Pos2::new(inner.right() - cluster_w, inner.top()), inner.max);
        ui.painter().rect_filled(cl, widgets::radius(round, 6), p.chrome);
        let cy = cl.center().y;
        let mut x = cl.left() + 6.0;

        // Folder / file counts: toggles that take them out of the listing.
        let counts = [
            (dir_w, glyph::FOLDER, dirs.clone(), hide_dirs, Cmd::ToggleFolders, "bottom.folders_listed", "bottom.folders_hidden", "cmd.toggle_folders"),
            (file_w, glyph::PAGE, files.clone(), hide_files, Cmd::ToggleFiles, "bottom.files_listed", "bottom.files_hidden", "cmd.toggle_files"),
        ];
        for (w, g, text, hidden, cmd, on_key, off_key, cmd_key) in counts {
            let r = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(w, cl.height() - 4.0));
            let resp = ui.interact(r, ui.id().with(("count", id, g as u32)), Sense::click());
            if hidden {
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.accent.gamma_multiply(0.35));
            } else if resp.hovered() {
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.hover);
            }
            let gc = Pos2::new(r.left() + 12.0, cy);
            paint_glyph(ui, gc, g, 13.0, p.text);
            if hidden {
                ui.painter().line_segment([gc + Vec2::new(-7.0, 7.0), gc + Vec2::new(7.0, -7.0)], Stroke::new(1.3_f32, p.text));
            }
            ui.painter().text(Pos2::new(r.left() + 24.0, cy), Align2::LEFT_CENTER, &text, font.clone(), p.text);
            let mut tip = tr(if hidden { off_key } else { on_key });
            if !hidden && any_hidden && !self.opts.show_hidden {
                tip.push('\n');
                tip.push_str(&tr("bottom.excluding_hidden"));
            }
            tip.push('\n');
            tip.push_str(&trf("bottom.cmd", &[("name", &tr(cmd_key))]));
            if resp.on_hover_text(tip).clicked() {
                self.acts.push(Act::ActivatePanel(id));
                self.acts.push(Act::Cmd(cmd));
            }
            x += w + 2.0;
        }

        // Folder order: cycles folders first -> files first -> mixed.
        x += 2.0;
        let ff = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(30.0, cl.height() - 4.0));
        let ffr = ui.interact(ff, ui.id().with(("ff", id)), Sense::click());
        if ffr.hovered() {
            ui.painter().rect_filled(ff, widgets::radius(round, 4), p.hover);
        }
        paint_folder_order(ui, ff.center(), order, p.text);
        let tip = format!("{}\n{}", tr(order.label_key()), trf("bottom.cmd", &[("name", &tr("cmd.cycle_folders_order"))]));
        if ffr.on_hover_text(tip).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::CycleFoldersOrder));
        }
        x += 30.0 + 4.0;
        ui.painter().vline(x, cl.y_range().shrink(6.0), Stroke::new(1.0_f32, p.border));
        x += 4.0;

        // View button and zoom box both open the view / zoom popup.
        let vr = Rect::from_min_size(Pos2::new(x, cl.top() + 2.0), Vec2::new(view_w, cl.height() - 4.0));
        let vresp = ui.interact(vr, ui.id().with(("viewbtn", id)), Sense::click());
        if vresp.hovered() {
            ui.painter().rect_filled(vr, widgets::radius(round, 4), p.hover);
        }
        paint_glyph(ui, Pos2::new(vr.left() + 12.0, cy), view_glyph, 13.0, p.text);
        ui.painter().text(Pos2::new(vr.left() + 26.0, cy), Align2::LEFT_CENTER, &view_label, font.clone(), p.text);
        let zr = Rect::from_min_max(Pos2::new(cl.right() - 46.0, cl.top() + 3.0), cl.max - Vec2::new(4.0, 3.0));
        let zresp = ui.interact(zr, ui.id().with(("zoom", id)), Sense::click_and_drag());
        // The zoom box is a small progress bar.
        ui.painter().rect_filled(zr, widgets::radius(round, 4), p.control);
        if zoom > 0 {
            let fill = Rect::from_min_size(zr.min, Vec2::new(zr.width() * zoom as f32 / 100.0, zr.height()));
            ui.painter().rect_filled(fill, widgets::radius(round, 4), p.accent);
        }
        ui.painter().text(zr.center(), Align2::CENTER_CENTER, format!("{zoom}%"), font.clone(), if zoom > 0 { Color32::WHITE } else { p.text });
        if zresp.dragged_by(PointerButton::Primary) {
            // Dragging the box sideways scrubs the zoom.
            ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            // The unsnapped zoom the drag has reached (and the part of a
            // percent not yet added) is kept, so that below 30 %, where the
            // zoom snaps to 10 % steps, small moves add up instead of each
            // snapping back.
            let acc_id = ui.id().with(("zoom_acc", id));
            let dx = zresp.drag_delta().x;
            let zoom_now = self.panels[pi].tab().zoom;
            let started = zresp.drag_started_by(PointerButton::Primary);
            let raw = ui.data_mut(|d| {
                let (frac, raw) = d.get_temp_mut_or(acc_id, (0.0f32, zoom_now));
                if started || ViewMode::snap_zoom(*raw) != zoom_now {
                    *frac = 0.0;
                    *raw = zoom_now;
                }
                *frac += dx * 0.5;
                let whole = frac.trunc();
                *frac -= whole;
                *raw = (*raw as f32 + whole).clamp(0.0, 100.0) as u32;
                *raw
            });
            if ViewMode::snap_zoom(raw) != zoom_now {
                self.panels[pi].tab_mut().set_zoom(raw);
            }
        }
        let anchor = Rect::from_min_max(vr.min, zr.max);
        if vresp.clicked() || zresp.on_hover_text(tr("bottom.zoom")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::ViewMenu { panel: id, pos: anchor.right_top(), sel: 0 }));
        }

        // Middle: selection, jobs, loading
        let mid = Rect::from_min_max(Pos2::new(fb.right() + 10.0, inner.top()), Pos2::new(cl.left() - 10.0, inner.bottom()));
        let mut mx = mid.left();
        if loading {
            let sp = Rect::from_center_size(Pos2::new(mx + 9.0, mid.center().y), Vec2::splat(14.0));
            egui::Spinner::new().size(14.0).color(p.text_dim).paint_at(ui, sp);
            mx += 24.0;
        }
        if !sel_text.is_empty() {
            ui.painter().text(Pos2::new(mx, mid.center().y), Align2::LEFT_CENTER, &sel_text, font.clone(), p.text_dim);
            mx += galley(&sel_text) + 12.0;
        }
        let mut list_toggle = None;
        let mut list_at = None;
        for job in &self.jobs {
            if mx + 120.0 > mid.right() {
                break;
            }
            let jr = Rect::from_min_size(Pos2::new(mx, mid.center().y - 3.0), Vec2::new(90.0, 6.0));
            // The bar opens the list of the job's items (each can be called off).
            let bresp = ui.interact(jr.expand2(Vec2::new(2.0, 8.0)), ui.id().with(("jobbar", job.id)), Sense::click());
            let open = self.job_list == Some(job.id);
            ui.painter().rect_filled(jr, CornerRadius::same(3), if bresp.hovered() || open { p.hover } else { p.control });
            ui.painter().rect_filled(Rect::from_min_size(jr.min, Vec2::new(90.0 * job.fraction(), 6.0)), CornerRadius::same(3), p.accent);
            if bresp.on_hover_text(tr("job.items")).clicked() {
                list_toggle = Some(job.id);
            }
            if open {
                list_at = Some(jr.left_top());
            }
            let xr = Rect::from_center_size(Pos2::new(jr.right() + 12.0, mid.center().y), Vec2::splat(18.0));
            let xresp = ui.interact(xr, ui.id().with(("jobx", mx as i32)), Sense::click());
            paint_glyph(ui, xr.center(), glyph::CLOSE, 9.0, if xresp.hovered() { p.text } else { p.text_dim });
            if xresp.on_hover_text(tr("job.cancel")).clicked() {
                job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
            }
            mx += 120.0;
        }
        if let Some(id) = list_toggle {
            self.job_list = if self.job_list == Some(id) { None } else { Some(id) };
        }
        if let (Some(id), Some(at)) = (self.job_list, list_at) {
            self.draw_job_items(ui.ctx(), id, at, &font);
        } else if self.job_list.is_some_and(|id| !self.jobs.iter().any(|j| j.id == id)) {
            self.job_list = None;
        }
    }

    /// The items of a running job above its bar in the status bar: name,
    /// progress and × to call each one off.
    fn draw_job_items(&mut self, ctx: &egui::Context, id: u64, at: Pos2, font: &FontId) {
        let Some(job) = self.jobs.iter().find(|j| j.id == id) else {
            self.job_list = None;
            return;
        };
        let items = job.items();
        let p = self.pal;
        // Each item's bar (3 in from its row) holds a line of the font, a
        // point to spare: the line grows faster than the font (#544).
        let line = crate::app::line_h(ctx, font);
        let row_h = (self.font_px() + 12.0).max(line + 7.0).round();
        let width = 340.0;
        let shown = items.len().min(12);
        // Up to 12 rows, no more than the window holds with the frame
        // around them (14): a list higher than the window would run past its
        // top, its first rows out of reach (#544).
        let cap = (12.0 * row_h).min(ctx.screen_rect().height() - 14.0).max(row_h);
        let height = ((shown.max(1) as f32) * row_h).min(cap) + 12.0;
        // As far above the bottom bar as at the default font size: the job's
        // bar stays in the middle of a taller bottom bar.
        let lower = (self.bottom_h() - crate::app::BOTTOM_H) / 2.0;
        let pos = Pos2::new(at.x - 8.0, at.y - height - 12.0 - lower);
        // The rows shown in full, as the list grows (the font, or items
        // added): the area keeps the size it had the frame before, which
        // would leave the list as high as it was.
        let rows_h = shown as f32 * row_h + shown.saturating_sub(1) as f32 * ctx.style().spacing.item_spacing.y;
        let mut cancel = None;
        let area = egui::Area::new(egui::Id::new(("job_items", id))).order(egui::Order::Foreground).fixed_pos(pos).show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.popup)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(widgets::radius(self.opts.round_corners, 8))
                .shadow(ctx.style().visuals.popup_shadow)
                .inner_margin(6.0)
                .show(ui, |ui| {
                    ui.set_width(width);
                    if items.is_empty() {
                        ui.label(egui::RichText::new(tr("job.items_none")).color(p.text_dim));
                    }
                    egui::ScrollArea::vertical().max_height(cap).min_scrolled_height(rows_h.min(cap)).show(ui, |ui| {
                        for it in &items {
                            let (r, _) = ui.allocate_exact_size(Vec2::new(width, row_h), Sense::hover());
                            let bar = Rect::from_min_max(Pos2::new(r.left() + 4.0, r.top() + 3.0), Pos2::new(r.right() - 30.0, r.bottom() - 3.0));
                            // Finished items in gray, so their state reads clearly.
                            let running = matches!(it.state, crate::ops::ItemState::Waiting | crate::ops::ItemState::Running);
                            let tone = if running { p.accent } else { p.text_dim };
                            ui.painter().rect(bar, CornerRadius::same(4), tone.gamma_multiply(0.18), Stroke::new(1.0_f32, tone.gamma_multiply(0.8)), StrokeKind::Inside);
                            let done = Rect::from_min_max(bar.min, Pos2::new(bar.left() + bar.width() * it.fraction, bar.bottom()));
                            if done.width() > 0.5 && running {
                                ui.painter().rect_filled(done, CornerRadius::same(4), p.accent.gamma_multiply(0.7));
                            }
                            use crate::ops::ItemState;
                            let pct = match it.state {
                                ItemState::Done => tr("busy.done"),
                                ItemState::Cancelled => tr("busy.cancelled"),
                                ItemState::Failed => tr("busy.failed"),
                                ItemState::Waiting | ItemState::Running => format!("{}%", (it.fraction * 100.0).floor() as u32),
                            };
                            let live = matches!(it.state, ItemState::Waiting | ItemState::Running);
                            let text = p.text;
                            let name_r = Rect::from_min_max(Pos2::new(bar.left() + 8.0, bar.top()), Pos2::new(bar.right() - 72.0, bar.bottom()));
                            widgets::paint_truncated(ui, name_r, widgets::simple_job(&fsutil::display_name(&it.path), font.clone(), text), false);
                            ui.painter().text(Pos2::new(bar.right() - 6.0, bar.center().y), Align2::RIGHT_CENTER, pct, font.clone(), text);
                            // Finished items stay (rows do not move), without ×.
                            if live {
                                let xr = Rect::from_center_size(Pos2::new(r.right() - 14.0, r.center().y), Vec2::splat(20.0));
                                let x = ui.interact(xr, ui.id().with(("job_item_x", &it.path)), Sense::click());
                                if x.hovered() {
                                    ui.painter().rect_filled(xr, CornerRadius::same(3), p.hover);
                                }
                                paint_glyph(ui, xr.center(), glyph::CLOSE, 9.0, p.text);
                                if x.on_hover_text(tr("job.cancel_item")).clicked() {
                                    cancel = Some(it.path.clone());
                                }
                            }
                        }
                    });
                });
        });
        if let Some(path) = cancel {
            self.acts.push(Act::CancelBusy(path));
        }
        // A press elsewhere closes the list (the bar itself toggles it).
        let pressed_outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !area.response.rect.contains(q) && q.distance(at) > 60.0));
        if pressed_outside {
            self.job_list = None;
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(100));
    }
}

/// "4800" -> "4.8K", as File Pilot abbreviates large counts.
fn short_count(n: usize) -> String {
    if n >= 1000 {
        let k = n as f32 / 1000.0;
        if k < 10.0 {
            format!("{:.1}K", k).replace(".0K", "K")
        } else {
            format!("{}K", k.round() as usize)
        }
    } else {
        n.to_string()
    }
}

/// Icon of the folder order button: which kind is listed on top.
fn paint_folder_order(ui: &Ui, c: Pos2, order: crate::tab::FolderOrder, color: Color32) {
    use crate::tab::FolderOrder;
    match order {
        FolderOrder::FoldersFirst => {
            paint_glyph(ui, c + Vec2::new(0.0, -3.0), glyph::FOLDER, 11.0, color);
            ui.painter().hline((c.x - 6.0)..=(c.x + 6.0), c.y + 5.0, Stroke::new(1.2_f32, color));
        }
        FolderOrder::FilesFirst => {
            paint_glyph(ui, c + Vec2::new(0.0, -3.0), glyph::PAGE, 11.0, color);
            ui.painter().hline((c.x - 6.0)..=(c.x + 6.0), c.y + 5.0, Stroke::new(1.2_f32, color));
        }
        FolderOrder::Mixed => {
            paint_glyph(ui, c + Vec2::new(-3.0, -2.0), glyph::PAGE, 10.0, color);
            paint_glyph(ui, c + Vec2::new(3.0, 2.0), glyph::FOLDER, 10.0, color);
        }
    }
}

/// How a panel's filter box looks (#654).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FilterLook {
    pub fill: Color32,
    /// The magnifier and the hint.
    pub dim: Color32,
}

/// The filter box `lit` (filtering, or typed in) looks as it always did.
/// Otherwise it is faint: half as far from the bar's color, its magnifier
/// and hint paler, so a listing filtered stands out.
pub(crate) fn filter_look(p: &Palette, lit: bool) -> FilterLook {
    match lit {
        true => FilterLook { fill: p.chrome, dim: p.text_dim },
        false => {
            let fill = p.bg.lerp_to_gamma(p.chrome, 0.5);
            FilterLook { fill, dim: fill.lerp_to_gamma(p.text_dim, 0.6) }
        }
    }
}
