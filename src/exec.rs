//! Running a command (from a key, the palette or a menu), by its kind.

use crate::app::{App, BmOp, Confirm, GdrivePrompt, GoNav, Popup};
use crate::commands::{self, Cmd};
use crate::fsutil;
use crate::i18n::{tr, trf};
use crate::input::FocusStop;
use crate::ops::OpKind;
use crate::palette::PaletteState;
use crate::platform;
use crate::settings::{Options, ViewMode};
use crate::tab::{SortKey, Tab};
use egui::Pos2;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

impl App {
    pub fn exec(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::OpenFileExplorer | Cmd::OpenConsole | Cmd::Properties | Cmd::ContextMenu | Cmd::Copy | Cmd::Cut | Cmd::Paste | Cmd::Delete | Cmd::DeletePermanently | Cmd::Rename | Cmd::NewFolder | Cmd::CopyPath | Cmd::ToggleBookmark | Cmd::BookmarkSelection => self.exec_files(cmd),
            Cmd::Activate | Cmd::ToggleCursorSelection | Cmd::OpenInNewTab | Cmd::OpenInRightSplit | Cmd::OpenInBottomSplit | Cmd::OpenInNewWindow | Cmd::TreeOpen | Cmd::TreeOpenAll | Cmd::TreeClose | Cmd::FolderDropdown | Cmd::TypesDropdown | Cmd::Back | Cmd::Forward | Cmd::Up | Cmd::AddressBar | Cmd::FocusFilter | Cmd::SelectAll | Cmd::Refresh | Cmd::ScrollSelectUp | Cmd::ScrollSelectDown | Cmd::SelectFirst | Cmd::SelectLast => self.exec_navigate(cmd),
            Cmd::ToggleSubfolders | Cmd::ToggleInspector | Cmd::ToggleInspectorLayout | Cmd::ToggleExtensions | Cmd::ToggleHidden | Cmd::ToggleSystem | Cmd::ViewDetails | Cmd::ViewTree | Cmd::ViewList | Cmd::ViewMediumIcons | Cmd::ViewLargeIcons | Cmd::ViewXlIcons | Cmd::ZoomIn | Cmd::ZoomOut | Cmd::CycleFoldersOrder | Cmd::ToggleFolders | Cmd::ToggleFiles | Cmd::SizeAllColumnsToFit | Cmd::ResetView | Cmd::SetDefaultView | Cmd::ResetDefaultView | Cmd::ClearFolderViews | Cmd::SortName | Cmd::SortType | Cmd::SortModified | Cmd::SortSize | Cmd::SortReverse | Cmd::ResetFontSize | Cmd::FontSizeUp | Cmd::FontSizeDown => self.exec_view(cmd),
            Cmd::SplitRight | Cmd::SplitBottom | Cmd::NewTab | Cmd::CloseTab | Cmd::NextPanel | Cmd::PrevPanel | Cmd::PanelLeft | Cmd::PanelRight | Cmd::PanelAbove | Cmd::PanelBelow | Cmd::ClosePanel | Cmd::NextTab | Cmd::PrevTab | Cmd::ShiftTabLeft | Cmd::ShiftTabRight | Cmd::TabMenu | Cmd::DuplicateTab | Cmd::NewWindow | Cmd::DuplicateTabNewWindow | Cmd::CloseOtherTabs | Cmd::CloseLeftTabs | Cmd::CloseRightTabs | Cmd::CloseAllTabs | Cmd::ReopenClosedTab | Cmd::ToggleTabLock | Cmd::SelectTab(_) | Cmd::CloseWindow | Cmd::Quit | Cmd::MinimizeWindow | Cmd::ToggleFullscreen | Cmd::ToggleQuickAccess => self.exec_layout(cmd),
            Cmd::Options | Cmd::GoTo | Cmd::Commands | Cmd::OpenConfigFolder | Cmd::CheckUpdates | Cmd::GoogleDrive | Cmd::QuitGoogleDrive | Cmd::UninstallGoogleDrive => self.exec_app(cmd),
        }
    }

    /// Commands on the chosen items as files: the clipboard, deleting,
    /// renaming, new folders, bookmarks, the shell.
    fn exec_files(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::OpenFileExplorer => {
                let p = self.tab().path.clone();
                if self.shell_may_take([p.as_path()]) {
                    platform::open_in_explorer(&p);
                }
            }
            Cmd::OpenConsole => {
                let p = self.tab().path.clone();
                if !fsutil::is_this_pc(&p) && self.shell_may_take([p.as_path()]) {
                    platform::open_terminal(&p);
                }
            }
            Cmd::Properties => {
                let target = self.tab().targets().first().cloned().unwrap_or_else(|| self.tab().path.clone());
                if self.shell_may_take([target.as_path()]) {
                    self.menus.properties(target);
                }
            }
            Cmd::ContextMenu => {
                let bg = self.tab().targets().is_empty();
                self.open_context_menu(self.active_panel, bg);
            }
            Cmd::Copy | Cmd::Cut => {
                let paths = self.tab().targets();
                self.set_clipboard(paths, cmd == Cmd::Cut);
            }
            // With the subfolders included, into the folder shown (as a drop
            // on the listing does).
            Cmd::Paste => {
                let dir = self.tab().path.clone();
                if !fsutil::is_this_pc(&dir) {
                    self.paste(dir);
                }
            }
            // Delete in the sidebar removes the chosen bookmark or folder
            // (with what it holds, as "Delete Folder" in its menu).
            Cmd::Delete | Cmd::DeletePermanently if self.side_focus => {
                if let Some(at) = self.bm_selected() {
                    self.ask_remove_bookmark(at);
                }
            }
            Cmd::Delete | Cmd::DeletePermanently => {
                let paths = self.tab().targets();
                let permanent = cmd == Cmd::DeletePermanently;
                if paths.is_empty() || fsutil::is_this_pc(&self.tab().path) {
                    return;
                }
                if permanent || self.opts.confirm_delete {
                    self.open_confirm(Confirm { paths, permanent, bookmark: None, not_trashed: None });
                } else {
                    self.start_job(OpKind::Trash, paths, None);
                }
            }
            Cmd::Rename if self.side_focus => {
                if let Some(at) = self.bm_selected() {
                    self.bookmark_op(BmOp::StartRename(at));
                }
            }
            Cmd::Rename => self.tab_mut().start_rename(),
            Cmd::NewFolder => {
                let dir = self.tab().path.clone();
                if fsutil::is_this_pc(&dir) {
                    return;
                }
                let target = fsutil::unique_target(&dir, &tr("newfolder.name"), true);
                match std::fs::create_dir(fsutil::verbatim(&target)) {
                    Ok(()) => self.tab_mut().reload_and_select(target, true),
                    Err(e) => self.toast(trf("error.create_folder", &[("error", &e)]), true),
                }
            }
            Cmd::CopyPath => {
                let mut paths = self.tab().targets();
                if paths.is_empty() {
                    paths.push(self.tab().path.clone());
                }
                let text = paths.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\r\n");
                self.ctx.copy_text(text);
                self.toast(trf("status.path_copied", &[("count", &paths.len())]), false);
            }
            Cmd::ToggleBookmark => {
                let p = self.tab().path.clone();
                self.toggle_bookmark(p);
            }
            // The chosen folders and files (those already there stay where
            // they are).
            Cmd::BookmarkSelection => {
                let paths = self.tab().targets();
                if !paths.is_empty() {
                    self.bookmark_op(BmOp::AddPaths(paths, None, crate::bookmarks::Place::After));
                }
            }
            _ => {}
        }
    }

    /// Commands moving through the folders and the listing: opening,
    /// going back and up, the tree, the cursor.
    fn exec_navigate(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Activate => self.activate_targets(),
            Cmd::ToggleCursorSelection => self.tab_mut().toggle_cursor_selection(),
            Cmd::OpenInNewTab => {
                for e in self.tab().target_entries() {
                    let dir = if e.is_dir { e.path.clone() } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() };
                    self.open_tab_in(self.active_panel, dir);
                }
            }
            Cmd::OpenInRightSplit | Cmd::OpenInBottomSplit => {
                let dirs: Vec<PathBuf> = self
                    .tab()
                    .target_entries()
                    .into_iter()
                    .map(|e| if e.is_dir { e.path } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() })
                    .collect();
                for d in dirs {
                    self.split(d, cmd == Cmd::OpenInBottomSplit);
                }
            }
            Cmd::OpenInNewWindow => {
                for e in self.tab().target_entries() {
                    let dir = if e.is_dir { e.path } else { e.path.parent().map(Path::to_path_buf).unwrap_or_default() };
                    self.open_window(dir);
                }
            }
            // Folders open and close in the tree view only (no other view
            // turns into it).
            Cmd::TreeOpen | Cmd::TreeOpenAll | Cmd::TreeClose if self.tab().view != ViewMode::Tree => {}
            Cmd::TreeOpen | Cmd::TreeOpenAll => {
                if let Some(e) = self.tab().cursor_entry().cloned() {
                    if e.is_dir {
                        self.tab_mut().expand(&e.path, cmd == Cmd::TreeOpenAll);
                    }
                }
            }
            Cmd::TreeClose => {
                if let Some(e) = self.tab().cursor_entry().cloned() {
                    let t = self.tab_mut();
                    if e.is_dir && t.is_expanded(&e.path) {
                        t.collapse(&e.path);
                    } else if let Some(parent) = e.path.parent() {
                        if t.is_expanded(parent) {
                            let parent = parent.to_path_buf();
                            t.collapse(&parent);
                            if let Some(i) = t.index_of(&parent) {
                                t.move_cursor(i as isize, false);
                            }
                        }
                    }
                }
            }
            Cmd::FolderDropdown => {
                let dir = self.tab().path.clone();
                let rect = self.panel_rect(self.active_panel);
                let pos = rect.left_top() + egui::vec2(160.0, self.title_h() + self.toolbar_h());
                self.open_folder_dropdown(self.active_panel, dir, pos);
            }
            Cmd::TypesDropdown => {
                let rect = self.panel_rect(self.active_panel);
                let pos = Pos2::new(rect.center().x, rect.top() + self.title_h() + self.toolbar_h() + self.header_h());
                self.open_popup(Popup::Types { panel: self.active_panel, pos, sel: 0 });
            }
            Cmd::Back => self.tab_mut().go_back(),
            Cmd::Forward => self.tab_mut().go_forward(),
            Cmd::Up => self.tab_mut().go_up(),
            Cmd::AddressBar => self.open_address(self.active_panel),
            Cmd::FocusFilter => {
                self.side_focus = false;
                self.insp_focus = false;
                self.filter_focus = true;
            }
            Cmd::SelectAll => self.tab_mut().select_all(),
            Cmd::Refresh => {
                self.stats.clear();
                self.icons.clear();
                for p in &mut self.panels {
                    for t in &mut p.tabs {
                        t.refresh();
                    }
                    if let Some(i) = &mut p.inspector {
                        i.refresh();
                    }
                }
            }
            Cmd::ScrollSelectUp | Cmd::ScrollSelectDown => {
                let page = self.active().page_rows.max(1) as isize;
                let t = self.tab_mut();
                let cur = t.cursor().map(|c| c as isize).unwrap_or(0);
                let d = if cmd == Cmd::ScrollSelectDown { page } else { -page };
                t.move_cursor((cur + d).max(0), false);
            }
            Cmd::SelectFirst => self.tab_mut().move_cursor(0, false),
            Cmd::SelectLast => {
                let n = self.tab().rows.len() as isize;
                self.tab_mut().move_cursor(n - 1, false);
            }
            _ => {}
        }
    }

    /// Commands on how the listing looks: what it shows, its view and
    /// sorting, the inspector, the font size.
    fn exec_view(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::ToggleSubfolders => self.tab_mut().toggle_subfolders(),
            Cmd::ToggleInspector => self.active_mut().toggle_inspector(false),
            Cmd::ToggleInspectorLayout => self.active_mut().toggle_inspector(true),
            Cmd::ToggleExtensions => self.opts.show_extensions = !self.opts.show_extensions,
            Cmd::ToggleHidden => self.opts.show_hidden = !self.opts.show_hidden,
            Cmd::ToggleSystem => self.opts.show_system = !self.opts.show_system,
            Cmd::ViewDetails => self.tab_mut().set_view(ViewMode::Details),
            Cmd::ViewTree => self.tab_mut().set_view(ViewMode::Tree),
            Cmd::ViewList => self.tab_mut().set_view(ViewMode::List),
            Cmd::ViewMediumIcons => self.tab_mut().set_view(ViewMode::MediumIcons),
            Cmd::ViewLargeIcons => self.tab_mut().set_view(ViewMode::LargeIcons),
            Cmd::ViewXlIcons => self.tab_mut().set_view(ViewMode::XlIcons),
            Cmd::ZoomIn | Cmd::ZoomOut => self.tab_mut().zoom_step(cmd == Cmd::ZoomIn),
            Cmd::CycleFoldersOrder => {
                let t = self.tab_mut();
                let next = t.folder_order.next();
                t.set_folder_order(next);
            }
            Cmd::ToggleFolders => self.tab_mut().toggle_hide_dirs(),
            Cmd::ToggleFiles => self.tab_mut().toggle_hide_files(),
            Cmd::SizeAllColumnsToFit => {
                let panel = self.active_panel;
                self.swap_columns(panel);
                self.fit_columns(panel, None);
                self.swap_columns(panel);
            }
            Cmd::ResetView => {
                let v = crate::views::default_view();
                self.tab_mut().apply_view(&v);
                self.tab_mut().remember_view();
            }
            Cmd::SetDefaultView => {
                let v = self.tab().current_view();
                crate::views::set_default(v);
                self.store_views();
                self.save_state();
                self.toast(tr("view.default_set"), false);
            }
            Cmd::ResetDefaultView => {
                let before = crate::views::default_view();
                crate::views::reset_default();
                let after = crate::views::default_view();
                // Tabs shown as the default view go on with the new one.
                for p in &mut self.panels {
                    for t in &mut p.tabs {
                        if crate::views::resolve(&t.path).1 == crate::views::Source::Default && t.current_view().same(&before) {
                            t.apply_view(&after);
                        }
                    }
                }
                self.store_views();
                self.save_state();
                self.toast(tr("view.default_reset"), false);
            }
            Cmd::ClearFolderViews => {
                crate::views::clear();
                self.store_views();
                self.save_state();
                self.toast(tr("fv.cleared"), false);
            }
            Cmd::SortName => self.sort_by(SortKey::Name),
            Cmd::SortType => self.sort_by(SortKey::Type),
            Cmd::SortModified => self.sort_by(SortKey::Modified),
            Cmd::SortSize => self.sort_by(SortKey::Size),
            Cmd::SortReverse => {
                let t = self.tab_mut();
                let (k, a) = (t.sort, t.ascending);
                t.set_sort(k, !a);
            }
            Cmd::ResetFontSize => self.opts.font_size = Options::default().font_size,
            Cmd::FontSizeUp => self.opts.font_size = (self.opts.font_size + 1.0).min(*crate::settings::FONT_SIZES.end()),
            Cmd::FontSizeDown => self.opts.font_size = (self.opts.font_size - 1.0).max(*crate::settings::FONT_SIZES.start()),
            _ => {}
        }
    }

    /// Commands on the panels, the tabs and the windows.
    fn exec_layout(&mut self, cmd: Cmd) {
        let ctx = self.ctx.clone();
        match cmd {
            Cmd::SplitRight | Cmd::SplitBottom => {
                let path = self.tab().path.clone();
                self.split(path, cmd == Cmd::SplitBottom);
            }
            Cmd::NewTab => {
                let path = self.new_tab_path();
                let view = self.tab().view;
                let p = self.active_mut();
                let at = (p.active + 1).min(p.tabs.len());
                p.tabs.insert(at, Tab::new(&ctx, path, view));
                p.active = at;
            }
            Cmd::CloseTab => {
                let (id, i) = (self.active_panel, self.active().active);
                self.close_tab(id, i);
            }
            // The sidebar takes its turn before the first panel.
            Cmd::NextPanel | Cmd::PrevPanel => {
                let stops = self.focus_stops();
                let here = if self.side_focus {
                    FocusStop::Sidebar
                } else if self.insp_focus {
                    FocusStop::Inspector(self.active_panel)
                } else {
                    FocusStop::Listing(self.active_panel)
                };
                let n = stops.len();
                let i = stops.iter().position(|s| *s == here).unwrap_or(0);
                let to = if cmd == Cmd::NextPanel { (i + 1) % n } else { (i + n - 1) % n };
                match stops[to] {
                    FocusStop::Sidebar => {
                        self.insp_focus = false;
                        self.focus_sidebar();
                    }
                    FocusStop::Listing(id) | FocusStop::Inspector(id) => {
                        self.side_focus = false;
                        self.insp_focus = matches!(stops[to], FocusStop::Inspector(_));
                        self.active_panel = id;
                    }
                }
            }
            Cmd::PanelLeft | Cmd::PanelRight | Cmd::PanelAbove | Cmd::PanelBelow => {
                self.insp_focus = false;
                let (dx, dy) = match cmd {
                    Cmd::PanelLeft => (-1, 0),
                    Cmd::PanelRight => (1, 0),
                    Cmd::PanelAbove => (0, -1),
                    _ => (0, 1),
                };
                if let Some(id) = crate::layout::neighbor(&self.panel_rects, self.active_panel, dx, dy) {
                    self.active_panel = id;
                }
            }
            Cmd::ClosePanel => {
                let id = self.active_panel;
                if self.panel_locked(id) {
                    self.close_tabs(id, |_| true);
                    self.toast(tr("tab.locked"), false);
                } else {
                    self.close_panel(id);
                }
            }
            Cmd::NextTab | Cmd::PrevTab => {
                let p = self.active_mut();
                let n = p.tabs.len() as isize;
                let d = if cmd == Cmd::NextTab { 1 } else { -1 };
                p.active = ((p.active as isize + d).rem_euclid(n)) as usize;
            }
            Cmd::ShiftTabLeft | Cmd::ShiftTabRight => {
                let p = self.active_mut();
                let i = p.active;
                let j = if cmd == Cmd::ShiftTabLeft { i.checked_sub(1) } else { (i + 1 < p.tabs.len()).then_some(i + 1) };
                if let Some(j) = j {
                    p.tabs.swap(i, j);
                    p.active = j;
                }
            }
            Cmd::TabMenu => {
                let rect = self.panel_rect(self.active_panel);
                let pos = rect.left_top() + egui::vec2(20.0 + 180.0 * self.active().active as f32, self.title_h());
                self.open_popup(Popup::TabMenu { panel: self.active_panel, tab: self.active().active, pos, sel: 0, subs: Vec::new() });
            }
            Cmd::DuplicateTab => {
                let p = self.active_mut();
                let dup = p.tab().duplicate();
                p.tabs.insert(p.active + 1, dup);
                p.active += 1;
            }
            Cmd::NewWindow => {
                let path = self.new_window_path();
                self.open_window(path);
            }
            Cmd::DuplicateTabNewWindow => {
                let path = self.tab().path.clone();
                self.open_window(path);
            }
            Cmd::CloseOtherTabs | Cmd::CloseLeftTabs | Cmd::CloseRightTabs | Cmd::CloseAllTabs => {
                let (id, i) = (self.active_panel, self.active().active);
                match cmd {
                    Cmd::CloseOtherTabs => self.close_tabs(id, |k| k != i),
                    Cmd::CloseLeftTabs => self.close_tabs(id, |k| k < i),
                    Cmd::CloseRightTabs => self.close_tabs(id, |k| k > i),
                    _ => self.close_tabs(id, |_| true),
                }
            }
            Cmd::ReopenClosedTab => self.reopen_closed_tab(),
            Cmd::ToggleTabLock => {
                let t = self.tab_mut();
                t.locked = !t.locked;
            }
            Cmd::SelectTab(n) => {
                let p = self.active_mut();
                let i = (n as usize).saturating_sub(1);
                if i < p.tabs.len() {
                    p.active = i;
                }
            }
            Cmd::CloseWindow => self.ctx.send_viewport_cmd(egui::ViewportCommand::Close),
            // As "Close all windows" on the taskbar: every window is saved.
            Cmd::Quit => {
                let ctx = self.ctx.clone();
                self.quit(&ctx);
            }
            Cmd::MinimizeWindow => self.ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true)),
            Cmd::ToggleFullscreen => {
                self.fullscreen = !self.fullscreen;
                self.ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
            }
            Cmd::ToggleQuickAccess => {
                self.sidebar_visible = !self.sidebar_visible;
                if !self.sidebar_visible {
                    self.side_focus = false;
                    for w in &mut self.wins.list {
                        w.st.side_focus = false;
                    }
                }
            }
            _ => {}
        }
    }

    /// Commands of FileR itself: the palettes, the options, updates and
    /// Google Drive for desktop.
    fn exec_app(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Options => self.open_popup(Popup::Options { st: PaletteState::default(), choice: None }),
            Cmd::GoTo => {
                self.goto_list = None;
                self.open_popup(Popup::GoTo { st: PaletteState::default(), collapsed: HashSet::new(), nav: GoNav::default() })
            }
            Cmd::Commands => {
                self.open_popup(Popup::Commands { st: PaletteState::default(), open_cat: Some(commands::Cat::Quick) })
            }
            Cmd::OpenConfigFolder => {
                if let Some(d) = crate::settings::config_dir() {
                    let _ = std::fs::create_dir_all(d.join("locales"));
                    crate::scheme::prepare_folder(&d.join("themes"));
                    platform::open_in_explorer(&d);
                }
            }
            Cmd::CheckUpdates => self.check_for_update(true),
            Cmd::GoogleDrive => self.google_drive(),
            Cmd::QuitGoogleDrive => self.quit_google_drive(),
            Cmd::UninstallGoogleDrive => {
                if self.gdrive_status_now().exe.is_some() {
                    self.overlay.gdrive_prompt = Some((GdrivePrompt::Uninstall, self.ctx.viewport_id()));
                } else {
                    self.toast(tr("gdrive.not_installed_short"), false);
                }
            }
            _ => {}
        }
    }
}
