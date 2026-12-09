//! Dialogs over the middle of the window, and the message at its bottom.

use super::*;

/// How long (in seconds) a dialog coming up unasked, or in place of
/// another, does not take what is pressed (see `Settle`): longer than a
/// double click takes.
const DIALOG_SETTLE: f64 = 0.5;

/// What a dialog does not take for `DIALOG_SETTLE` as it comes up: meant
/// for what was there before (a button clicked twice, a row), a click or a
/// key would answer what came under the pointer or the focus (#575). One
/// asked for (by a key, a menu, a button) takes them at once, as ever.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Settle {
    /// Asked for: no click only as it comes up in place of another dialog
    /// (that one answered, or one in front of it gone).
    Asked,
    /// Coming up unasked, or changing as it is answered: no click.
    Clicks,
    /// Coming up unasked, at a moment not chosen, with what cannot be undone
    /// among its buttons: no click, nor Enter, Space or Escape (taken, to
    /// go nowhere else).
    Keys,
}

/// What a job cut short was copying or moving into `place`: the names of
/// its first items, and how many more there were.
fn unfinished_items(place: &crate::ops::unfinished::Place) -> String {
    let mut names = place.names.join(", ");
    let more = place.count.saturating_sub(place.names.len());
    if more > 0 {
        names = trf("unfinished.more", &[("names", &names), ("count", &more)]);
    }
    trf(if place.moving { "unfinished.moving" } else { "unfinished.copying" }, &[("names", &names)])
}

/// Why the Recycle Bin did not take `paths` (`code` the first's): in words
/// when FileR did not hand the first to it for its name, a device's (`nul`)
/// or one ending in a dot or a space (`x.`, see `fsutil::win32_alters`,
/// #583, #608); else its code.
fn not_trashed_why(paths: &[PathBuf], code: &str) -> String {
    match paths.first().and_then(|p| fsutil::altered_name(p)) {
        Some(name) => {
            let key = if fsutil::device_alone(name) { "confirm.not_trashed_device" } else { "confirm.not_trashed_trailing" };
            trf(key, &[("name", &name.to_string_lossy())])
        }
        None => trf("confirm.not_trashed_code", &[("code", &code)]),
    }
}

impl App {
    // ------------------------------------------------------------ dialogs

    /// The keyboard focus among the buttons of the dialog `key` (`enabled`
    /// each): it starts on `default`; Left/Right and Tab/Shift+Tab move it,
    /// wrapping round, past disabled buttons. Returns it, whether Enter
    /// or Space pressed it, whether a click is not taken, and whether
    /// Escape is not: the dialog only just come up, as `settle` says (#575).
    fn dialog_focus(&mut self, ctx: &Context, key: egui::Id, enabled: &[bool], default: usize, settle: Settle) -> (usize, bool, bool, bool) {
        let (pass, window, now) = (ctx.cumulative_pass_nr(), ctx.viewport_id(), ctx.input(|i| i.time));
        let last = self.overlay.dialog_focus.filter(|d| d.window == window && d.pass + 1 >= pass);
        let (mut at, since, in_place) = match last {
            Some(d) if d.key == key => (d.at, d.since, d.in_place),
            // Another dialog drawn on the pass before: this one comes up in
            // its place.
            other => (default, now, other.is_some()),
        };
        let n = enabled.len();
        let step = |from: usize, back: bool| {
            let mut i = from;
            for _ in 0..n {
                i = if back { (i + n - 1) % n } else { (i + 1) % n };
                if enabled[i] {
                    return i;
                }
            }
            from
        };
        let (back, forward, press) = ctx.input_mut(|i| {
            let back = i.consume_key(Modifiers::SHIFT, Key::Tab) | i.consume_key(Modifiers::NONE, Key::ArrowLeft);
            let forward = i.consume_key(Modifiers::NONE, Key::Tab) | i.consume_key(Modifiers::NONE, Key::ArrowRight);
            let press = i.consume_key(Modifiers::NONE, Key::Enter) | i.consume_key(Modifiers::NONE, Key::Space);
            (back, forward, press)
        });
        if enabled.get(at) != Some(&true) {
            at = step(at, false);
        }
        if back {
            at = step(at, true);
        }
        if forward {
            at = step(at, false);
        }
        self.overlay.dialog_focus = Some(crate::overlay::DialogFocus { key, at, window, pass, since, in_place });
        let settling = now - since < DIALOG_SETTLE;
        let no_click = settling && (settle != Settle::Asked || in_place);
        let no_key = settling && settle == Settle::Keys;
        (at, press && enabled.get(at) == Some(&true) && !no_key, no_click, no_key)
    }

    /// A dialog of a title, a message and a row of buttons, over the middle
    /// of the window. The keys move among the buttons (`dialog_focus`, from
    /// `default`); Escape chooses the last one (the one that gives up).
    /// Just come up, it may take no click, nor Enter, Space or Escape, as
    /// `settle` says. `more` draws what goes under the message. Returns the
    /// button chosen.
    #[allow(clippy::too_many_arguments)]
    fn button_dialog(&mut self, ctx: &Context, id: &str, key: egui::Id, title: &str, msg: &str, buttons: &[String], default: usize, settle: Settle, more: impl FnOnce(&mut egui::Ui)) -> Option<usize> {
        let p = self.pal;
        let title_px = self.font_px() * 1.15;
        let mut chosen = None;
        let (focus, press, no_click, no_key) = self.dialog_focus(ctx, key, &vec![true; buttons.len()], default, settle);
        if press {
            chosen = Some(focus);
        }
        let screen = ctx.screen_rect();
        dialog_frame(ctx, id, &p, self.opts.round_corners, |ui| {
            ui.set_max_width((screen.width() - 80.0).min(460.0));
            ui.label(egui::RichText::new(title).color(p.text).size(title_px));
            ui.add_space(6.0);
            ui.label(msg);
            more(ui);
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for (i, b) in buttons.iter().enumerate() {
                    if ui.add(dialog_button(&p, b, i == focus)).clicked() && !no_click {
                        chosen = Some(i);
                    }
                }
            });
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) && !no_key {
            chosen = Some(buttons.len() - 1);
        }
        chosen
    }

    pub fn draw_confirm(&mut self, ctx: &Context) {
        let Some(c) = &self.overlay.confirm else { return };
        let p = self.pal;
        let bm_node = c.bookmark.as_deref().and_then(|at| crate::bookmarks::get(self.bm_tree(), at)).cloned();
        let msg = if let Some(node) = &bm_node {
            match node {
                crate::bookmarks::Bm::Path(b) => trf("confirm.bookmark_one", &[("name", &b.label())]),
                crate::bookmarks::Bm::Folder { name, items, .. } => {
                    trf("confirm.bookmark_folder", &[("name", name), ("count", &crate::bookmarks::flatten(items).len())])
                }
            }
        } else if c.not_trashed.is_some() {
            if c.paths.len() == 1 {
                trf("confirm.not_trashed_one", &[("name", &fsutil::display_name(&c.paths[0]))])
            } else {
                trf("confirm.not_trashed_many", &[("count", &c.paths.len())])
            }
        } else if c.paths.len() == 1 {
            let name = fsutil::display_name(&c.paths[0]);
            trf(if c.permanent { "confirm.delete_one" } else { "confirm.trash_one" }, &[("name", &name)])
        } else {
            trf(if c.permanent { "confirm.delete_many" } else { "confirm.trash_many" }, &[("count", &c.paths.len())])
        };
        let permanent = c.permanent;
        let why = c.not_trashed.as_deref().map(|code| not_trashed_why(&c.paths, code));
        // Asked whether to delete for good what the Recycle Bin refused, in
        // place of the question about the same files (answered, the Recycle
        // Bin refusing at once): a question of its own, just come up (#575).
        let key = egui::Id::new(("confirm", c.paths.len(), c.paths.first().cloned(), c.bookmark.is_some(), c.permanent, c.not_trashed.is_some()));
        let buttons = [tr("common.ok"), tr("common.cancel")];
        // What the Recycle Bin refused, asked as FileR closes: it comes up in
        // place of the dialog about closing, the keys meant for that; Enter
        // pressed again does not delete for good (#560).
        let default = if c.not_trashed.is_some() && self.overlay.jobs_close.is_some() { 1 } else { 0 };
        // Asked as the job ends, at a moment not chosen: a click or Enter
        // meant for a row does not delete for good (#575). Asked for (Delete,
        // the menu), it takes them at once.
        let settle = if c.not_trashed.is_some() { Settle::Keys } else { Settle::Asked };
        let result = self
            .button_dialog(ctx, "confirm", key, &tr("confirm.title"), &msg, &buttons, default, settle, |ui| {
                if let Some(why) = &why {
                    ui.colored_label(p.text_dim, why);
                }
                if permanent {
                    ui.colored_label(p.danger, tr("confirm.irreversible"));
                }
            })
            .map(|i| i == 0);
        if let Some(ok) = result {
            ctx.request_repaint();
            let c = self.overlay.confirm.take().unwrap();
            if let Some(at) = c.bookmark {
                if ok {
                    self.bookmark_op(crate::app::BmOp::Remove(at));
                }
            } else if ok {
                let kind = if c.permanent { OpKind::Delete } else { OpKind::Trash };
                if c.not_trashed.is_some() {
                    self.start_job_asked(kind, c.paths, None);
                } else {
                    self.start_job(kind, c.paths, None);
                }
            }
        }
    }

    /// Asks what to do with an item whose name is already in the folder it
    /// is copied or moved to: overwrite (merge a folder), keep both, skip,
    /// or cancel the whole operation.
    pub fn draw_clash(&mut self, ctx: &Context) {
        let Some((job, c)) = self.jobs.iter().enumerate().find_map(|(i, j)| j.clash().map(|c| (i, c))) else { return };
        let p = self.pal;
        let name = fsutil::display_name(&c.target);
        let dir = c.target.parent().map(fsutil::display_name).unwrap_or_default();
        let msg = if let Some(other) = &c.chosen {
            let other = other.display().to_string();
            let key = if c.src_dir && c.target_dir {
                "clash.chosen_folder"
            } else if c.can_overwrite() {
                "clash.chosen"
            } else {
                "clash.chosen_other_kind"
            };
            trf(key, &[("name", &name), ("dir", &dir), ("other", &other)])
        } else if c.src_dir && c.target_dir {
            trf("clash.folder", &[("name", &name), ("dir", &dir)])
        } else if c.can_overwrite() {
            trf("clash.file", &[("name", &name), ("dir", &dir)])
        } else {
            trf("clash.other_kind", &[("name", &name), ("dir", &dir)])
        };
        let describe = |file: Option<(u64, Option<std::time::SystemTime>)>| -> Option<String> {
            let (len, modified) = file?;
            Some(format!("{}  {}", fsutil::format_size(len), modified.map(fsutil::format_time).unwrap_or_default()))
        };
        let details = [("clash.source", describe(c.src_file)), (if c.chosen.is_some() { "clash.chosen_item" } else { "clash.existing" }, describe(c.target_file))];
        let overwrite_label = tr(if c.src_dir && c.target_dir { "clash.merge" } else { "clash.overwrite" });
        use crate::ops::Choice;
        // The operation's only file: skipping it would be cancelling.
        let mut buttons = vec![(overwrite_label, Some(Choice::Overwrite)), (tr("clash.keep_both"), Some(Choice::KeepBoth))];
        if !c.alone {
            buttons.push((tr("clash.skip"), Some(Choice::Skip)));
        }
        buttons.push((tr("common.cancel"), None));
        let enabled: Vec<bool> = buttons.iter().map(|(_, choice)| *choice != Some(Choice::Overwrite) || c.can_overwrite()).collect();
        let mut result: Option<Option<Choice>> = None;
        // Asked as the job comes to the name, at a moment not chosen: a
        // click or Enter meant for a row does not overwrite, nor Escape
        // meant for the filter cancel the job (#575).
        let (focus, press, no_click, no_key) = self.dialog_focus(ctx, egui::Id::new(("clash", &c.target)), &enabled, 0, Settle::Keys);
        if press {
            result = Some(buttons[focus].1);
        }
        let mut all = self.overlay.clash_all;
        let screen = ctx.screen_rect();
        dialog_frame(ctx, "clash", &p, self.opts.round_corners, |ui| {
                ui.set_max_width((screen.width() - 80.0).min(480.0));
                ui.label(egui::RichText::new(tr("clash.title")).color(p.text).size(self.font_px() * 1.15));
                ui.add_space(6.0);
                ui.label(&msg);
                for (key, d) in &details {
                    if let Some(d) = d {
                        ui.colored_label(p.text_dim, format!("{}: {d}", tr(key)));
                    }
                }
                if c.more {
                    ui.add_space(6.0);
                    let label = ui.painter().layout_no_wrap(tr("clash.all"), FontId::proportional(self.font_px()), p.text);
                    let (r, resp) = ui.allocate_exact_size(Vec2::new(label.size().x + 26.0, label.size().y.max(18.0) + 4.0), Sense::click());
                    widgets::paint_check(ui, &p, Rect::from_center_size(Pos2::new(r.left() + 8.0, r.center().y), Vec2::splat(14.0)), all);
                    ui.painter().galley(Pos2::new(r.left() + 24.0, r.center().y - label.size().y / 2.0), label, p.text);
                    if resp.clicked() && !no_click {
                        all = !all;
                    }
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    for (i, (label, choice)) in buttons.iter().enumerate() {
                        if ui.add_enabled(enabled[i], dialog_button(&p, label, i == focus)).clicked() && !no_click {
                            result = Some(*choice);
                        }
                    }
                });
        });
        self.overlay.clash_all = all;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) && !no_key {
            result = Some(None);
        }
        match result {
            Some(Some(choice)) => self.jobs[job].answer(choice, all && c.more),
            Some(None) => self.jobs[job].cancel.store(true, std::sync::atomic::Ordering::Relaxed),
            None => return,
        }
        // The next question starts unticked.
        self.overlay.clash_all = false;
        ctx.request_repaint();
    }

    /// Edits a bookmark: the name shown (empty: the folder's or file's
    /// own), its path and the command-line arguments a file is opened with.
    pub(super) fn bookmark_edit_dialog(&mut self, ctx: &Context, at: crate::bookmarks::BmPath, mut edit: crate::app::BmEdit) -> Option<Popup> {
        let p = self.pal;
        let screen = ctx.screen_rect();
        let mut result = None;
        let width = (screen.width() - 80.0).clamp(280.0, 460.0);
        dialog_frame(ctx, "bookmark_edit", &p, self.opts.round_corners, |ui| {
                ui.set_width(width);
                ui.label(egui::RichText::new(tr("bookmarks.edit_title")).color(p.text).size(self.font_px() * 1.15));
                ui.add_space(8.0);
                let field = |ui: &mut egui::Ui, label: &str, text: &mut String, hint: &str| {
                    ui.label(egui::RichText::new(label).color(p.text_dim));
                    let te = ui.add(
                        egui::TextEdit::singleline(text)
                            .hint_text(egui::RichText::new(hint).color(p.text_dim))
                            .background_color(p.bg)
                            .margin(egui::Margin::symmetric(6, 4))
                            .desired_width(width),
                    );
                    widgets::edit_menu(&te, text, true);
                    ui.add_space(6.0);
                    te
                };
                // Empty: the folder's or file's own name (shown as
                // the hint), which follows the path.
                let own = fsutil::display_name(std::path::Path::new(edit.path.trim().trim_matches('"')));
                let name = field(ui, &tr("bookmarks.edit_name"), &mut edit.name, &own);
                if edit.focus {
                    // The whole name is chosen, as when renaming.
                    name.request_focus();
                    let id = name.id;
                    if let Some(mut state) = egui::TextEdit::load_state(ui.ctx(), id) {
                        let n = edit.name.chars().count();
                        state.cursor.set_char_range(Some(egui::text::CCursorRange::two(egui::text::CCursor::new(0), egui::text::CCursor::new(n))));
                        state.store(ui.ctx(), id);
                    }
                    edit.focus = false;
                } else if edit.refocus {
                    name.request_focus();
                    edit.refocus = false;
                }
                ui.add_space(-4.0);
                ui.label(egui::RichText::new(tr("bookmarks.edit_name_note")).color(p.text_dim).size(self.font_px() * 0.85));
                ui.add_space(6.0);
                field(ui, &tr("bookmarks.edit_path"), &mut edit.path, "");
                field(ui, &tr("bookmarks.edit_args"), &mut edit.args, &tr("bookmarks.edit_args_hint"));
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    if ui.add(egui::Button::new(egui::RichText::new(tr("common.ok")).color(Color32::WHITE)).fill(p.accent).min_size(Vec2::new(90.0, 28.0))).clicked() {
                        result = Some(true);
                    }
                    if ui.add(egui::Button::new(tr("common.cancel")).min_size(Vec2::new(90.0, 28.0))).clicked() {
                        result = Some(false);
                    }
                });
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter)) {
            result = Some(true);
        }
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            result = Some(false);
        }
        match result {
            Some(true) => {
                let path = edit.path.trim().trim_matches('"').trim();
                if path.is_empty() {
                    self.toast(tr("bookmarks.edit_no_path"), true);
                    return Some(Popup::BookmarkEdit { at, edit });
                }
                let mut link = crate::bookmarks::Link::new(PathBuf::from(path));
                link.set_name(&edit.name);
                link.args = edit.args.trim().to_string();
                self.bookmark_op(crate::app::BmOp::SetLink(at, link));
                None
            }
            Some(false) => None,
            None => Some(Popup::BookmarkEdit { at, edit }),
        }
    }

    /// Offers a newer release: update and restart, or later.
    pub fn draw_update(&mut self, ctx: &Context) {
        let Some(rel) = &self.updater.offer else { return };
        let p = self.pal;
        let msg = trf("update.offer", &[("version", &rel.version), ("current", &crate::update::current())]);
        let page = rel.page.clone();
        let key = egui::Id::new(("update_offer", &rel.version));
        let buttons = [tr("update.now"), tr("update.later")];
        let result = self
            .button_dialog(ctx, "update_offer", key, &tr("update.title"), &msg, &buttons, 0, Settle::Clicks, |ui| {
                if ui.link(egui::RichText::new(tr("update.notes")).color(p.highlight)).clicked() {
                    crate::update::open_page(&page);
                }
            })
            .map(|i| i == 0);
        if let Some(ok) = result {
            let rel = self.updater.offer.take().unwrap();
            if ok {
                self.start_update(rel);
            }
        }
    }

    /// The copies and moves cut short as FileR last ended (#561): where each
    /// was writing, what it copied or moved there, whether the folder is
    /// gone (deleted, or its drive not there; not yet looked at, it shows as
    /// it is), and where a move took its items from (part may be left
    /// there); those whose records do not read, as not known where (those
    /// alone: as maybe cut short, the title too). "Open"
    /// shows a folder in a new tab of the window it shows in, the dialog
    /// staying for the others; "Close" (and Escape) forgets them, not to be
    /// told again. The focus starts on the first "Open"; moved by the keys,
    /// the list scrolls to it.
    pub fn draw_unfinished(&mut self, ctx: &Context) {
        let Some(found) = &self.overlay.unfinished else { return };
        let (places, unknown) = (found.places.clone(), found.unknown);
        // What each "Open" opens, in their order.
        let opens: Vec<std::path::PathBuf> = places.iter().flat_map(|pl| std::iter::once(pl.dest.clone()).chain(pl.from.iter().cloned())).collect();
        let p = self.pal;
        let close = opens.len();
        let key = egui::Id::new("unfinished");
        let before = self.overlay.dialog_focus.filter(|d| d.key == key).map(|d| d.at);
        // Comes up as the records are read after FileR starts, at a moment
        // not chosen: a click, Enter or Escape meant for what was there
        // does not forget them (#575).
        let (focus, press, no_click, no_key) = self.dialog_focus(ctx, key, &vec![true; close + 1], 0, Settle::Keys);
        let moved = before.is_some_and(|b| b != focus);
        let mut chosen = press.then_some(focus);
        let title_px = self.font_px() * 1.15;
        let screen = ctx.screen_rect();
        dialog_frame(ctx, "unfinished", &p, self.opts.round_corners, |ui| {
            ui.set_max_width((screen.width() - 80.0).min(520.0));
            let (title, message) = if places.is_empty() { ("unfinished.title_unknown", "unfinished.unknown_only") } else { ("unfinished.title", "unfinished.message") };
            ui.label(egui::RichText::new(tr(title)).color(p.text).size(title_px));
            ui.add_space(6.0);
            ui.label(tr(message));
            ui.add_space(8.0);
            let mut open = |ui: &mut egui::Ui, i: usize| {
                let r = ui.add(dialog_button(&p, &tr("unfinished.open"), i == focus));
                if r.clicked() && !no_click {
                    chosen = Some(i);
                }
                if moved && i == focus {
                    r.scroll_to_me(None);
                }
            };
            egui::ScrollArea::vertical().max_height(screen.height() * 0.5).show(ui, |ui| {
                let mut i = 0;
                for place in &places {
                    ui.horizontal(|ui| {
                        open(ui, i);
                        ui.vertical(|ui| {
                            ui.label(egui::RichText::new(place.dest.display().to_string()).color(p.text));
                            ui.colored_label(p.text_dim, unfinished_items(place));
                            if place.there.get() == Some(&false) {
                                ui.colored_label(p.danger, tr("unfinished.gone"));
                            }
                        });
                    });
                    i += 1;
                    for from in &place.from {
                        ui.horizontal(|ui| {
                            open(ui, i);
                            ui.vertical(|ui| {
                                ui.colored_label(p.text_dim, tr("unfinished.from"));
                                ui.label(egui::RichText::new(from.display().to_string()).color(p.text));
                            });
                        });
                        i += 1;
                    }
                    ui.add_space(4.0);
                }
            });
            if unknown > 0 && !places.is_empty() {
                ui.add_space(4.0);
                ui.label(tr("unfinished.unknown"));
            }
            ui.add_space(10.0);
            if ui.add(dialog_button(&p, &tr("unfinished.close"), focus == close)).clicked() && !no_click {
                chosen = Some(close);
            }
        });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) && !no_key {
            chosen = Some(close);
        }
        match chosen {
            Some(i) if i < close => self.open_tab_in(self.active_panel, opens[i].clone()),
            Some(_) => {
                if let Some(found) = self.overlay.unfinished.take() {
                    found.forget();
                }
            }
            None => return,
        }
        ctx.request_repaint();
    }

    /// Google Drive needs Google Drive for desktop: install it (winget or
    /// the download page) or start it.
    pub fn draw_gdrive_prompt(&mut self, ctx: &Context) {
        use crate::app::GdrivePrompt;
        let Some((prompt, _)) = self.overlay.gdrive_prompt.clone() else { return };
        let (msg, buttons): (String, Vec<String>) = match &prompt {
            GdrivePrompt::NotInstalled => (tr("gdrive.not_installed"), vec![tr("gdrive.install_winget"), tr("gdrive.download_page"), tr("gdrive.close")]),
            GdrivePrompt::NotRunning(_) => (tr("gdrive.not_running"), vec![tr("gdrive.launch"), tr("gdrive.close")]),
            GdrivePrompt::Uninstall => (tr("gdrive.uninstall_confirm"), vec![tr("gdrive.uninstall"), tr("common.cancel")]),
        };
        // Uninstalling cannot be undone: the focus starts on Cancel.
        let default = if prompt == GdrivePrompt::Uninstall { buttons.len() - 1 } else { 0 };
        let key = egui::Id::new(("gdrive_prompt", &msg));
        let chosen = self.button_dialog(ctx, "gdrive_prompt", key, &tr("place.gdrive"), &msg, &buttons, default, Settle::Asked, |_| {});
        let Some(i) = chosen else { return };
        self.overlay.gdrive_prompt = None;
        match (&prompt, i) {
            (GdrivePrompt::NotInstalled, 0) => match crate::gdrive_desktop::install() {
                Ok(()) => self.toast(tr("gdrive.installing"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            (GdrivePrompt::NotInstalled, 1) => crate::update::open_page(crate::gdrive_desktop::DOWNLOAD_PAGE),
            (GdrivePrompt::Uninstall, 0) => match crate::gdrive_desktop::uninstall() {
                Ok(()) => self.toast(tr("gdrive.uninstalling"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            (GdrivePrompt::NotRunning(exe), 0) => match crate::gdrive_desktop::launch(exe) {
                Ok(()) => self.toast(tr("gdrive.launched"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            _ => {}
        }
    }

    /// A window with locked tabs is closing while other windows stay: move
    /// the tabs to another window, close without them, or keep the window.
    pub fn draw_close_prompt(&mut self, ctx: &Context) {
        let Some(vid) = self.overlay.close_prompt else { return };
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let count: usize = ids.iter().filter_map(|id| self.panel(*id)).map(|pn| pn.tabs.iter().filter(|t| t.locked).count()).sum();
        let msg = trf("close_locked.message", &[("count", &count)]);
        let buttons = [tr("close_locked.carry"), tr("close_locked.discard"), tr("common.cancel")];
        let key = egui::Id::new(("close_prompt", vid));
        let chosen = self.button_dialog(ctx, "close_prompt", key, &tr("close_locked.title"), &msg, &buttons, 0, Settle::Asked, |_| {});
        let Some(i) = chosen else { return };
        self.overlay.close_prompt = None;
        if i < 2 {
            self.close_request = Some((vid, i == 0));
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// FileR closing while jobs run (#553): close once they are done,
    /// cancel them and close, or not close. Then, while it waits for them,
    /// not close, cancel them, or close now; while they clean up, not close
    /// or close now. Closing now is asked first, saying what may be left
    /// (#560); the focus starts on going back. Done with errors, close or
    /// not. Escape never closes (asked whether to close now, it goes back
    /// to waiting); a click just as it comes up or changes, or comes up
    /// again after what a job asked (`DIALOG_SETTLE`, #575), is not taken:
    /// meant for what was there before (a button clicked twice), it would
    /// answer what came under the pointer (cancel the jobs, say, where
    /// "Close When Done" was with a larger font).
    pub fn draw_jobs_close(&mut self, ctx: &Context) {
        use crate::overlay::{CloseAnswer, CloseStage};
        let Some(c) = &self.overlay.jobs_close else { return };
        let dialog = c.dialog();
        let doing = self.end_held_for().unwrap_or_default();
        let (msg, answers, default) = match c.stage {
            // Only deleting: nothing is left half written.
            _ if c.now_asked => (tr(if c.now_deleting { "close_jobs.now_asked_delete" } else { "close_jobs.now_asked" }), vec![CloseAnswer::NowConfirmed, CloseAnswer::Back], 1),
            CloseStage::Asked => (trf("close_jobs.asked", &[("doing", &doing)]), vec![CloseAnswer::Wait, CloseAnswer::Cancel, CloseAnswer::Keep], 0),
            // Not cancelling them where "Close When Done" was (clicked
            // twice), nor by Enter pressed again.
            CloseStage::Waiting => (trf("close_jobs.waiting", &[("doing", &doing)]), vec![CloseAnswer::Keep, CloseAnswer::Cancel, CloseAnswer::Now], 0),
            CloseStage::Cancelling => (tr("close_jobs.cancelling"), vec![CloseAnswer::Keep, CloseAnswer::Now], 0),
            CloseStage::Failed => {
                let first = c.errors.first().cloned().unwrap_or_default();
                (trf("close_jobs.failed", &[("count", &c.errors.len()), ("first", &first)]), vec![CloseAnswer::Close, CloseAnswer::Keep], 0)
            }
            // Ending on the main window's next frame: nothing is asked.
            CloseStage::Ending => return,
        };
        let buttons: Vec<String> = answers
            .iter()
            .map(|a| {
                tr(match a {
                    CloseAnswer::Wait => "close_jobs.wait",
                    CloseAnswer::Cancel => "close_jobs.cancel",
                    CloseAnswer::Close | CloseAnswer::NowConfirmed => "close_jobs.close",
                    CloseAnswer::Keep => "close_jobs.keep",
                    CloseAnswer::Now => "close_jobs.now",
                    CloseAnswer::Back => "close_jobs.back",
                })
            })
            .collect();
        let key = egui::Id::new(("jobs_close", dialog));
        // Escape does not close FileR, whichever button is last.
        let escape = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
        let chosen = self.button_dialog(ctx, "jobs_close", key, &tr("close_jobs.title"), &msg, &buttons, default, Settle::Clicks, |_| {});
        if escape {
            self.answer_jobs_close(if dialog.1 { CloseAnswer::Back } else { CloseAnswer::Keep });
        } else if let Some(i) = chosen {
            self.answer_jobs_close(answers[i]);
        }
    }

    pub fn draw_toast(&mut self, ctx: &Context) {
        let Some((msg, err, _)) = &self.overlay.toast else { return };
        let p = self.pal;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("toast"))
            .order(egui::Order::Tooltip)
            .anchor(Align2::CENTER_BOTTOM, Vec2::new(0.0, -50.0))
            .interactable(false)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, if *err { p.danger } else { p.border }))
                    .corner_radius(widgets::radius(self.opts.round_corners, 6))
                    .inner_margin(egui::Margin::symmetric(14, 8))
                    .show(ui, |ui| {
                        ui.set_max_width(screen.width() * 0.7);
                        ui.label(egui::RichText::new(msg).color(if *err { p.danger } else { p.text }));
                    });
            });
    }
}
