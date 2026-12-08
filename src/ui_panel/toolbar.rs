//! The toolbar of a panel: its buttons and the breadcrumbs of the folder.

use super::*;

impl App {
    // ------------------------------------------------------------ toolbar

    pub(super) fn draw_toolbar(&mut self, ui: &mut Ui, pi: usize, r: Rect) {
        let p = self.pal;
        let round = self.opts.round_corners;
        let id = self.panels[pi].id;
        let mut tui = ui.new_child(egui::UiBuilder::new().max_rect(r.shrink2(Vec2::new(6.0, 1.0))).layout(egui::Layout::left_to_right(egui::Align::Center)).id_salt(("toolbar", id)));
        tui.spacing_mut().item_spacing.x = 2.0;
        let (can_back, can_fwd, can_up, path) = {
            let t = self.panels[pi].tab();
            (!t.back.is_empty(), !t.forward.is_empty(), !fsutil::is_this_pc(&t.path), t.path.clone())
        };
        let s = 28.0;
        if widgets::icon_button(&mut tui, &p, glyph::BACK, s, can_back, false, round).on_hover_text(tr("cmd.back")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Back));
        }
        if widgets::icon_button(&mut tui, &p, glyph::FORWARD, s, can_fwd, false, round).on_hover_text(tr("cmd.forward")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Forward));
        }
        if widgets::icon_button(&mut tui, &p, glyph::UP, s, can_up, false, round).on_hover_text(tr("cmd.up")).clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Cmd(Cmd::Up));
        }
        let hist = widgets::icon_button(&mut tui, &p, glyph::CHEVRON_DOWN, s, can_back || can_fwd, false, round);
        if hist.on_hover_text(tr("toolbar.history")).clicked() {
            self.acts.push(Act::Popup(Popup::History { panel: id, pos: tui.min_rect().right_bottom(), sel: 0 }));
        }
        separator(&tui, &p);
        // "Include subfolders" is in the panel menu (⋮), as in File Pilot's.
        let marked = self.is_bookmarked(&path);
        if widgets::icon_button(&mut tui, &p, if marked { glyph::STAR_FILLED } else { glyph::STAR }, s, can_up, false, round)
            .on_hover_text(tr("cmd.toggle_bookmark"))
            .clicked()
        {
            self.acts.push(Act::ToggleBookmarkPath(path.clone()));
        }
        separator(&tui, &p);

        let crumbs_left = tui.cursor().left();
        let more_rect = Rect::from_center_size(Pos2::new(r.right() - 20.0, r.center().y), Vec2::new(26.0, 26.0));
        let crumbs = Rect::from_min_max(Pos2::new(crumbs_left + 4.0, r.top() + 2.0), Pos2::new(more_rect.left() - 6.0, r.bottom() - 2.0));

        self.draw_crumbs(ui, pi, crumbs);

        // A toolbar taller than at the default font size (#538) keeps ⋮ in
        // its middle: its menu opens as far above the toolbar's bottom as
        // there, not over it (#544), as the history's does (below the row of
        // buttons, as high as the toolbar).
        let lower = (r.height() - crate::app::TOOLBAR_H) / 2.0;
        let mr = ui.interact(more_rect, ui.id().with(("more", id)), Sense::click());
        paint_icon_button(ui, &p, more_rect, &mr, '\u{0}', true, false, round);
        widgets::paint_more(ui, more_rect.center(), p.text);
        if mr.clicked() {
            self.acts.push(Act::ActivatePanel(id));
            self.acts.push(Act::Popup(Popup::PanelMenu { panel: id, pos: more_rect.left_bottom() + Vec2::new(0.0, lower), sel: 0 }));
        }
    }

    fn draw_crumbs(&mut self, ui: &mut Ui, pi: usize, area: Rect) {
        let p = self.pal;
        let id = self.panels[pi].id;
        let t = self.panels[pi].tab();
        let drives = self.drives.lock().unwrap_or_else(|e| e.into_inner()).clone();
        let segs = crumb_segments(&t.path, t.crumb_tail.as_deref(), self.opts.path_breadcrumbs, &drives);
        let font = FontId::proportional(self.font_px());
        let sep_w = 18.0;
        let widths: Vec<f32> = segs
            .iter()
            .map(|s| ui.painter().layout_no_wrap(s.label.clone(), font.clone(), p.text).size().x + 10.0)
            .collect();
        let mut start = 0;
        let total = |from: usize| widths[from..].iter().sum::<f32>() + sep_w * (widths.len() - from) as f32;
        while start + 1 < segs.len() && total(start) > area.width() {
            start += 1;
        }
        // Clicking the empty area opens the address bar.
        let bg = ui.interact(area, ui.id().with(("crumbs", id)), Sense::click());
        if bg.clicked() {
            self.acts.push(Act::Address(id));
        }
        let painter = ui.painter().with_clip_rect(area);
        let mut x = area.left();
        let last_current = segs.iter().rposition(|s| !s.tail).unwrap_or(0);
        for i in start..segs.len() {
            let s = &segs[i];
            let w = widths[i];
            let r = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(w, area.height()));
            let resp = ui.interact(r.intersect(area), ui.id().with(("crumb", id, i)), Sense::click());
            if resp.hovered() {
                painter.rect_filled(r.shrink2(Vec2::new(0.0, 2.0)), widgets::radius(self.opts.round_corners, 4), p.hover);
            }
            let color = if s.tail {
                p.icon_disabled
            } else if i == last_current {
                p.text
            } else {
                p.text_dim
            };
            painter.text(r.center(), Align2::CENTER_CENTER, &s.label, font.clone(), color);
            if resp.clicked() {
                self.acts.push(Act::Navigate(id, s.path.clone()));
            }
            if let Some(payload) = crate::tab::take_dropped_paths(&resp) {
                let mods = ui.input(|i| i.modifiers);
                self.acts.push(Act::ActivatePanel(id));
                self.acts.push(Act::Drop(payload.0.clone(), s.path.clone(), mods));
            }
            x += w;
            if i + 1 < segs.len() || !s.tail {
                let sr = Rect::from_min_size(Pos2::new(x, area.top()), Vec2::new(sep_w, area.height()));
                let sresp = ui.interact(sr.intersect(area), ui.id().with(("crumbsep", id, i)), Sense::click());
                if sresp.hovered() {
                    painter.rect_filled(sr.shrink2(Vec2::new(0.0, 2.0)), widgets::radius(self.opts.round_corners, 4), p.hover);
                }
                painter.text(sr.center(), Align2::CENTER_CENTER, glyph::CHEVRON_RIGHT_SMALL, crate::theme::icon_font(9.0), p.text_dim);
                if sresp.clicked() {
                    self.acts.push(Act::ActivatePanel(id));
                    self.acts.push(Act::Popup(Popup::Folder {
                        panel: id,
                        dir: s.path.clone(),
                        pos: sr.left_bottom(),
                        sel: 0,
                        items: if fsutil::is_this_pc(&s.path) {
                            crate::platform::drive_roots()
                        } else {
                            fsutil::list_subdirs(&s.path, self.opts.show_hidden)
                        },
                    }));
                }
                x += sep_w;
            }
        }
    }
}

fn separator(ui: &Ui, p: &Palette) {
    let x = ui.cursor().left() + 4.0;
    let r = ui.max_rect();
    ui.painter().vline(x, (r.center().y - 9.0)..=(r.center().y + 9.0), Stroke::new(1.0_f32, p.border));
}

struct Crumb {
    label: String,
    path: PathBuf,
    tail: bool,
}

/// "Label (E:)" for a drive's root, as in the sidebar; other roots as they are.
fn volume_label(root: &Path, drives: &[crate::platform::DriveInfo]) -> String {
    drives
        .iter()
        .find(|d| d.root == root || d.root.to_string_lossy().trim_end_matches('\\').eq_ignore_ascii_case(root.to_string_lossy().trim_end_matches('\\')))
        .map(|d| Entry::drive(d).name)
        .unwrap_or_else(|| fsutil::display_name(root))
}

fn crumb_segments(path: &Path, tail: Option<&Path>, show_tail: bool, drives: &[crate::platform::DriveInfo]) -> Vec<Crumb> {
    if fsutil::is_network(path) {
        return vec![Crumb { label: fsutil::display_name(path), path: path.to_path_buf(), tail: false }];
    }
    if fsutil::is_this_pc(path) {
        let mut v = vec![Crumb { label: fsutil::display_name(path), path: PathBuf::new(), tail: false }];
        if let (true, Some(t)) = (show_tail, tail) {
            let mut acc = Vec::new();
            for a in t.ancestors() {
                acc.push(a.to_path_buf());
            }
            for a in acc.into_iter().rev() {
                v.push(Crumb { label: fsutil::display_name(&a), path: a, tail: true });
            }
        }
        return v;
    }
    let full = match (show_tail, tail) {
        (true, Some(t)) if t.starts_with(path) => t.to_path_buf(),
        _ => path.to_path_buf(),
    };
    let mut ancestors: Vec<PathBuf> = full.ancestors().map(Path::to_path_buf).collect();
    ancestors.reverse();
    // As in File Pilot: "This PC › Volume (E:) › ..." (network shares start
    // at the share).
    let mut out = Vec::new();
    let unc = full.to_string_lossy().starts_with("\\\\");
    if !unc {
        out.push(Crumb { label: tr("place.this_pc"), path: PathBuf::new(), tail: false });
    } else {
        // A server alone reads as "\\NAS" with "\" above it: not a place.
        ancestors.retain(|a| fsutil::is_unc(a));
        // Computers are in Network (Linux is not).
        if !ancestors.first().is_some_and(|a| fsutil::is_wsl_root(a) || fsutil::unc_share_server(a).is_some_and(|s| fsutil::is_wsl_root(Path::new(&s)))) {
            let n = PathBuf::from(crate::shell::NETWORK);
            out.push(Crumb { label: fsutil::display_name(&n), path: n, tail: false });
        }
    }
    if let Some(server) = ancestors.first().and_then(|a| fsutil::unc_share_server(a)) {
        let sp = PathBuf::from(server);
        out.push(Crumb { label: fsutil::display_name(&sp), path: sp, tail: false });
    }
    for (k, a) in ancestors.into_iter().enumerate() {
        let is_tail = a.components().count() > path.components().count();
        let label = if k == 0 { volume_label(&a, drives) } else { fsutil::display_name(&a) };
        out.push(Crumb { label, path: a, tail: is_tail });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crumbs_start_at_this_pc_and_the_volume_and_keep_tail() {
        let drive = crate::platform::DriveInfo {
            root: PathBuf::from(r"E:\"),
            letter: 'E',
            label: "Data".into(),
            kind: crate::platform::DriveKind::Fixed,
            total: 0,
            free: 0,
        };
        let deep = PathBuf::from(r"E:\Projects\FileR\src");
        let segs = crumb_segments(Path::new(r"E:\Projects"), Some(&deep), true, &[drive]);
        let labels: Vec<&str> = segs.iter().map(|s| s.label.as_str()).collect();
        assert_eq!(labels[1..], ["Data (E:)", "Projects", "FileR", "src"]);
        assert!(segs[0].path.as_os_str().is_empty(), "This PC");
        assert_eq!(segs[1].path, PathBuf::from(r"E:\"));
        assert!(!segs[2].tail && segs[3].tail && segs[4].tail);
        // Without the history, up to the folder itself.
        let segs = crumb_segments(Path::new(r"E:\Projects"), Some(&deep), false, &[]);
        assert_eq!(segs.len(), 3);
    }
}
