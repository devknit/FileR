//! Popups: command / GoTo / options / context-menu palettes, dropdown menus,
//! the delete confirmation and toasts.

use crate::app::{App, Popup, TITLE_H};
use crate::commands::{self, Cat, Cmd};
use crate::fsutil;
use crate::i18n::{self, tr, trf};
use crate::ops::OpKind;
use crate::palette::{self, PEvent, PRow, RowIcon, RowRight, Spec};
use crate::settings::{CharKeyAction, ClickSelect, NewTabShow, NewWindowShow, Startup, ViewMode};
use crate::shell::MenuItem;
use crate::tab::match_name;
use crate::theme::glyph;
use crate::ui_chrome::icon_source;
use crate::widgets::{self, paint_glyph};
use egui::{Align2, Color32, Context, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, TextureId, Vec2};
use std::path::{Path, PathBuf};

struct DItem {
    glyph: Option<char>,
    tex: Option<TextureId>,
    label: String,
    shortcut: String,
    enabled: bool,
    sep: bool,
    check: Option<bool>,
    /// Radio button at the right (choices of an option).
    radio: Option<bool>,
    /// Checkbox at the right (toggles in menus).
    checkbox: Option<bool>,
    /// Color sample before the label (color schemes).
    swatch: Option<Color32>,
    /// Can be dragged up and down among the other movable items.
    movable: bool,
    /// Shifted right (an item under another in a tree).
    indent: f32,
    /// A click on the checkbox (or Space) toggles it apart from choosing the
    /// item (`DResult::Toggled`).
    check_apart: bool,
}

impl DItem {
    fn new(label: impl Into<String>) -> Self {
        Self { glyph: None, tex: None, label: label.into(), shortcut: String::new(), enabled: true, sep: false, check: None, radio: None, checkbox: None, swatch: None, movable: false, indent: 0.0, check_apart: false }
    }
    fn sep() -> Self {
        Self { sep: true, enabled: false, ..Self::new("") }
    }
    fn g(mut self, g: char) -> Self {
        self.glyph = Some(g);
        self
    }
    fn tex(mut self, t: Option<TextureId>) -> Self {
        self.tex = t;
        self
    }
    fn keys(mut self, k: &str) -> Self {
        self.shortcut = k.to_string();
        self
    }
    fn on(mut self, on: bool) -> Self {
        self.enabled = on;
        self
    }
    fn check(mut self, c: bool) -> Self {
        self.check = Some(c);
        self
    }
    fn cmd(c: Cmd) -> Self {
        let info = commands::info(c);
        Self::new(tr(&format!("cmd.{}", info.id))).keys(&commands::first_chip(c))
    }
    /// A command with every key binding listed, as File Pilot's menus do.
    fn cmd_all(c: Cmd) -> Self {
        let info = commands::info(c);
        let keys: Vec<String> = commands::chips(c);
        Self::new(tr(&format!("cmd.{}", info.id))).keys(&keys.join("   "))
    }
    fn radio(mut self, on: bool) -> Self {
        self.radio = Some(on);
        self
    }
    fn indent(mut self, by: f32) -> Self {
        self.indent = by;
        self
    }
    fn movable(mut self, on: bool) -> Self {
        self.movable = on;
        self
    }
    fn checkbox(mut self, on: bool) -> Self {
        self.checkbox = Some(on);
        self
    }
    fn check_apart(mut self) -> Self {
        self.check_apart = true;
        self
    }
    fn swatch(mut self, c: Color32) -> Self {
        self.swatch = Some(c);
        self
    }
}

/// What an item of the menu's Google Drive submenu does.
#[derive(Clone, Copy, Debug)]
enum GdriveAct {
    /// Installs with winget.
    Install,
    DownloadPage,
    /// Opens the running app, or starts it.
    Open,
    Quit,
    Uninstall,
}

/// The width at the right of a `check_apart` item where a click toggles its
/// checkbox.
const CHECK_ZONE: f32 = 36.0;

enum DResult {
    None,
    Close,
    Chose(usize),
    /// A movable item was moved with Ctrl+arrows next to another: (item,
    /// target, after the target).
    Moved(usize, usize, bool),
    /// The movable items were dragged into this order.
    Reordered(Vec<usize>),
    /// The checkbox of an item with `check_apart` was clicked.
    Toggled(usize),
}

/// How the rows of a dropdown look.
struct RowLook {
    p: crate::theme::Palette,
    round: bool,
    font: FontId,
    icon_col: bool,
    right_col: bool,
    key_w: f32,
}

/// Draws one dropdown row in `r` (also the row being dragged).
fn paint_row(ui: &egui::Ui, look: &RowLook, d: &DItem, r: Rect, highlighted: bool) {
    let p = look.p;
    if highlighted {
        ui.painter().rect_filled(r, widgets::radius(look.round, 5), p.accent);
    }
    let color = if !d.enabled { p.text_dim } else { p.text };
    let mut x = r.left() + 10.0 + d.indent;
    if let Some(c) = d.check {
        if c {
            paint_glyph(ui, Pos2::new(x + 6.0, r.center().y), glyph::ACCEPT, 11.0, color);
        }
        x += 20.0;
    }
    if let Some(g) = d.glyph {
        paint_glyph(ui, Pos2::new(x + 7.0, r.center().y), g, 13.0, color);
        x += 24.0;
    } else if let Some(t) = d.tex {
        ui.painter().image(t, Rect::from_center_size(Pos2::new(x + 8.0, r.center().y), Vec2::splat(16.0)), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
        x += 24.0;
    } else if let Some(c) = d.swatch {
        let sc = Pos2::new(x + 7.0, r.center().y);
        if widgets::is_round() {
            ui.painter().circle(sc, 7.0, c, Stroke::new(1.0_f32, p.text_dim));
        } else {
            ui.painter().rect(Rect::from_center_size(sc, Vec2::splat(14.0)), egui::CornerRadius::ZERO, c, Stroke::new(1.0_f32, p.text_dim), egui::StrokeKind::Inside);
        }
        x += 24.0;
    } else if d.movable && d.enabled {
        // A grip: this row can be dragged up and down.
        let g = Pos2::new(x + 7.0, r.center().y);
        let dot = if highlighted { Color32::WHITE } else { p.text_dim };
        for dx in [-2.5_f32, 2.5] {
            for dy in [-5.0_f32, 0.0, 5.0] {
                ui.painter().circle_filled(g + Vec2::new(dx, dy), 1.3, dot);
            }
        }
        x += 24.0;
    } else if look.icon_col {
        x += 24.0;
    }
    let mut kr = r.right() - 10.0;
    if let Some(on) = d.radio {
        widgets::paint_radio(ui, &p, Pos2::new(r.right() - 16.0, r.center().y), on, highlighted);
        kr -= 30.0;
    } else if let Some(on) = d.checkbox {
        let cr = Rect::from_center_size(Pos2::new(r.right() - 16.0, r.center().y), Vec2::splat(15.0));
        widgets::paint_check(ui, &p, cr, on);
        if highlighted && d.check_apart {
            // Kept a box on the highlighted row: the box is a target of its own.
            ui.painter().rect_stroke(cr, widgets::rr(3), Stroke::new(1.0_f32, Color32::WHITE), egui::StrokeKind::Outside);
        }
        kr -= 30.0;
    } else if look.right_col {
        kr -= 30.0;
    }
    let lr = Rect::from_min_max(Pos2::new(x, r.top()), Pos2::new(kr - look.key_w - 6.0, r.bottom()));
    widgets::paint_truncated(ui, lr, widgets::simple_job(&d.label, look.font.clone(), color), false);
    if !d.shortcut.is_empty() {
        ui.painter().text(Pos2::new(kr, r.center().y), Align2::RIGHT_CENTER, &d.shortcut, look.font.clone(), p.text_dim);
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Opt {
    Language,
    FontSize,
    InspectorFontSize,
    Spacing,
    Animations,
    RoundCorners,
    FollowSystem,
    ColorScheme,
    AlternatingRows,
    InactiveDim,
    ShowExtensions,
    ShowHidden,
    ShowSystem,
    Breadcrumbs,
    FolderSizes,
    Thumbnails,
    CacheSize,
    StoreRecents,
    SelectionBoxes,
    SingleClick,
    SidebarSingleClick,
    DoubleClickParent,
    ClickSelect,
    ShowTooltips,
    Overscroll,
    ReverseScroll,
    SmoothScroll,
    SidebarSmoothScroll,
    CharKey,
    NewTab,
    NewWindow,
    ExplorerMenu,
    Startup,
    ConfirmDelete,
    CheckUpdates,
    KeyBindings,
    IgnoredExtensions,
    LocaleFolder,
    ThemeFolder,
}

/// In File Pilot's order; Language, Check Updates and the last four are FileR's own.
const OPTS: [Opt; 39] = [
    Opt::Language,
    Opt::FontSize,
    Opt::InspectorFontSize,
    Opt::Spacing,
    Opt::Animations,
    Opt::RoundCorners,
    Opt::FollowSystem,
    Opt::ColorScheme,
    Opt::AlternatingRows,
    Opt::InactiveDim,
    Opt::ShowExtensions,
    Opt::Breadcrumbs,
    Opt::ShowHidden,
    Opt::ShowSystem,
    Opt::ShowTooltips,
    Opt::FolderSizes,
    Opt::Thumbnails,
    Opt::CacheSize,
    Opt::StoreRecents,
    Opt::SelectionBoxes,
    Opt::SingleClick,
    Opt::SidebarSingleClick,
    Opt::DoubleClickParent,
    Opt::ClickSelect,
    Opt::Overscroll,
    Opt::ReverseScroll,
    Opt::SmoothScroll,
    Opt::SidebarSmoothScroll,
    Opt::CharKey,
    Opt::Startup,
    Opt::NewTab,
    Opt::NewWindow,
    Opt::ExplorerMenu,
    Opt::ConfirmDelete,
    Opt::CheckUpdates,
    Opt::KeyBindings,
    Opt::IgnoredExtensions,
    Opt::LocaleFolder,
    Opt::ThemeFolder,
];

const CLICK_SELECT: [ClickSelect; 2] = [ClickSelect::Name, ClickSelect::Row];

fn click_select_key(c: ClickSelect) -> &'static str {
    match c {
        ClickSelect::Name => "opt.click_select.name",
        ClickSelect::Row => "opt.click_select.row",
    }
}

const THUMBS: [crate::settings::Thumbnails; 3] =
    [crate::settings::Thumbnails::Always, crate::settings::Thumbnails::LocalDisk, crate::settings::Thumbnails::Never];

fn thumbs_key(t: crate::settings::Thumbnails) -> &'static str {
    match t {
        crate::settings::Thumbnails::Always => "opt.thumbnails.always",
        crate::settings::Thumbnails::LocalDisk => "opt.thumbnails.local",
        crate::settings::Thumbnails::Never => "opt.thumbnails.never",
    }
}

const RECENTS: [crate::settings::StoreRecents; 3] =
    [crate::settings::StoreRecents::Persistent, crate::settings::StoreRecents::Session, crate::settings::StoreRecents::Off];

fn recents_key(t: crate::settings::StoreRecents) -> &'static str {
    match t {
        crate::settings::StoreRecents::Persistent => "opt.store_recents.persistent",
        crate::settings::StoreRecents::Session => "opt.store_recents.session",
        crate::settings::StoreRecents::Off => "opt.store_recents.off",
    }
}

const NEW_WINDOW: [NewWindowShow; 2] = [NewWindowShow::ThisPc, NewWindowShow::Home];

fn new_window_key(t: NewWindowShow) -> &'static str {
    match t {
        NewWindowShow::ThisPc => "place.this_pc",
        NewWindowShow::Home => "opt.location.home",
    }
}

fn opt_key(o: Opt) -> &'static str {
    match o {
        Opt::Language => "opt.language",
        Opt::FontSize => "opt.font_size",
        Opt::InspectorFontSize => "opt.inspector_font_size",
        Opt::Spacing => "opt.spacing",
        Opt::Animations => "opt.animations",
        Opt::ShowTooltips => "opt.show_tooltips",
        Opt::Overscroll => "opt.overscroll",
        Opt::ReverseScroll => "opt.reverse_scroll",
        Opt::SmoothScroll => "opt.smooth_scroll",
        Opt::SidebarSmoothScroll => "opt.sidebar_smooth_scroll",
        Opt::RoundCorners => "opt.round_corners",
        Opt::FollowSystem => "opt.follow_system",
        Opt::ColorScheme => "opt.color_scheme",
        Opt::AlternatingRows => "opt.alternating_rows",
        Opt::InactiveDim => "opt.inactive_dim",
        Opt::ShowExtensions => "opt.show_extensions",
        Opt::ShowHidden => "opt.show_hidden",
        Opt::ShowSystem => "opt.show_system",
        Opt::Breadcrumbs => "opt.breadcrumbs",
        Opt::FolderSizes => "opt.folder_sizes",
        Opt::Thumbnails => "opt.thumbnails",
        Opt::CacheSize => "opt.cache_size",
        Opt::StoreRecents => "opt.store_recents",
        Opt::SelectionBoxes => "opt.selection_boxes",
        Opt::SingleClick => "opt.single_click",
        Opt::SidebarSingleClick => "opt.sidebar_single_click",
        Opt::DoubleClickParent => "opt.double_click_parent",
        Opt::ClickSelect => "opt.click_select",
        Opt::CharKey => "opt.char_key",
        Opt::NewTab => "opt.new_tab",
        Opt::NewWindow => "opt.new_window",
        Opt::ExplorerMenu => "opt.explorer_menu",
        Opt::Startup => "opt.startup",
        Opt::ConfirmDelete => "opt.confirm_delete",
        Opt::CheckUpdates => "opt.check_updates",
        Opt::KeyBindings => "opt.key_bindings",
        Opt::IgnoredExtensions => "opt.ignored_extensions",
        Opt::LocaleFolder => "opt.locale_folder",
        Opt::ThemeFolder => "opt.theme_folder",
    }
}

enum GoTarget {
    Header(&'static str),
    Path(PathBuf),
    /// A row that does nothing ("loading...").
    Nothing,
}

impl App {
    fn spec(&self, id: &'static str, placeholder: String, footer: Vec<(Vec<&'static str>, String)>, arrows: bool) -> Spec<'static> {
        let screen = self.ctx.screen_rect();
        let width = (screen.width() - 80.0).clamp(360.0, 720.0);
        Spec {
            id,
            placeholder,
            footer,
            arrows_lr: arrows,
            nav: None,
            folder: false,
            // The list's row height without icons: font size and spacing.
            row_h: (self.font_px() + 9.0 + self.opts.spacing * 8.0).round(),
            width,
            top: screen.top() + 78.0,
            center_x: screen.center().x,
            round: self.opts.round_corners,
            title: None,
            anchor: None,
            inert: false,
        }
    }

    fn basic_footer(&self) -> Vec<(Vec<&'static str>, String)> {
        vec![
            (vec!["Up", "Down"], tr("hint.navigate")),
            (vec!["Enter"], tr("hint.use")),
            (vec!["Escape"], tr("hint.dismiss")),
        ]
    }

    pub fn draw_popups(&mut self, ctx: &Context) {
        // egui skips painting an Area on its first (sizing) frame; keep
        // repainting briefly so a popup opened from the keyboard shows up.
        let kind = self.popup.as_ref().map(std::mem::discriminant);
        if kind != self.popup_kind {
            self.popup_kind = kind;
            self.popup_age = 0;
        }
        if kind.is_some() && self.popup_age < 4 {
            self.popup_age += 1;
            ctx.request_repaint();
        }
        let Some(popup) = self.popup.take() else { return };
        self.popup = match popup {
            Popup::Commands { st, open_cat } => self.commands_palette(ctx, st, open_cat),
            Popup::GoTo { st, collapsed, nav } => self.goto_palette(ctx, st, collapsed, nav),
            Popup::Options { st, choice } => self.options_palette(ctx, st, choice),
            Popup::IgnoredExtensions { st, probed } => self.ignored_extensions_palette(ctx, st, probed),
            Popup::KeyList { st } => self.key_list_palette(ctx, st),
            Popup::KeyEdit { cmd, st, capture, pending, from_list } => self.key_edit_palette(ctx, cmd, st, capture, pending, from_list),
            Popup::IgnoreItem { st, label, target, probing, found } => self.ignore_item_palette(ctx, st, label, target, probing, found),
            Popup::Context { st, token, items, stack, paths, anchor, icons } => {
                let next = self.context_palette(ctx, st, token, items, stack, paths, anchor, icons);
                if next.is_none() {
                    // Closed without running anything: release the shell menu.
                    self.menus.close(token);
                }
                next
            }
            Popup::BookmarkEdit { at, edit } => self.bookmark_edit_dialog(ctx, at, edit),
            other => self.dropdown_popup(ctx, other),
        };
        if self.popup.is_none() {
            self.save_options();
        }
    }

    // ------------------------------------------------------------ commands

    fn commands_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut open_cat: Option<Cat>) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let pinned: Vec<String> = if self.state.pinned_commands.is_empty() {
            commands::DEFAULT_QUICK.iter().map(|s| s.to_string()).collect()
        } else {
            self.state.pinned_commands.clone()
        };
        let mut rows: Vec<PRow> = Vec::new();
        let mut targets: Vec<Option<Result<Cat, Cmd>>> = Vec::new();
        let cmd_row = |info: &commands::Info, hl: Vec<(usize, usize)>, cat_label: bool| -> PRow {
            let title = tr(&format!("cmd.{}", info.id));
            PRow {
                title,
                hl,
                desc: Some(tr(&format!("cmd.{}.desc", info.id))),
                right: RowRight::Chips(commands::chips(info.cmd)),
                category: cat_label.then(|| (info.cat.glyph(), tr(info.cat.key()))),
                pinned: Some(pinned.iter().any(|p| p == info.id)),
                action: Some(glyph::KEYBOARD),
                ..Default::default()
            }
        };
        if q.is_empty() {
            for cat in Cat::ALL {
                let open = open_cat == Some(cat);
                rows.push(PRow {
                    header: true,
                    expanded: open,
                    icon: RowIcon::Glyph(cat.glyph()),
                    title: tr(cat.key()),
                    ..Default::default()
                });
                targets.push(Some(Ok(cat)));
                if open {
                    let list: Vec<&commands::Info> = if cat == Cat::Quick {
                        pinned.iter().filter_map(|id| commands::by_id(id)).collect()
                    } else {
                        commands::ALL.iter().filter(|i| i.cat == cat).collect()
                    };
                    for info in list {
                        rows.push(PRow { indent: 22.0, ..cmd_row(info, Vec::new(), false) });
                        targets.push(Some(Err(info.cmd)));
                    }
                }
            }
        } else {
            let mut scored: Vec<(usize, &commands::Info, Vec<(usize, usize)>)> = Vec::new();
            for info in commands::ALL {
                let title = tr(&format!("cmd.{}", info.id));
                let en = format!("{} {}", info.id.replace('_', " "), title);
                if let Some(hl) = match_name(&q, &title) {
                    let score = if hl.len() == 1 { 0 } else { hl.len() };
                    scored.push((score, info, hl));
                } else if match_name(&q, &en).is_some() || tr(&format!("cmd.{}.desc", info.id)).to_lowercase().contains(&q) {
                    scored.push((100, info, Vec::new()));
                }
            }
            scored.sort_by_key(|s| s.0);
            for (_, info, hl) in scored {
                rows.push(cmd_row(info, hl, true));
                targets.push(Some(Err(info.cmd)));
            }
        }
        let spec = self.spec("commands", tr("palette.commands"), self.basic_footer(), false);
        match palette::show(ctx, &self.pal, &mut st, &spec, &rows) {
            PEvent::Close => return None,
            PEvent::Activate(i) | PEvent::Right(i) | PEvent::Tab(i) | PEvent::CtrlEnter(i) => match targets.get(i).cloned().flatten() {
                Some(Ok(cat)) => {
                    open_cat = if open_cat == Some(cat) { None } else { Some(cat) };
                }
                Some(Err(cmd)) => {
                    self.exec(cmd);
                    return match self.popup.take() {
                        Some(p) => Some(p),
                        None => None,
                    };
                }
                None => {}
            },
            PEvent::Action(i) => {
                if let Some(Some(Err(cmd))) = targets.get(i) {
                    return Some(Popup::KeyEdit { cmd: *cmd, st: palette::PaletteState::default(), capture: false, pending: None, from_list: false });
                }
            }
            PEvent::TogglePin(i) => {
                if let Some(Some(Err(cmd))) = targets.get(i) {
                    let id = commands::info(*cmd).id.to_string();
                    let mut list = pinned.clone();
                    if let Some(k) = list.iter().position(|p| *p == id) {
                        list.remove(k);
                    } else {
                        list.push(id);
                    }
                    self.state.pinned_commands = list;
                    self.save_state();
                }
            }
            _ => {}
        }
        Some(Popup::Commands { st, open_cat })
    }

    // ------------------------------------------------------------ goto

    fn goto_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut collapsed: std::collections::HashSet<&'static str>, mut nav: crate::app::GoNav) -> Option<Popup> {
        let q = st.query.trim().to_string();
        let mut rows: Vec<PRow> = Vec::new();
        let mut targets: Vec<GoTarget> = Vec::new();
        let looks_like_path = q.contains('\\') || q.contains('/') || q.contains(':') || q.starts_with('~') || q.starts_with('%');
        if q.is_empty() {
            // Network places are not asked every frame (a share that is gone
            // would stall the window).
            let recents: Vec<PathBuf> = self.state.recents.iter().filter(|p| fsutil::is_unc(p) || p.is_dir()).take(12).cloned().collect();
            let drives = self.drives.lock().unwrap().clone();
            let sections: [(&'static str, char, Vec<(PathBuf, String, Option<f32>)>); 3] = [
                ("sidebar.recents", glyph::RECENT, recents.into_iter().map(|p| (p.clone(), fsutil::display_name(&p), None)).collect()),
                (
                    "sidebar.bookmarks",
                    glyph::STAR,
                    // Folders only: the palette goes to a place.
                    crate::bookmarks::links(self.bm_tree()).into_iter().filter(|l| fsutil::is_unc(&l.path) || !l.path.is_file()).map(|l| (l.path.clone(), l.label(), None)).collect(),
                ),
                (
                    "sidebar.storage",
                    glyph::DRIVE,
                    drives
                        .iter()
                        .map(|d| {
                            let e = fsutil::Entry::drive(d);
                            let used = if d.total > 0 { Some(1.0 - d.free as f32 / d.total as f32) } else { None };
                            (d.root.clone(), e.name, used)
                        })
                        .collect(),
                ),
            ];
            for (key, g, items) in sections {
                let open = !collapsed.contains(key);
                rows.push(PRow { header: true, expanded: open, icon: RowIcon::Glyph(g), title: tr(key), ..Default::default() });
                targets.push(GoTarget::Header(key));
                if open {
                    for (path, name, bar) in items {
                        let tex = self.icons.item_icon(&icon_source(&path), 32);
                        let trail = if bar.is_some() { None } else { Some(compact(&path)) };
                        rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, trail, bar, indent: 14.0, ..Default::default() });
                        targets.push(GoTarget::Path(path));
                    }
                }
            }
        } else if looks_like_path {
            let expanded = fsutil::expand_path(&q);
            let slash = q.ends_with('\\') || q.ends_with('/');
            // A server alone ("\\NAS") is browsed like a folder: its shares.
            let server_only = fsutil::unc_server(&expanded).is_some();
            let (dir, partial) = if slash || server_only || expanded.is_dir() && q.ends_with(':') {
                (expanded.clone(), String::new())
            } else {
                (
                    fsutil::parent_dir(&expanded),
                    fsutil::display_name(&expanded).to_lowercase(),
                )
            };
            // "E:\\dir\\" lists the folder's contents like File Pilot's address
            // bar; a partial name narrows them down. Read off the UI thread
            // (a network folder can take a while).
            let listing = partial.is_empty();
            let entries = self.goto_listing(&dir);
            let typed_exists = server_only && !slash
                || !listing && entries.as_ref().is_some_and(|v| v.iter().any(|(p, _)| p.to_string_lossy().eq_ignore_ascii_case(&expanded.to_string_lossy())));
            if typed_exists {
                let tex = self.icons.item_icon(&icon_source(&expanded), 32);
                rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: expanded.display().to_string(), ..Default::default() });
                targets.push(GoTarget::Path(expanded.clone()));
            }
            if entries.is_none() {
                rows.push(PRow { title: tr("palette.loading"), ..Default::default() });
                targets.push(GoTarget::Nothing);
            }
            let entries: Vec<PathBuf> = entries.map(|v| v.iter().map(|(p, _)| p.clone()).collect()).unwrap_or_default();
            for sub in entries.into_iter().take(400) {
                let name = fsutil::display_name(&sub);
                if let Some(hl) = match_name(&partial, &name) {
                    if typed_exists && sub.to_string_lossy().eq_ignore_ascii_case(&expanded.to_string_lossy()) {
                        continue;
                    }
                    let tex = self.icons.item_icon(&icon_source(&sub), 32);
                    let trail = if listing { None } else { Some(compact(&dir)) };
                    rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, hl, trail, ..Default::default() });
                    targets.push(GoTarget::Path(sub));
                }
            }
        } else {
            let mut pool: Vec<PathBuf> = self.state.recents.clone();
            pool.extend(crate::bookmarks::flatten(self.bm_tree()).into_iter().filter(|p| !p.is_file()));
            pool.extend(fsutil::known_folders().into_iter().map(|(_, p)| p));
            let mut seen = std::collections::HashSet::new();
            let ql = q.to_lowercase();
            for p in pool {
                if !seen.insert(p.clone()) || !fsutil::is_unc(&p) && !p.exists() {
                    continue;
                }
                let name = fsutil::display_name(&p);
                if let Some(hl) = match_name(&ql, &name) {
                    let tex = self.icons.item_icon(&icon_source(&p), 32);
                    rows.push(PRow { icon: RowIcon::Tex(tex.unwrap_or_default()), title: name, hl, trail: Some(compact(&p)), ..Default::default() });
                    targets.push(GoTarget::Path(p));
                }
            }
        }
        let footer = vec![
            (vec!["Up", "Down"], tr("hint.navigate")),
            (vec!["Enter"], tr("hint.use")),
            (vec!["Tab"], tr("hint.expand")),
            (vec!["Ctrl+Enter"], tr("hint.open_in_panel")),
            (vec!["Escape"], tr("hint.dismiss")),
        ];
        // After "up": the folder we came from is chosen.
        if let Some(want) = nav.select.take() {
            if let Some(i) = targets.iter().position(|t| matches!(t, GoTarget::Path(p) if *p == want)) {
                st.select(i);
            }
        }
        // The folder the query browses (for "up").
        let browsing = looks_like_path.then(|| {
            let e = fsutil::expand_path(&q);
            if q.ends_with('\\') || q.ends_with('/') || fsutil::unc_server(&e).is_some() { e } else { fsutil::parent_dir(&e) }
        });
        let up_to = browsing.as_ref().and_then(|d| Some(fsutil::parent_dir(d)).filter(|p| !p.as_os_str().is_empty()).map(|p| (p, d.clone())));
        let mut spec = self.spec("goto", tr("palette.goto"), footer, false);
        spec.nav = Some([!nav.back.is_empty(), !nav.forward.is_empty(), up_to.is_some()]);
        spec.folder = browsing.is_some();
        match palette::show(ctx, &self.pal, &mut st, &spec, &rows) {
            PEvent::Close => return None,
            PEvent::Activate(i) => match targets.get(i) {
                Some(GoTarget::Header(k)) => {
                    if !collapsed.remove(k) {
                        collapsed.insert(k);
                    }
                }
                Some(GoTarget::Path(p)) => {
                    let p = p.clone();
                    if fsutil::is_folder(&p) {
                        self.tab_mut().navigate(p);
                    } else {
                        self.open_file(&p);
                    }
                    return None;
                }
                Some(GoTarget::Nothing) | None => {}
            },
            PEvent::Tab(i) => {
                if let Some(GoTarget::Path(p)) = targets.get(i) {
                    nav.go(&mut st.query, format!("{}\\", p.display().to_string().trim_end_matches('\\')));
                }
            }
            PEvent::NavUp => {
                if let Some((parent, from)) = up_to {
                    nav.go(&mut st.query, format!("{}\\", parent.display().to_string().trim_end_matches('\\')));
                    nav.select = Some(from);
                }
            }
            PEvent::NavBack => {
                if let Some(q) = nav.back.pop() {
                    nav.forward.push(std::mem::replace(&mut st.query, q));
                }
            }
            PEvent::NavForward => {
                if let Some(q) = nav.forward.pop() {
                    nav.back.push(std::mem::replace(&mut st.query, q));
                }
            }
            PEvent::CtrlEnter(i) => {
                if let Some(GoTarget::Path(p)) = targets.get(i) {
                    let p = p.clone();
                    self.split(p, false);
                    return None;
                }
            }
            _ => {}
        }
        Some(Popup::GoTo { st, collapsed, nav })
    }

    /// What the GoTo palette lists for `dir` (folders first), read on a
    /// thread; `None` until it is read. Kept while the palette browses the
    /// same folder.
    fn goto_listing(&mut self, dir: &Path) -> Option<std::sync::Arc<Vec<(PathBuf, bool)>>> {
        let hidden = self.opts.show_hidden;
        let fresh = self.goto_list.as_ref().is_some_and(|g| g.dir == dir && g.hidden == hidden);
        if !fresh {
            let slot = std::sync::Arc::new(std::sync::Mutex::new(None));
            let (d, s, ctx) = (dir.to_path_buf(), slot.clone(), self.ctx.clone());
            std::thread::spawn(move || {
                let mut v: Vec<(PathBuf, bool)> = fsutil::read_dir(&d)
                    .map(|es| es.into_iter().filter(|e| hidden || !e.hidden).map(|e| (e.path, e.is_dir)).collect())
                    .unwrap_or_default();
                v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| fsutil::natural_cmp(&fsutil::display_name(&a.0), &fsutil::display_name(&b.0))));
                if let Ok(mut s) = s.lock() {
                    *s = Some(std::sync::Arc::new(v));
                }
                ctx.request_repaint();
            });
            self.goto_list = Some(crate::app::GoList { dir: dir.to_path_buf(), hidden, slot });
        }
        self.goto_list.as_ref().and_then(|g| g.slot.lock().ok().and_then(|v| v.clone()))
    }

    // ------------------------------------------------------------ options

    fn option_row(&self, o: Opt) -> PRow {
        let o_ = &self.opts;
        let onoff = RowRight::Switch;
        let right = match o {
            Opt::Language => {
                let name = if o_.language == "auto" {
                    tr("opt.language_auto")
                } else {
                    i18n::languages().into_iter().find(|(c, _)| *c == o_.language).map(|(_, n)| n).unwrap_or_else(|| o_.language.clone())
                };
                RowRight::Choice(name)
            }
            Opt::FontSize => RowRight::Stepper(format!("{}", o_.font_size)),
            Opt::InspectorFontSize => RowRight::Stepper(format!("{}", o_.inspector_font_size)),
            Opt::Spacing => RowRight::Slider(o_.spacing),
            Opt::Animations => onoff(o_.animations),
            Opt::ShowTooltips => onoff(o_.show_tooltips),
            Opt::Overscroll => onoff(o_.overscroll),
            Opt::ReverseScroll => onoff(o_.reverse_scroll),
            Opt::SmoothScroll => onoff(o_.smooth_scroll),
            Opt::SidebarSmoothScroll => onoff(o_.sidebar_smooth_scroll),
            Opt::RoundCorners => onoff(o_.round_corners),
            Opt::FollowSystem => onoff(o_.follow_system_theme),
            Opt::ColorScheme => RowRight::Choice(crate::scheme::display_name(&o_.color_scheme)),
            Opt::AlternatingRows => onoff(o_.alternating_rows),
            Opt::InactiveDim => RowRight::Slider(o_.inactive_dim),
            Opt::ShowExtensions => onoff(o_.show_extensions),
            Opt::ShowHidden => onoff(o_.show_hidden),
            Opt::ShowSystem => onoff(o_.show_system),
            Opt::Breadcrumbs => onoff(o_.path_breadcrumbs),
            Opt::FolderSizes => onoff(o_.folder_sizes),
            Opt::Thumbnails => RowRight::Choice(tr(thumbs_key(o_.thumbnails))),
            Opt::CacheSize => RowRight::Stepper(format!("{} MiB", o_.cache_mb)),
            Opt::StoreRecents => RowRight::Choice(tr(recents_key(o_.store_recents))),
            Opt::SelectionBoxes => onoff(o_.show_selection_boxes),
            Opt::SingleClick => onoff(o_.single_click_open),
            Opt::SidebarSingleClick => onoff(o_.sidebar_single_click_open),
            Opt::DoubleClickParent => onoff(o_.double_click_parent),
            Opt::ClickSelect => RowRight::Choice(tr(click_select_key(o_.click_select))),
            Opt::CharKey => RowRight::Choice(tr(match o_.char_key_action {
                CharKeyAction::TypeInFilter => "opt.char_key.filter",
                CharKeyAction::JumpToName => "opt.char_key.jump",
                CharKeyAction::Ignore => "opt.char_key.ignore",
            })),
            Opt::NewTab => RowRight::Choice(tr(match o_.new_tab_show {
                NewTabShow::Current => "opt.location.current",
                NewTabShow::Home => "opt.location.home",
                NewTabShow::ThisPc => "place.this_pc",
            })),
            Opt::NewWindow => RowRight::Choice(tr(new_window_key(o_.new_window_show))),
            Opt::Startup => RowRight::Choice(tr(match o_.startup {
                Startup::LastSession => "opt.location.last_session",
                Startup::Home => "opt.location.home",
                Startup::ThisPc => "place.this_pc",
            })),
            Opt::ExplorerMenu => onoff(o_.explorer_menu),
            Opt::ConfirmDelete => onoff(o_.confirm_delete),
            Opt::CheckUpdates => onoff(o_.check_updates),
            Opt::KeyBindings => RowRight::Choice(match o_.key_bindings.len() {
                0 => tr("keys.default"),
                n => trf("keys.count", &[("count", &n)]),
            }),
            Opt::IgnoredExtensions => RowRight::Choice(match o_.ignored_shell_extensions.len() {
                0 => tr("ignored.none"),
                n => trf("ignored.count", &[("count", &n)]),
            }),
            Opt::LocaleFolder | Opt::ThemeFolder => RowRight::Choice(tr("opt.open")),
        };
        PRow {
            title: tr(opt_key(o)),
            desc: Some(tr(&format!("{}.desc", opt_key(o)))),
            right,
            ..Default::default()
        }
    }

    fn change_option(&mut self, o: Opt, dir: i32, value: Option<f32>) {
        let d = if dir == 0 { 1 } else { dir };
        let o_ = &mut self.opts;
        match o {
            Opt::Language => {
                let mut codes: Vec<String> = vec!["auto".into()];
                codes.extend(i18n::languages().into_iter().map(|(c, _)| c));
                let i = codes.iter().position(|c| *c == o_.language).unwrap_or(0) as i32;
                let n = codes.len() as i32;
                o_.language = codes[((i + d).rem_euclid(n)) as usize].clone();
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = (o_.font_size + d as f32).clamp(7.0, 20.0),
            Opt::InspectorFontSize => o_.inspector_font_size = (o_.inspector_font_size + d as f32).clamp(7.0, 24.0),
            Opt::Spacing => o_.spacing = value.unwrap_or((o_.spacing + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::InactiveDim => o_.inactive_dim = value.unwrap_or((o_.inactive_dim + 0.1 * d as f32).clamp(0.0, 1.0)),
            Opt::RoundCorners => o_.round_corners = !o_.round_corners,
            Opt::Animations => o_.animations = !o_.animations,
            Opt::ShowTooltips => o_.show_tooltips = !o_.show_tooltips,
            Opt::Overscroll => o_.overscroll = !o_.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll = !o_.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll = !o_.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll = !o_.sidebar_smooth_scroll,
            Opt::FollowSystem => o_.follow_system_theme = !o_.follow_system_theme,
            Opt::ColorScheme => {
                let all = crate::scheme::list();
                let i = all.iter().position(|a| a.0.eq_ignore_ascii_case(&o_.color_scheme)).unwrap_or(0) as i32;
                o_.color_scheme = all[((i + d).rem_euclid(all.len() as i32)) as usize].0.clone();
            }
            Opt::AlternatingRows => o_.alternating_rows = !o_.alternating_rows,
            Opt::ShowExtensions => o_.show_extensions = !o_.show_extensions,
            Opt::ShowHidden => o_.show_hidden = !o_.show_hidden,
            Opt::ShowSystem => o_.show_system = !o_.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs = !o_.path_breadcrumbs,
            Opt::FolderSizes => {
                o_.folder_sizes = !o_.folder_sizes;
                self.stats.clear();
            }
            Opt::Thumbnails => {
                let i = THUMBS.iter().position(|a| *a == o_.thumbnails).unwrap_or(0) as i32;
                o_.thumbnails = THUMBS[((i + d).rem_euclid(3)) as usize];
            }
            Opt::StoreRecents => {
                let i = RECENTS.iter().position(|a| *a == o_.store_recents).unwrap_or(0) as i32;
                o_.store_recents = RECENTS[((i + d).rem_euclid(3)) as usize];
            }
            Opt::CacheSize => {
                // Doubling or halving, within the bounds.
                let v = if d > 0 { o_.cache_mb.saturating_mul(2) } else { o_.cache_mb / 2 };
                o_.cache_mb = v.clamp(crate::settings::CACHE_MB_MIN, crate::settings::CACHE_MB_MAX);
            }
            Opt::SelectionBoxes => o_.show_selection_boxes = !o_.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open = !o_.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open = !o_.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent = !o_.double_click_parent,
            Opt::ClickSelect => {
                let i = CLICK_SELECT.iter().position(|a| *a == o_.click_select).unwrap_or(0) as i32;
                o_.click_select = CLICK_SELECT[((i + d).rem_euclid(CLICK_SELECT.len() as i32)) as usize];
            }
            Opt::CharKey => {
                let all = [CharKeyAction::TypeInFilter, CharKeyAction::JumpToName, CharKeyAction::Ignore];
                let i = all.iter().position(|a| *a == o_.char_key_action).unwrap_or(0) as i32;
                o_.char_key_action = all[((i + d).rem_euclid(3)) as usize];
            }
            Opt::NewTab => {
                let all = [NewTabShow::Current, NewTabShow::Home, NewTabShow::ThisPc];
                let i = all.iter().position(|a| *a == o_.new_tab_show).unwrap_or(0) as i32;
                o_.new_tab_show = all[((i + d).rem_euclid(3)) as usize];
            }
            Opt::NewWindow => {
                let i = NEW_WINDOW.iter().position(|a| *a == o_.new_window_show).unwrap_or(0) as i32;
                o_.new_window_show = NEW_WINDOW[((i + d).rem_euclid(NEW_WINDOW.len() as i32)) as usize];
            }
            Opt::Startup => {
                let all = [Startup::LastSession, Startup::Home, Startup::ThisPc];
                let i = all.iter().position(|a| *a == o_.startup).unwrap_or(0) as i32;
                o_.startup = all[((i + d).rem_euclid(3)) as usize];
            }
            Opt::ExplorerMenu => o_.explorer_menu = !o_.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete = !o_.confirm_delete,
            Opt::CheckUpdates => o_.check_updates = !o_.check_updates,
            Opt::KeyBindings | Opt::IgnoredExtensions => {}
            Opt::LocaleFolder => self.exec(Cmd::OpenConfigFolder),
            Opt::ThemeFolder => {
                if let Some(d) = crate::settings::config_dir() {
                    let dir = d.join("themes");
                    crate::scheme::prepare_folder(&dir);
                    crate::platform::open_in_explorer(&dir);
                }
            }
        }
    }

    /// Choices of an option shown as a dropdown: (label, selected, color sample).
    fn opt_choices(&self, o: Opt) -> Option<Vec<(String, bool, Option<Color32>)>> {
        let o_ = &self.opts;
        Some(match o {
            Opt::Language => {
                let mut v = vec![(tr("opt.language_auto"), o_.language == "auto", None)];
                v.extend(i18n::languages().into_iter().map(|(c, n)| (n, c == o_.language, None)));
                v
            }
            Opt::ColorScheme => crate::scheme::list()
                .into_iter()
                .map(|(id, name, bg)| (name, id.eq_ignore_ascii_case(&o_.color_scheme), Some(bg)))
                .collect(),
            Opt::CharKey => [
                (CharKeyAction::TypeInFilter, "opt.char_key.filter"),
                (CharKeyAction::JumpToName, "opt.char_key.jump"),
                (CharKeyAction::Ignore, "opt.char_key.ignore"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.char_key_action, None))
            .collect(),
            Opt::Thumbnails => THUMBS.iter().map(|a| (tr(thumbs_key(*a)), *a == o_.thumbnails, None)).collect(),
            Opt::ClickSelect => CLICK_SELECT.iter().map(|a| (tr(click_select_key(*a)), *a == o_.click_select, None)).collect(),
            Opt::StoreRecents => RECENTS.iter().map(|a| (tr(recents_key(*a)), *a == o_.store_recents, None)).collect(),
            Opt::NewTab => [
                (NewTabShow::Current, "opt.location.current"),
                (NewTabShow::Home, "opt.location.home"),
                (NewTabShow::ThisPc, "place.this_pc"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.new_tab_show, None))
            .collect(),
            Opt::NewWindow => NEW_WINDOW.iter().map(|a| (tr(new_window_key(*a)), *a == o_.new_window_show, None)).collect(),
            Opt::Startup => [
                (Startup::LastSession, "opt.location.last_session"),
                (Startup::Home, "opt.location.home"),
                (Startup::ThisPc, "place.this_pc"),
            ]
            .into_iter()
            .map(|(a, k)| (tr(k), a == o_.startup, None))
            .collect(),
            _ => return None,
        })
    }

    fn set_choice(&mut self, o: Opt, i: usize) {
        let o_ = &mut self.opts;
        match o {
            Opt::Language => {
                let mut codes: Vec<String> = vec!["auto".into()];
                codes.extend(i18n::languages().into_iter().map(|(c, _)| c));
                if let Some(c) = codes.get(i) {
                    o_.language = c.clone();
                    i18n::set_language(&o_.language);
                }
            }
            Opt::ColorScheme => {
                if let Some((id, _, _)) = crate::scheme::list().into_iter().nth(i) {
                    o_.color_scheme = id;
                }
            }
            Opt::CharKey => {
                o_.char_key_action = [CharKeyAction::TypeInFilter, CharKeyAction::JumpToName, CharKeyAction::Ignore][i.min(2)]
            }
            Opt::NewTab => o_.new_tab_show = [NewTabShow::Current, NewTabShow::Home, NewTabShow::ThisPc][i.min(2)],
            Opt::Thumbnails => o_.thumbnails = THUMBS[i.min(2)],
            Opt::ClickSelect => o_.click_select = CLICK_SELECT[i.min(CLICK_SELECT.len() - 1)],
            Opt::StoreRecents => o_.store_recents = RECENTS[i.min(2)],
            Opt::NewWindow => o_.new_window_show = NEW_WINDOW[i.min(NEW_WINDOW.len() - 1)],
            Opt::Startup => o_.startup = [Startup::LastSession, Startup::Home, Startup::ThisPc][i.min(2)],
            _ => {}
        }
    }

    fn opt_is_default(&self, o: Opt) -> bool {
        let d = crate::settings::Options::default();
        let o_ = &self.opts;
        let near = |a: f32, b: f32| (a - b).abs() < 0.005;
        match o {
            Opt::Language => o_.language == d.language,
            Opt::FontSize => near(o_.font_size, d.font_size),
            Opt::InspectorFontSize => near(o_.inspector_font_size, d.inspector_font_size),
            Opt::Spacing => near(o_.spacing, d.spacing),
            Opt::Animations => o_.animations == d.animations,
            Opt::RoundCorners => o_.round_corners == d.round_corners,
            Opt::FollowSystem => o_.follow_system_theme == d.follow_system_theme,
            Opt::ColorScheme => o_.color_scheme == d.color_scheme,
            Opt::AlternatingRows => o_.alternating_rows == d.alternating_rows,
            Opt::InactiveDim => near(o_.inactive_dim, d.inactive_dim),
            Opt::ShowExtensions => o_.show_extensions == d.show_extensions,
            Opt::ShowHidden => o_.show_hidden == d.show_hidden,
            Opt::ShowSystem => o_.show_system == d.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs == d.path_breadcrumbs,
            Opt::ShowTooltips => o_.show_tooltips == d.show_tooltips,
            Opt::FolderSizes => o_.folder_sizes == d.folder_sizes,
            Opt::Thumbnails => o_.thumbnails == d.thumbnails,
            Opt::CacheSize => o_.cache_mb == d.cache_mb,
            Opt::StoreRecents => o_.store_recents == d.store_recents,
            Opt::SelectionBoxes => o_.show_selection_boxes == d.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open == d.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open == d.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent == d.double_click_parent,
            Opt::ClickSelect => o_.click_select == d.click_select,
            Opt::Overscroll => o_.overscroll == d.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll == d.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll == d.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll == d.sidebar_smooth_scroll,
            Opt::CharKey => o_.char_key_action == d.char_key_action,
            Opt::NewTab => o_.new_tab_show == d.new_tab_show,
            Opt::NewWindow => o_.new_window_show == d.new_window_show,
            Opt::Startup => o_.startup == d.startup,
            Opt::ExplorerMenu => o_.explorer_menu == d.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete == d.confirm_delete,
            Opt::CheckUpdates => o_.check_updates == d.check_updates,
            Opt::KeyBindings => o_.key_bindings.is_empty(),
            Opt::IgnoredExtensions => o_.ignored_shell_extensions.is_empty(),
            Opt::LocaleFolder | Opt::ThemeFolder => true,
        }
    }

    fn reset_opt(&mut self, o: Opt) {
        let d = crate::settings::Options::default();
        let o_ = &mut self.opts;
        match o {
            Opt::Language => {
                o_.language = d.language;
                i18n::set_language(&o_.language);
            }
            Opt::FontSize => o_.font_size = d.font_size,
            Opt::InspectorFontSize => o_.inspector_font_size = d.inspector_font_size,
            Opt::Spacing => o_.spacing = d.spacing,
            Opt::Animations => o_.animations = d.animations,
            Opt::RoundCorners => o_.round_corners = d.round_corners,
            Opt::FollowSystem => o_.follow_system_theme = d.follow_system_theme,
            Opt::ColorScheme => o_.color_scheme = d.color_scheme.clone(),
            Opt::AlternatingRows => o_.alternating_rows = d.alternating_rows,
            Opt::InactiveDim => o_.inactive_dim = d.inactive_dim,
            Opt::ShowExtensions => o_.show_extensions = d.show_extensions,
            Opt::ShowHidden => o_.show_hidden = d.show_hidden,
            Opt::ShowSystem => o_.show_system = d.show_system,
            Opt::Breadcrumbs => o_.path_breadcrumbs = d.path_breadcrumbs,
            Opt::ShowTooltips => o_.show_tooltips = d.show_tooltips,
            Opt::FolderSizes => {
                o_.folder_sizes = d.folder_sizes;
                self.stats.clear();
            }
            Opt::Thumbnails => o_.thumbnails = d.thumbnails,
            Opt::CacheSize => o_.cache_mb = d.cache_mb,
            Opt::StoreRecents => o_.store_recents = d.store_recents,
            Opt::SelectionBoxes => o_.show_selection_boxes = d.show_selection_boxes,
            Opt::SingleClick => o_.single_click_open = d.single_click_open,
            Opt::SidebarSingleClick => o_.sidebar_single_click_open = d.sidebar_single_click_open,
            Opt::DoubleClickParent => o_.double_click_parent = d.double_click_parent,
            Opt::ClickSelect => o_.click_select = d.click_select,
            Opt::Overscroll => o_.overscroll = d.overscroll,
            Opt::ReverseScroll => o_.reverse_scroll = d.reverse_scroll,
            Opt::SmoothScroll => o_.smooth_scroll = d.smooth_scroll,
            Opt::SidebarSmoothScroll => o_.sidebar_smooth_scroll = d.sidebar_smooth_scroll,
            Opt::CharKey => o_.char_key_action = d.char_key_action,
            Opt::NewTab => o_.new_tab_show = d.new_tab_show,
            Opt::NewWindow => o_.new_window_show = d.new_window_show,
            Opt::Startup => o_.startup = d.startup,
            Opt::ExplorerMenu => o_.explorer_menu = d.explorer_menu,
            Opt::ConfirmDelete => o_.confirm_delete = d.confirm_delete,
            Opt::CheckUpdates => o_.check_updates = d.check_updates,
            Opt::KeyBindings => o_.key_bindings.clear(),
            Opt::IgnoredExtensions => {
                if !o_.ignored_shell_extensions.is_empty() {
                    o_.ignored_shell_extensions.clear();
                    self.toast(tr("ignored.restart"), false);
                }
            }
            Opt::LocaleFolder | Opt::ThemeFolder => {}
        }
    }

    fn options_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, choice: Option<(u8, Rect, usize)>) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut ids = Vec::new();
        let mut rows = Vec::new();
        let open_opt = choice.map(|(c, _, _)| OPTS[c as usize]);
        for o in OPTS {
            let mut row = self.option_row(o);
            let hl = match_name(&q, &row.title);
            if q.is_empty() || hl.is_some() || row.desc.as_ref().is_some_and(|d| d.to_lowercase().contains(&q)) {
                row.hl = hl.unwrap_or_default();
                row.reset = !self.opt_is_default(o);
                row.open = open_opt == Some(o);
                rows.push(row);
                ids.push(o);
            }
        }
        let footer = vec![
            (vec!["Up", "Down"], tr("hint.navigate")),
            (vec!["Left", "Right"], tr("hint.change")),
            (vec!["Enter"], tr("hint.use")),
            (vec!["Escape"], tr("hint.dismiss")),
        ];
        let mut spec = self.spec("options", tr("palette.options"), footer, true);
        spec.inert = choice.is_some();
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, &rows);
        // An open dropdown of choices owns the input.
        if let Some((ci, rect, mut sel)) = choice {
            let o = OPTS[ci as usize];
            let items: Vec<DItem> = self
                .opt_choices(o)
                .unwrap_or_default()
                .into_iter()
                .map(|(label, on, sw)| {
                    let d = DItem::new(label).radio(on);
                    match sw {
                        Some(c) => d.swatch(c),
                        None => d,
                    }
                })
                .collect();
            let pos = rect.left_bottom() + Vec2::new(0.0, 4.0);
            let next = match self.dropdown_ex(ctx, "optchoice", pos, &mut sel, &items, rect.width() + 16.0) {
                DResult::Close => None,
                DResult::Chose(i) => {
                    self.set_choice(o, i);
                    None
                }
                DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some((ci, rect, sel)),
            };
            return Some(Popup::Options { st, choice: next });
        }
        let mut choice = None;
        match ev {
            PEvent::Close => return None,
            PEvent::Activate(i) if ids[i] == Opt::KeyBindings => {
                return Some(Popup::KeyList { st: palette::PaletteState::default() });
            }
            PEvent::Activate(i) if ids[i] == Opt::IgnoredExtensions => {
                return Some(Popup::IgnoredExtensions { st: palette::PaletteState::default(), probed: false });
            }
            PEvent::Activate(i) => {
                let o = ids[i];
                let anchor = st.anchors.iter().find(|(r, _)| *r == i).map(|(_, rect)| *rect);
                match (self.opt_choices(o), anchor) {
                    (Some(list), Some(rect)) => {
                        let sel = list.iter().position(|(_, on, _)| *on).unwrap_or(0);
                        let ci = OPTS.iter().position(|x| *x == o).unwrap_or(0) as u8;
                        choice = Some((ci, rect, sel));
                    }
                    _ => self.change_option(o, 0, None),
                }
            }
            PEvent::Left(i) => self.change_option(ids[i], -1, None),
            PEvent::Right(i) => self.change_option(ids[i], 1, None),
            PEvent::SetValue(i, v) => self.change_option(ids[i], 0, Some(v)),
            PEvent::Reset(i) => self.reset_opt(ids[i]),
            _ => {}
        }
        Some(Popup::Options { st, choice })
    }

    /// Every command with its keys: choosing one changes its keys.
    fn key_list_palette(&mut self, ctx: &Context, mut st: palette::PaletteState) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut targets: Vec<Option<Cmd>> = Vec::new();
        for cat in Cat::ALL {
            let mut header = Some(PRow { header: true, expanded: true, icon: RowIcon::Glyph(cat.glyph()), title: tr(cat.key()), ..Default::default() });
            for info in commands::ALL.iter().filter(|i| i.cat == cat) {
                let title = tr(&format!("cmd.{}", info.id));
                let chips = commands::chips(info.cmd);
                let hl = match_name(&q, &title);
                if !q.is_empty() && hl.is_none() && !chips.iter().any(|c| c.to_lowercase().contains(&q)) {
                    continue;
                }
                // Searching: one list, each row with its category.
                if q.is_empty() {
                    if let Some(h) = header.take() {
                        rows.push(h);
                        targets.push(None);
                    }
                }
                rows.push(PRow {
                    title,
                    hl: hl.unwrap_or_default(),
                    right: RowRight::Chips(chips),
                    reset: self.opts.key_bindings.contains_key(info.id),
                    indent: if q.is_empty() { 14.0 } else { 0.0 },
                    category: (!q.is_empty()).then(|| (cat.glyph(), tr(cat.key()))),
                    ..Default::default()
                });
                targets.push(Some(info.cmd));
            }
        }
        // Opened: the first command, not its category.
        if !st.opened && q.is_empty() {
            st.select(1);
        }
        let mut spec = self.spec("keylist", tr("keys.list_placeholder"), self.basic_footer(), false);
        spec.title = Some(tr("keys.list_title"));
        match palette::show(ctx, &self.pal, &mut st, &spec, &rows) {
            PEvent::Close => return Some(Popup::Options { st: palette::PaletteState::default(), choice: None }),
            PEvent::Activate(i) => {
                if let Some(Some(cmd)) = targets.get(i) {
                    return Some(Popup::KeyEdit { cmd: *cmd, st: palette::PaletteState::default(), capture: false, pending: None, from_list: true });
                }
            }
            PEvent::Reset(i) => {
                if let Some(Some(cmd)) = targets.get(i) {
                    self.opts.key_bindings.remove(commands::info(*cmd).id);
                    self.save_options();
                }
            }
            _ => {}
        }
        Some(Popup::KeyList { st })
    }

    /// The keys of one command: removing them, adding one (pressed next),
    /// going back to the default ones.
    fn key_edit_palette(&mut self, ctx: &Context, cmd: Cmd, mut st: palette::PaletteState, mut capture: bool, mut pending: Option<String>, from_list: bool) -> Option<Popup> {
        enum Target {
            None,
            Remove(String),
            Add,
            Reset,
            Replace,
            Cancel,
        }
        let id = commands::info(cmd).id;
        let back = || {
            if from_list {
                Popup::KeyList { st: palette::PaletteState::default() }
            } else {
                Popup::Commands { st: palette::PaletteState::default(), open_cat: Some(commands::info(cmd).cat) }
            }
        };
        // The row to choose once the rows are made: "Add a key" after one was
        // pressed, "Cancel" when it belongs to another command.
        let mut choose: Option<Target> = None;
        if !st.opened {
            choose = Some(Target::Remove(String::new()));
        }
        if capture {
            if let Some(press) = self.capture_key(ctx) {
                capture = false;
                choose = Some(Target::Add);
                if let Some(b) = press {
                    let k = b.name();
                    if b.types_text() {
                        self.toast(tr("keys.needs_modifier"), true);
                    } else if !commands::keyboard_keys(cmd).contains(&k) {
                        if commands::conflicts(&k, cmd).is_empty() {
                            self.add_key(cmd, &k);
                        } else {
                            pending = Some(k);
                            choose = Some(Target::Cancel);
                        }
                    }
                }
            }
        }
        st.query.clear();
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        if let Some(k) = &pending {
            let names: Vec<String> = commands::conflicts(k, cmd).into_iter().map(|c| tr(&format!("cmd.{}", commands::info(c).id))).collect();
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::KEYBOARD),
                title: trf("keys.conflict", &[("key", &commands::chip(k)), ("names", &names.join(" / "))]),
                enabled: false,
                ..Default::default()
            });
            targets.push(Target::None);
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ACCEPT), title: tr("keys.replace"), ..Default::default() });
            targets.push(Target::Replace);
            rows.push(PRow { icon: RowIcon::Glyph(glyph::CLOSE), title: tr("keys.cancel"), ..Default::default() });
            targets.push(Target::Cancel);
        } else if capture {
            rows.push(PRow { icon: RowIcon::Glyph(glyph::KEYBOARD), title: tr("keys.press"), desc: Some(tr("keys.press.desc")), ..Default::default() });
            targets.push(Target::None);
        } else {
            rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::KEYBOARD), title: tr("keys.assigned"), ..Default::default() });
            targets.push(Target::None);
            let all = commands::keys(cmd);
            for k in &all {
                if commands::is_fixed(k) {
                    rows.push(PRow { title: commands::chip(k), desc: Some(tr("keys.fixed")), enabled: false, indent: 14.0, ..Default::default() });
                    targets.push(Target::None);
                } else {
                    let taken = commands::parse_binding(k).is_some_and(|b| b.taken_by_listing());
                    let desc = if taken { format!("{}  |  {}", tr("keys.remove_hint"), tr("keys.taken")) } else { tr("keys.remove_hint") };
                    rows.push(PRow { title: commands::chip(k), desc: Some(desc), action: Some(glyph::CLOSE), indent: 14.0, ..Default::default() });
                    targets.push(Target::Remove(k.clone()));
                }
            }
            if all.is_empty() {
                rows.push(PRow { title: tr("keys.none"), enabled: false, indent: 14.0, ..Default::default() });
                targets.push(Target::None);
            }
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: tr("keys.add"), desc: Some(tr("keys.add.desc")), ..Default::default() });
            targets.push(Target::Add);
            let defaults: Vec<String> = commands::default_keyboard_keys(cmd).iter().map(|k| commands::chip(k)).collect();
            let defaults = if defaults.is_empty() { tr("keys.none") } else { defaults.join("  ") };
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::RESET),
                title: tr("keys.reset"),
                desc: Some(trf("keys.reset.desc", &[("keys", &defaults)])),
                enabled: self.opts.key_bindings.contains_key(id),
                ..Default::default()
            });
            targets.push(Target::Reset);
        }
        if let Some(want) = choose {
            let at = targets.iter().position(|t| matches!((t, &want), (Target::Remove(_), Target::Remove(_)) | (Target::Add, Target::Add) | (Target::Cancel, Target::Cancel)));
            let at = at.or_else(|| targets.iter().position(|t| matches!(t, Target::Add)));
            if let Some(at) = at {
                st.select(at);
            }
        }
        let mut spec = self.spec("keyedit", String::new(), self.basic_footer(), false);
        spec.title = Some(trf("keys.title", &[("name", &tr(&format!("cmd.{id}")))]));
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, &rows);
        if capture {
            return Some(Popup::KeyEdit { cmd, st, capture, pending, from_list });
        }
        match ev {
            PEvent::Close if pending.is_some() => {
                pending = None;
                st.select(add_row(cmd));
            }
            PEvent::Close | PEvent::Back => return Some(back()),
            PEvent::Activate(i) | PEvent::Action(i) => match targets.get(i) {
                Some(Target::Remove(k)) => {
                    commands::remove_key(&mut self.opts.key_bindings, cmd, k);
                    self.save_options();
                }
                Some(Target::Add) => {
                    capture = true;
                    st.select(0);
                }
                Some(Target::Reset) if self.opts.key_bindings.contains_key(id) => {
                    self.opts.key_bindings.remove(id);
                    self.save_options();
                }
                Some(Target::Replace) => {
                    if let Some(k) = pending.take() {
                        for other in commands::conflicts(&k, cmd) {
                            commands::remove_key(&mut self.opts.key_bindings, other, &k);
                        }
                        self.add_key(cmd, &k);
                    }
                    st.select(add_row(cmd));
                }
                Some(Target::Cancel) => {
                    pending = None;
                    st.select(add_row(cmd));
                }
                _ => {}
            },
            _ => {}
        }
        Some(Popup::KeyEdit { cmd, st, capture, pending, from_list })
    }

    /// Adds a key to a command, saying so when the listing may take it.
    fn add_key(&mut self, cmd: Cmd, k: &str) {
        commands::add_key(&mut self.opts.key_bindings, cmd, k);
        self.save_options();
        if commands::parse_binding(k).is_some_and(|b| b.taken_by_listing()) {
            self.toast(tr("keys.taken"), false);
        }
    }

    /// The key pressed while waiting for one (taken from egui's input):
    /// Some(None) when Escape gave up, None while nothing was pressed.
    fn capture_key(&mut self, ctx: &Context) -> Option<Option<commands::Binding>> {
        let (events, mods) = ctx.input_mut(|i| {
            let events = i.events.clone();
            i.events.retain(|e| !matches!(e, egui::Event::Key { .. } | egui::Event::Text(_) | egui::Event::Copy | egui::Event::Cut | egui::Event::Paste(_)));
            (events, i.modifiers)
        });
        let insert = crate::platform::key_down(crate::app::VK_INSERT);
        for ev in events {
            let press = match ev {
                egui::Event::Key { key: Key::Escape, pressed: true, modifiers, .. } if !modifiers.ctrl && !modifiers.alt && !modifiers.shift => return Some(None),
                egui::Event::Key { key, physical_key, pressed: true, repeat: false, modifiers } => commands::Binding::from_press(key, physical_key, modifiers),
                // egui turns these keys into clipboard events.
                egui::Event::Copy => commands::Binding::from_press(if insert { Key::Insert } else { Key::C }, None, mods),
                egui::Event::Cut => commands::Binding::from_press(if crate::platform::key_down(crate::app::VK_DELETE) { Key::Delete } else { Key::X }, None, mods),
                egui::Event::Paste(_) => commands::Binding::from_press(if insert { Key::Insert } else { Key::V }, None, mods),
                _ => None,
            };
            if press.is_some() {
                return Some(press);
            }
        }
        // Without text on the clipboard egui sends nothing for Ctrl+V.
        if (mods.ctrl || mods.command) && crate::platform::key_down(crate::app::VK_V) {
            return Some(commands::Binding::from_press(Key::V, None, mods));
        }
        None
    }

    /// One line on a shell extension DLL: the items it adds to the context
    /// menu (as last seen), its class names and what they are registered for.
    fn ext_desc(&self, d: Option<&crate::shell_block::ExtDll>) -> String {
        use crate::shell_block::Role;
        let Some(d) = d else { return tr("ignored.not_registered") };
        let mut parts = Vec::new();
        let menus: Vec<&crate::shell_block::ExtClass> = d.classes.iter().filter(|c| c.roles.contains(&Role::ContextMenu)).collect();
        if !menus.is_empty() {
            let known: Vec<&Vec<String>> = menus.iter().filter_map(|c| self.state.extension_items.get(&c.clsid)).collect();
            let items: Vec<String> = known.iter().flat_map(|v| v.iter().cloned()).collect();
            if !items.is_empty() {
                parts.push(trf("ignored.items", &[("items", &items.join(", "))]));
            } else if self.ext_probing {
                parts.push(tr("ignored.probing"));
            } else if !known.is_empty() {
                parts.push(tr("ignored.no_items"));
            }
        }
        let first = d.classes.first().map(|c| c.name.clone()).unwrap_or_default();
        parts.push(if d.classes.len() > 1 {
            trf("ignored.more_classes", &[("name", &first), ("count", &(d.classes.len() - 1))])
        } else {
            first
        });
        let roles: std::collections::BTreeSet<Role> = d.classes.iter().flat_map(|c| c.roles.iter().copied()).collect();
        parts.push(roles.iter().map(|r| tr(r.label_key())).collect::<Vec<_>>().join("・"));
        if let Some(folder) = Path::new(&d.path).parent() {
            parts.push(folder.display().to_string());
        }
        parts.join("  |  ")
    }

    /// Edits the shell extensions kept out of FileR (`shell_block`). Each
    /// extension shows what it is registered for and which context menu
    /// items it adds, so one can tell what ignoring it removes.
    fn ignored_extensions_palette(&mut self, ctx: &Context, mut st: palette::PaletteState, mut probed: bool) -> Option<Popup> {
        enum Target {
            None,
            Add(String),
            Remove(String),
        }
        self.ensure_ext_scan();
        if !probed && self.ext_scan.is_some() {
            self.probe_extensions();
            probed = true;
        }
        let scan = self.ext_scan.clone();
        let find = |file: &str| scan.as_ref().and_then(|s| s.iter().find(|d| d.file.eq_ignore_ascii_case(file)));
        let q = st.query.trim().to_string();
        let ql = q.to_lowercase();
        let listed = self.opts.ignored_shell_extensions.clone();
        let is_listed = |name: &str| listed.iter().any(|l| l.eq_ignore_ascii_case(name));
        let matches = |d: &crate::shell_block::ExtDll| -> Option<Vec<(usize, usize)>> {
            if let Some(hl) = match_name(&ql, &d.file) {
                return Some(hl);
            }
            d.classes.iter().any(|c| c.name.to_lowercase().contains(&ql)).then(Vec::new)
        };
        let mut rows = Vec::new();
        let mut targets = Vec::new();
        // A full DLL file name ("Example64.dll") can be added as typed.
        if ql.ends_with(".dll") && !is_listed(&q) && !q.contains(['\\', '/']) {
            rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: trf("ignored.add", &[("name", &q)]), ..Default::default() });
            targets.push(Target::Add(q.clone()));
        }
        rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::CLOSE), title: tr("ignored.listed"), ..Default::default() });
        targets.push(Target::None);
        for name in &listed {
            if let Some(hl) = match_name(&ql, name) {
                let desc = format!("{}  |  {}", tr("ignored.remove_hint"), self.ext_desc(find(name)));
                rows.push(PRow { icon: RowIcon::Glyph(glyph::EXTENSION), title: name.clone(), hl, desc: Some(desc), indent: 14.0, ..Default::default() });
                targets.push(Target::Remove(name.clone()));
            }
        }
        match &scan {
            None => {
                rows.push(PRow { title: tr("ignored.scanning"), enabled: false, indent: 14.0, ..Default::default() });
                targets.push(Target::None);
            }
            Some(all) => {
                use crate::shell_block::Role;
                let sections = [
                    ("ignored.third_party", false),
                    ("ignored.windows", true),
                ];
                for (key, windows) in sections {
                    rows.push(PRow { header: true, expanded: true, icon: RowIcon::Glyph(glyph::EXTENSION), title: tr(key), ..Default::default() });
                    targets.push(Target::None);
                    for d in all.iter().filter(|d| d.windows == windows && !is_listed(&d.file)) {
                        // Windows' own extensions are many; only list the menu ones.
                        if windows && !d.classes.iter().any(|c| c.roles.contains(&Role::ContextMenu)) {
                            continue;
                        }
                        let Some(hl) = matches(d) else { continue };
                        rows.push(PRow { icon: RowIcon::Glyph(glyph::ADD), title: d.file.clone(), hl, desc: Some(self.ext_desc(Some(d))), indent: 14.0, ..Default::default() });
                        targets.push(Target::Add(d.file.clone()));
                    }
                }
            }
        }
        let mut spec = self.spec("ignored", tr("ignored.placeholder"), self.basic_footer(), false);
        let mut title = trf("ignored.status", &[("count", &crate::shell_block::blocked_classes())]);
        if let Some(name) = &self.ext_sample {
            title.push(' ');
            title.push_str(&trf("ignored.sample", &[("name", name)]));
        }
        spec.title = Some(title);
        match palette::show(ctx, &self.pal, &mut st, &spec, &rows) {
            PEvent::Close => return Some(Popup::Options { st: palette::PaletteState::default(), choice: None }),
            PEvent::Activate(i) => match targets.get(i) {
                Some(Target::Add(name)) => {
                    self.opts.ignored_shell_extensions.push(name.clone());
                    self.save_options();
                    st.query.clear();
                    self.toast(tr("ignored.restart"), false);
                }
                Some(Target::Remove(name)) => {
                    self.opts.ignored_shell_extensions.retain(|l| l != name);
                    self.save_options();
                    self.toast(tr("ignored.restart"), false);
                }
                _ => {}
            },
            _ => {}
        }
        Some(Popup::IgnoredExtensions { st, probed })
    }

    /// From a context menu item: finds the shell extension that adds it
    /// (from earlier lookups, or by looking at this menu now) and offers to
    /// ignore it.
    fn ignore_item_palette(
        &mut self,
        ctx: &Context,
        mut st: palette::PaletteState,
        label: String,
        target: crate::shell_menu::Target,
        mut probing: bool,
        mut found: Option<Option<String>>,
    ) -> Option<Popup> {
        self.ensure_ext_scan();
        if found.is_none() && self.ext_scan.is_some() {
            if let Some(dll) = self.extension_of_item(&label) {
                found = Some(Some(dll));
            } else if !probing {
                self.probe_target(target.clone());
                probing = true;
            } else if !self.ext_probing {
                found = Some(None);
            }
        }
        let mut rows = Vec::new();
        let message = match &found {
            None => trf("ignore_item.finding", &[("label", &label)]),
            Some(None) => trf("ignore_item.not_found", &[("label", &label)]),
            Some(Some(dll)) => trf("ignore_item.found", &[("label", &label), ("dll", dll)]),
        };
        if let Some(Some(dll)) = &found {
            let info = self.ext_scan.as_ref().and_then(|s| s.iter().find(|d| d.file.eq_ignore_ascii_case(dll)).cloned());
            rows.push(PRow {
                icon: RowIcon::Glyph(glyph::BLOCKED),
                title: trf("ignore_item.ignore", &[("dll", dll)]),
                desc: Some(format!("{}  |  {}", tr("ignore_item.ignore_desc"), self.ext_desc(info.as_ref()))),
                ..Default::default()
            });
        }
        let last = if matches!(found, Some(None)) { "ignore_item.close" } else { "ignore_item.cancel" };
        rows.push(PRow { icon: RowIcon::Glyph(glyph::CLOSE), title: tr(last), ..Default::default() });
        let mut spec = self.spec("ignore_item", message.clone(), self.basic_footer(), false);
        spec.title = Some(message);
        match palette::show(ctx, &self.pal, &mut st, &spec, &rows) {
            PEvent::Close => return None,
            PEvent::Activate(i) => {
                if let (Some(Some(dll)), 0) = (&found, i) {
                    if !self.opts.ignored_shell_extensions.iter().any(|l| l.eq_ignore_ascii_case(dll)) {
                        self.opts.ignored_shell_extensions.push(dll.clone());
                        self.save_options();
                    }
                    self.toast(tr("ignored.restart"), false);
                }
                return None;
            }
            _ => {}
        }
        if found.is_none() {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
        }
        Some(Popup::IgnoreItem { st, label, target, probing, found })
    }

    // ------------------------------------------------------------ context menu

    fn context_palette(
        &mut self,
        ctx: &Context,
        mut st: palette::PaletteState,
        token: u64,
        items: Vec<MenuItem>,
        mut stack: Vec<Vec<usize>>,
        paths: Vec<PathBuf>,
        anchor: Pos2,
        icons: std::collections::HashMap<Vec<usize>, egui::TextureHandle>,
    ) -> Option<Popup> {
        let q = st.query.trim().to_lowercase();
        let mut rows = Vec::new();
        let mut targets: Vec<(Vec<usize>, bool)> = Vec::new();
        let icon_of = |path: &Vec<usize>| icons.get(path).map(|t| RowIcon::Tex(t.id())).unwrap_or(RowIcon::None);
        if q.is_empty() {
            // As in File Pilot, a submenu opens in place under its item,
            // indented one step per level; the parent menu stays.
            #[allow(clippy::too_many_arguments)]
            fn tree(
                items: &[MenuItem],
                path: &mut Vec<usize>,
                depth: usize,
                expanded: &[Vec<usize>],
                icon_of: &dyn Fn(&Vec<usize>) -> RowIcon,
                rows: &mut Vec<PRow>,
                targets: &mut Vec<(Vec<usize>, bool)>,
            ) {
                for (i, it) in items.iter().enumerate() {
                    path.push(i);
                    let sub = !it.submenu.is_empty();
                    let open = sub && expanded.contains(path);
                    rows.push(PRow {
                        separator: it.separator,
                        title: it.text.clone(),
                        enabled: it.enabled,
                        submenu: sub,
                        expanded: open,
                        indent: depth as f32 * 24.0,
                        icon: icon_of(path),
                        right: verb_keys(&it.verb),
                        action: (!it.separator && verb_cmd(&it.verb).is_none()).then_some(glyph::BLOCKED),
                        ..Default::default()
                    });
                    targets.push((path.clone(), sub));
                    if open {
                        // A top-level group is set off by separators.
                        if depth == 0 {
                            rows.push(PRow { separator: true, ..Default::default() });
                            targets.push((Vec::new(), false));
                        }
                        tree(&it.submenu, path, depth + 1, expanded, icon_of, rows, targets);
                        if depth == 0 && !items.get(i + 1).is_some_and(|n| n.separator) {
                            rows.push(PRow { separator: true, ..Default::default() });
                            targets.push((Vec::new(), false));
                        }
                    }
                    path.pop();
                }
            }
            tree(&items, &mut Vec::new(), 0, &stack, &icon_of, &mut rows, &mut targets);
        } else {
            fn walk(items: &[MenuItem], path: &mut Vec<usize>, parent: &str, q: &str, rows: &mut Vec<PRow>, targets: &mut Vec<(Vec<usize>, bool)>) {
                for (i, it) in items.iter().enumerate() {
                    if it.separator {
                        continue;
                    }
                    path.push(i);
                    if it.submenu.is_empty() {
                        if let Some(hl) = match_name(q, &it.text) {
                            rows.push(PRow {
                                title: it.text.clone(),
                                hl,
                                trail: (!parent.is_empty()).then(|| parent.to_string()),
                                enabled: it.enabled,
                                action: verb_cmd(&it.verb).is_none().then_some(glyph::BLOCKED),
                                ..Default::default()
                            });
                            targets.push((path.clone(), false));
                        }
                    } else {
                        walk(&it.submenu, path, &it.text, q, rows, targets);
                    }
                    path.pop();
                }
            }
            walk(&items, &mut Vec::new(), "", &q, &mut rows, &mut targets);
            for (r, (p, _)) in rows.iter_mut().zip(&targets) {
                r.icon = icon_of(p);
            }
        }
        // File Pilot: a fixed-width menu at the pointer's x, below the title bar.
        let mut spec = self.spec("context", tr("palette.context"), Vec::new(), true);
        spec.width = 250.0;
        spec.anchor = Some(anchor);
        let ev = palette::show(ctx, &self.pal, &mut st, &spec, &rows);
        let mut invoke: Option<Vec<usize>> = None;
        if let PEvent::Action(i) = ev {
            // An item inside a submenu belongs to the extension of the
            // top-level entry ("7-Zip ›").
            if let Some(top) = targets.get(i).and_then(|(path, _)| path.first()).and_then(|&t| items.get(t)) {
                let label = if top.submenu.is_empty() { top.text.clone() } else { format!("{} ›", top.text) };
                let target = if paths.is_empty() {
                    crate::shell_menu::Target::Background(self.tab().path.clone())
                } else {
                    crate::shell_menu::Target::Items(paths.clone())
                };
                self.menus.close(token);
                return Some(Popup::IgnoreItem { st: palette::PaletteState::default(), label, target, probing: false, found: None });
            }
        }
        match ev {
            PEvent::Close => return None,
            PEvent::Back => {
                stack.pop();
            }
            PEvent::Left(i) => {
                // Collapse the submenu, or the one the item is in.
                if let Some((path, _)) = targets.get(i).cloned() {
                    if let Some(pos) = stack.iter().position(|p| *p == path) {
                        stack.remove(pos);
                    } else if path.len() > 1 {
                        let parent = path[..path.len() - 1].to_vec();
                        stack.retain(|p| !p.starts_with(&parent));
                        if let Some(row) = targets.iter().position(|(p, _)| *p == parent) {
                            st.sel = row;
                        }
                    }
                }
            }
            PEvent::Activate(i) | PEvent::Right(i) | PEvent::Tab(i) => {
                if let Some((path, sub)) = targets.get(i).cloned() {
                    if sub {
                        if st.query.trim().is_empty() {
                            // Toggle in place (Right only opens).
                            if !stack.contains(&path) {
                                stack.push(path);
                            } else if !matches!(ev, PEvent::Right(_)) {
                                stack.retain(|p| !p.starts_with(&path));
                            }
                        } else {
                            // From search results: open it in the full menu.
                            for n in 1..=path.len() {
                                let p = path[..n].to_vec();
                                if !stack.contains(&p) {
                                    stack.push(p);
                                }
                            }
                            st.query.clear();
                        }
                    } else if !matches!(ev, PEvent::Right(_)) && !path.is_empty() {
                        invoke = Some(path);
                    }
                }
            }
            _ => {}
        }
        if let Some(path) = invoke {
            let mut level: &Vec<MenuItem> = &items;
            let mut item: Option<&MenuItem> = None;
            for i in path {
                item = level.get(i);
                if let Some(it) = item {
                    level = &it.submenu;
                }
            }
            if let Some(it) = item {
                if !it.enabled {
                    return Some(Popup::Context { st, token, items, stack, paths, anchor, icons });
                }
                // The menu closes right away; the shell runs the command on
                // its own thread so a slow extension cannot freeze the UI.
                match verb_cmd(&it.verb) {
                    Some(cmd) => {
                        self.menus.close(token);
                        self.exec(cmd);
                    }
                    None => {
                        self.menus.invoke(token, self.hwnd, it.id);
                        // New > (a kind of file) in the empty area.
                        if paths.is_empty() && it.verb.starts_with('.') {
                            let dir = self.tab().path.clone();
                            let ext = it.verb.clone();
                            self.watch_new_file(self.active_panel, dir, &ext);
                        }
                    }
                }
            }
            for p in &mut self.panels {
                p.tab_mut().reload();
            }
            return None;
        }
        Some(Popup::Context { st, token, items, stack, paths, anchor, icons })
    }

    // ------------------------------------------------------------ dropdowns

    fn dropdown(&mut self, ctx: &Context, key: &str, pos: Pos2, sel: &mut usize, items: &[DItem]) -> DResult {
        self.dropdown_ex(ctx, key, pos, sel, items, 160.0)
    }

    fn dropdown_ex(&mut self, ctx: &Context, key: &str, pos: Pos2, sel: &mut usize, items: &[DItem], min_w: f32) -> DResult {
        let p = self.pal;
        let round = self.opts.round_corners;
        let font = FontId::proportional(self.font_px());
        let selectable: Vec<usize> = items.iter().enumerate().filter(|(_, d)| !d.sep && d.enabled).map(|(i, _)| i).collect();
        let mut result = DResult::None;
        // Moved with the arrow keys: the list scrolls to the chosen item.
        let mut by_key = false;
        let take = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, k));
        if take(Key::Escape) {
            return DResult::Close;
        }
        let movable: Vec<usize> = items.iter().enumerate().filter(|(_, d)| d.movable && d.enabled).map(|(i, _)| i).collect();
        if let Some(m) = movable.iter().position(|&i| i == *sel) {
            let ctrl = |k: Key| ctx.input_mut(|i| i.consume_key(Modifiers::CTRL, k));
            if ctrl(Key::ArrowUp) && m > 0 {
                return DResult::Moved(*sel, movable[m - 1], false);
            }
            if ctrl(Key::ArrowDown) && m + 1 < movable.len() {
                return DResult::Moved(*sel, movable[m + 1], true);
            }
        }
        if !selectable.is_empty() {
            let cur = selectable.iter().position(|&i| i == *sel).unwrap_or(0);
            if take(Key::ArrowDown) {
                *sel = selectable[(cur + 1).min(selectable.len() - 1)];
                by_key = true;
            }
            if take(Key::ArrowUp) {
                *sel = selectable[cur.saturating_sub(1)];
                by_key = true;
            }
            if !selectable.contains(sel) {
                *sel = selectable[0];
            }
            if take(Key::Space) && items[*sel].check_apart {
                return DResult::Toggled(*sel);
            }
            if take(Key::Enter) || take(Key::Space) {
                return DResult::Chose(*sel);
            }
        }
        let galley_w = |s: &str| ctx.fonts(|f| f.layout_no_wrap(s.to_string(), font.clone(), Color32::WHITE).size().x);
        let label_w = items.iter().map(|d| galley_w(&d.label)).fold(0.0, f32::max);
        let key_w = items.iter().map(|d| galley_w(&d.shortcut)).fold(0.0, f32::max);
        // Every label starts at the same x: when any item has an icon (or
        // can be dragged), the column is kept for all of them (File Pilot's
        // menus).
        let icon_col = items.iter().any(|d| d.glyph.is_some() || d.tex.is_some() || d.swatch.is_some() || d.movable);
        let right_col = items.iter().any(|d| d.radio.is_some() || d.checkbox.is_some());
        let extra = if icon_col { 24.0 } else { 0.0 } + if right_col { 30.0 } else { 0.0 };
        let width = (label_w + key_w + 80.0 + extra).clamp(min_w, 560.0);
        let row_h = (self.font_px() + 14.0).round();
        let screen = ctx.screen_rect();
        // The frame around the list: margins and stroke.
        let frame_h = 14.0;
        let total_h: f32 = items.iter().map(|d| if d.sep { 9.0 } else { row_h }).sum::<f32>() + frame_h;
        // A menu takes the height of the window below its title bar (the
        // window's buttons stay clear) and scrolls only when that is short.
        let top = screen.top() + TITLE_H;
        let bottom = screen.bottom() - 8.0;
        let max_h = (bottom - top).max(row_h * 3.0 + frame_h);
        // The whole menu's height as last shown (the estimate from the rows
        // can be off), so a menu above the point ends right at it. Not the
        // height it was cut to: a menu cut once would stay cut.
        let full_h_id = egui::Id::new(("dropdown_full_h", key));
        let full_h = ctx.data(|m| m.get_temp::<f32>(full_h_id)).unwrap_or(total_h);
        let h = full_h.min(max_h);
        let scrolls = full_h > max_h + 0.5;
        // A list that scrolls keeps its items clear of the scroll bar.
        let row_w = if scrolls { width - 18.0 } else { width };
        let x = pos.x.min(screen.right() - width - 8.0).max(screen.left() + 4.0);
        // Below the point; else above it when it fits there; else moved up
        // only as far as needed to fit (not pinned to the top of the window).
        let y = if pos.y + h <= bottom {
            pos.y.max(top)
        } else if pos.y - h >= top {
            pos.y - h
        } else {
            (bottom - h).max(top)
        };
        let list_max_h = (bottom - y - frame_h).max(row_h);

        // Dragging an item that can move: (item, pointer offset from its top).
        let drag_id = egui::Id::new(("dropdown_drag", key));
        let mut dragging: Option<(usize, f32)> = ctx.data(|m| m.get_temp(drag_id));
        let pointer_y = ctx.input(|i| i.pointer.latest_pos()).map(|p| p.y);
        // The movable items in the order they would have if dropped now.
        let mut live: Vec<usize> = movable.clone();
        let mut floating: Option<Rect> = None;
        let look = RowLook { p, round, font: font.clone(), icon_col, right_col, key_w };
        let mut content_h = 0.0;

        let area = egui::Area::new(egui::Id::new(("dropdown", key)))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(x, y))
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(round, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(6.0)
                    .show(ui, |ui| {
                        ui.set_width(width);
                        // Kept at full width so the scroll bar stays at the
                        // right edge, beside the (narrower) items.
                        // At least as tall as the items (up to what fits): the
                        // area would otherwise stay at the size it started
                        // with (egui's default of 400) or had last time.
                        let sa = egui::ScrollArea::vertical()
                            .max_height(list_max_h)
                            .min_scrolled_height((full_h - frame_h).min(list_max_h))
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                            ui.spacing_mut().item_spacing.y = 0.0;
                            let mut first_top: Option<f32> = None;
                            for (i, d) in items.iter().enumerate() {
                                if d.sep {
                                    let (r, _) = ui.allocate_exact_size(Vec2::new(row_w, 9.0), Sense::hover());
                                    ui.painter().hline(r.x_range(), r.center().y, Stroke::new(1.0_f32, p.border));
                                    continue;
                                }
                                let can_move = d.movable && d.enabled;
                                let sense = if can_move { Sense::click_and_drag() } else if d.enabled { Sense::click() } else { Sense::hover() };
                                let (r, resp) = ui.allocate_exact_size(Vec2::new(row_w, row_h), sense);
                                let mut draw_r = r;
                                if can_move {
                                    let k = movable.iter().position(|m| *m == i).unwrap_or(0);
                                    if resp.drag_started() {
                                        let grab = resp.interact_pointer_pos().map_or(row_h / 2.0, |pp| pp.y - r.top());
                                        ctx.data_mut(|m| m.insert_temp(drag_id, (i, grab)));
                                        dragging = Some((i, grab));
                                    }
                                    if resp.hovered() || dragging.is_some() {
                                        ui.ctx().set_cursor_icon(if dragging.is_some() { egui::CursorIcon::Grabbing } else { egui::CursorIcon::Grab });
                                    }
                                    // The first movable row is where the movable block starts.
                                    let top = *first_top.get_or_insert(r.top() - k as f32 * row_h);
                                    if let (Some((di, grab)), Some(py), true) = (dragging, pointer_y, k == 0) {
                                        // As with the columns: the dragged row trades places
                                        // with a neighbour once its middle passes the
                                        // neighbour's middle.
                                        let n = movable.len();
                                        let float_top = (py - grab).clamp(top, top + (n - 1) as f32 * row_h);
                                        let at = (((float_top + row_h / 2.0) - top) / row_h).floor().clamp(0.0, (n - 1) as f32) as usize;
                                        live.retain(|m| *m != di);
                                        live.insert(at.min(live.len()), di);
                                        floating = Some(Rect::from_min_size(Pos2::new(r.left(), float_top), Vec2::new(row_w, row_h)));
                                    }
                                    let slot = live.iter().position(|m| *m == i).unwrap_or(k);
                                    let goal = (slot as f32 - k as f32) * row_h;
                                    let secs = if dragging.is_some() { 0.12 } else { 0.0 };
                                    let dy = ctx.animate_value_with_time(egui::Id::new(("dropdown_row", key, i)), goal, secs);
                                    draw_r = r.translate(Vec2::new(0.0, dy));
                                }
                                if d.enabled && dragging.is_none() && resp.hovered() && ui.input(|i| i.pointer.delta() != Vec2::ZERO) {
                                    *sel = i;
                                }
                                if dragging.is_some_and(|(di, _)| di == i) {
                                    // Drawn following the pointer instead (below).
                                    continue;
                                }
                                // The checkbox of a `check_apart` item: hovered on its
                                // own, apart from the row.
                                let in_check = |pp: Pos2| d.check_apart && pp.x >= r.right() - CHECK_ZONE;
                                let on_check = d.enabled && resp.hover_pos().is_some_and(in_check);
                                let highlighted = d.enabled && *sel == i && dragging.is_none() && !on_check;
                                if highlighted && by_key {
                                    ui.scroll_to_rect_animation(r, None, egui::style::ScrollAnimation::none());
                                }
                                if on_check {
                                    let hr = Rect::from_center_size(Pos2::new(draw_r.right() - 16.0, draw_r.center().y), Vec2::splat(26.0));
                                    ui.painter().rect_filled(hr, widgets::radius(round, 5), p.hover);
                                }
                                paint_row(ui, &look, d, draw_r, highlighted);
                                if resp.clicked() {
                                    result = if resp.interact_pointer_pos().is_some_and(in_check) { DResult::Toggled(i) } else { DResult::Chose(i) };
                                }
                            }
                        });
                        content_h = sa.content_size.y;
                    });
            });
        let measured = content_h + frame_h;
        if content_h > 0.0 && (measured - full_h).abs() > 0.5 {
            ctx.data_mut(|m| m.insert_temp(full_h_id, measured));
            ctx.request_repaint();
        }
        if let Some((di, _)) = dragging {
            // The dragged row follows the pointer, on top of the others.
            if let Some(fr) = floating {
                let layer = egui::LayerId::new(egui::Order::Tooltip, egui::Id::new(("dropdown_float", key)));
                let fui = egui::Ui::new(ctx.clone(), egui::Id::new(("dropdown_float_ui", key)), egui::UiBuilder::new().layer_id(layer).max_rect(fr));
                paint_row(&fui, &look, &items[di], fr, true);
            }
            if !ctx.input(|i| i.pointer.primary_down()) {
                ctx.data_mut(|m| m.remove_temp::<(usize, f32)>(drag_id));
                if live != movable {
                    // The caller keeps the dragged item chosen where it went.
                    *sel = di;
                    return DResult::Reordered(live);
                }
                return DResult::None;
            }
            ctx.request_repaint();
            return DResult::None;
        }
        let outside = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pos| !area.response.rect.contains(pos));
        if outside && matches!(result, DResult::None) {
            return DResult::Close;
        }
        result
    }

    /// The menu of a details column header (on the working copy of the
    /// tab's columns).
    fn column_menu(&mut self, ctx: &Context, panel: u64, col: usize, pos: Pos2, mut sel: usize) -> Option<Popup> {
                use crate::columns::{self, FACTORY, FACTORY_WIDTHS};
                let at = self.col_order.iter().position(|c| *c == col).unwrap_or(0);
                let n = self.col_order.len();
                let factory_order = self.col_order == FACTORY;
                let factory_widths = FACTORY.iter().all(|c| (self.col_w[*c] - FACTORY_WIDTHS[*c]).abs() < 0.5);
                // "Default": the columns of the default view (Set as default).
                let def = crate::views::default_view();
                let def_w = columns::widths_from(&def.widths);
                let is_default = self.col_order == def.columns && def_w.iter().zip(self.col_w.iter()).all(|(a, b)| (a - b).abs() < 0.5);
                let mut items = vec![
                    DItem::new(tr("colmenu.shift_left")).g(glyph::SHIFT_LEFT).on(at > 0),
                    DItem::new(tr("colmenu.shift_right")).g(glyph::SHIFT_RIGHT).on(at + 1 < n),
                    DItem::new(tr("colmenu.fit")).g(glyph::FIT_WIDTH),
                    DItem::new(tr("colmenu.close")).g(glyph::CLOSE).keys(&tr("key.mouse_middle")).on(col != columns::NAME),
                    DItem::sep(),
                    DItem::cmd(Cmd::SizeAllColumnsToFit).g(glyph::FIT_WIDTH),
                    DItem::new(tr("colmenu.restore_default")).g(glyph::RESET).on(!is_default),
                    DItem::new(tr("colmenu.restore_factory")).g(glyph::RESET).on(!(factory_order && factory_widths)),
                    DItem::sep(),
                ];
                let first_choice = items.len();
                let list = columns::menu_order(&self.col_order);
                for &k in &list {
                    let (key, cols) = columns::CHOICES[k];
                    let on = cols.iter().all(|c| self.col_order.contains(c));
                    // The name column is always shown: it only moves.
                    let item = DItem::new(tr(key)).on(!cols.contains(&columns::NAME) || on).movable(on);
                    items.push(if cols.contains(&columns::NAME) { item } else { item.checkbox(on) });
                }
                match self.dropdown_ex(ctx, "colmenu", pos, &mut sel, &items, 260.0) {
                    DResult::Close => None,
                    DResult::Moved(a, b, after) if a >= first_choice && b >= first_choice => {
                        let (ca, cb) = (list[a - first_choice], list[b - first_choice]);
                        columns::move_choice(&mut self.col_order, ca, cb, after);
                        // The moved entry stays chosen where it went.
                        let now = columns::menu_order(&self.col_order);
                        let sel = first_choice + now.iter().position(|k| *k == ca).unwrap_or(0);
                        Some(Popup::ColumnMenu { panel, col, pos, sel })
                    }
                    DResult::Moved(..) => Some(Popup::ColumnMenu { panel, col, pos, sel }),
                    DResult::Reordered(seq) => {
                        let shown: Vec<usize> = seq.iter().filter(|i| **i >= first_choice).map(|i| list[*i - first_choice]).collect();
                        columns::reorder(&mut self.col_order, &shown);
                        // The dragged entry stays chosen where it went.
                        let moved = list.get(sel.wrapping_sub(first_choice)).copied();
                        let now = columns::menu_order(&self.col_order);
                        let sel = moved.and_then(|k| now.iter().position(|x| *x == k)).map_or(sel, |at| first_choice + at);
                        Some(Popup::ColumnMenu { panel, col, pos, sel })
                    }
                    DResult::Chose(i) => {
                        match i {
                            0 => columns::shift(&mut self.col_order, col, -1),
                            1 => columns::shift(&mut self.col_order, col, 1),
                            2 => self.fit_columns(panel, Some(col)),
                            3 => self.col_order.retain(|c| *c != col),
                            5 => self.fit_columns(panel, None),
                            6 => {
                                self.col_order = def.columns.clone();
                                self.col_w = def_w;
                            }
                            7 => {
                                self.col_order = FACTORY.to_vec();
                                self.col_w = FACTORY_WIDTHS;
                            }
                            _ if i >= first_choice => {
                                let k = list[i - first_choice];
                                if k == columns::CHOICES.iter().position(|c| c.1.contains(&columns::NAME)).unwrap_or(0) {
                                    return Some(Popup::ColumnMenu { panel, col, pos, sel: i });
                                }
                                columns::toggle(&mut self.col_order, columns::CHOICES[k].1);
                            }
                            _ => {}
                        }
                        None
                    }
                    DResult::None | DResult::Toggled(_) => Some(Popup::ColumnMenu { panel, col, pos, sel }),
                }
                }

    fn dropdown_popup(&mut self, ctx: &Context, popup: Popup) -> Option<Popup> {
        match popup {
            Popup::Hamburger { pos, mut sel, mut sub } => {
                const GDRIVE: usize = 7;
                let items = vec![
                    DItem::cmd_all(Cmd::GoTo).g(glyph::GOTO),
                    DItem::cmd(Cmd::Commands).g(glyph::COMMAND),
                    DItem::cmd(Cmd::Options).g(glyph::SETTINGS),
                    DItem::sep(),
                    DItem::cmd(Cmd::OpenConfigFolder).g(glyph::FOLDER),
                    DItem::cmd(Cmd::CheckUpdates).g(glyph::DOWNLOAD),
                    DItem::sep(),
                    DItem::cmd(Cmd::GoogleDrive).g(glyph::CLOUD).keys("\u{203A}"),
                    DItem::sep(),
                    DItem::cmd(Cmd::Quit).g(glyph::POWER),
                    DItem::sep(),
                    DItem::new(format!("FILER v{}", env!("CARGO_PKG_VERSION"))).on(false),
                ];
                let cmds = [Some(Cmd::GoTo), Some(Cmd::Commands), Some(Cmd::Options), None, Some(Cmd::OpenConfigFolder), Some(Cmd::CheckUpdates), None, None, None, Some(Cmd::Quit)];
                // Google Drive opens a menu of its own beside it (drawn first:
                // its keys and clicks come before the main menu's).
                let main_id = egui::Id::new(("dropdown", "hamburger"));
                let sub_id = egui::Id::new(("dropdown", "hamburger_gdrive"));
                if let (Some(mut ssel), Some(main_r)) = (sub, ctx.memory(|m| m.area_rect(main_id))) {
                    let row_h = (self.font_px() + 14.0).round();
                    let at = Pos2::new(main_r.right() - 4.0, main_r.top() + 6.0 + 5.0 * row_h + 2.0 * 9.0);
                    let (sub_items, acts) = self.gdrive_menu();
                    let left = ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
                    match self.dropdown(ctx, "hamburger_gdrive", at, &mut ssel, &sub_items) {
                        DResult::Chose(i) => {
                            if let Some(act) = acts.get(i).copied().flatten() {
                                self.gdrive_menu_act(act);
                            }
                            return self.popup.take();
                        }
                        DResult::Close => sub = None,
                        _ => sub = (!left).then_some(ssel),
                    }
                }
                if sub.is_none() && sel == GDRIVE && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                    sub = Some(0);
                }
                // Read apart: egui's context is locked inside `input`.
                let sub_rect = sub.and_then(|_| ctx.memory(|m| m.area_rect(sub_id)));
                let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
                let pressed_in_sub = matches!((press, sub_rect), (Some(p), Some(r)) if r.contains(p));
                match self.dropdown(ctx, "hamburger", pos, &mut sel, &items) {
                    // A click in the Google Drive menu is outside this one.
                    DResult::Close if pressed_in_sub => Some(Popup::Hamburger { pos, sel, sub }),
                    DResult::Close => None,
                    DResult::Chose(GDRIVE) => Some(Popup::Hamburger { pos, sel: GDRIVE, sub: Some(sub.unwrap_or(0)) }),
                    DResult::Chose(i) => {
                        let Some(Some(cmd)) = cmds.get(i).copied() else { return None };
                        self.exec(cmd);
                        self.popup.take()
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Hamburger { pos, sel, sub }),
                }
            }
            Popup::ColumnMenu { panel, col, pos, sel } => {
                // The column menu works on the tab's own columns.
                self.swap_columns(panel);
                let next = self.column_menu(ctx, panel, col, pos, sel);
                self.swap_columns(panel);
                next
            }
            Popup::SidebarMenu { section, pos, mut sel } => {
                use crate::settings::SidebarLayout;
                let title = |s: &str| tr(&format!("sidebar.{s}"));
                let mut items: Vec<DItem> = Vec::new();
                // What each row does: 0 = new bookmark folder, 1 = item,
                // 2 = section (with its items), 9 = nothing.
                let mut what: Vec<(u8, String, &'static str)> = Vec::new();
                if section == Some("bookmarks") {
                    items.push(DItem::new(tr("bookmarks.new_folder")).g(glyph::FOLDER));
                    what.push((0, String::new(), ""));
                    items.push(DItem::sep());
                    what.push((9, String::new(), ""));
                }
                // On a section or an item: every section with its items, as a
                // tree. On the empty part of the sidebar: the sections only.
                let tree = section.is_some();
                items.push(DItem::new(tr(if tree { "sidebar.menu_tree" } else { "sidebar.menu_sections" })).on(false));
                what.push((9, String::new(), ""));
                let layout = self.state.sidebar.clone();
                for s in layout.sections() {
                    let shown = !layout.hidden_sections.iter().any(|h| h == s);
                    let children = if tree && matches!(s, "storage" | "places") { self.sidebar_items(s) } else { Vec::new() };
                    let any_child = children.is_empty() || children.iter().any(|e| !layout.hidden_items.contains(&e.key));
                    items.push(DItem::new(title(s)).checkbox(shown && any_child));
                    what.push((2, s.to_string(), s));
                    for e in children {
                        let on = shown && !layout.hidden_items.contains(&e.key);
                        items.push(DItem::new(e.label.clone()).checkbox(on).indent(18.0));
                        what.push((1, e.key.clone(), s));
                    }
                }
                match self.dropdown_ex(ctx, "sidebarmenu", pos, &mut sel, &items, 240.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => match what.get(i).cloned() {
                        Some((0, _, _)) => {
                            self.bookmark_op(crate::app::BmOp::NewFolder(None));
                            None
                        }
                        Some((1, key, sec)) => {
                            let lay = &mut self.state.sidebar;
                            let section_shown = !lay.hidden_sections.iter().any(|h| h == sec);
                            if !section_shown {
                                // Turning an item on shows its section, with that item only.
                                lay.hidden_sections.retain(|h| h != sec);
                                let keys: Vec<String> = self.sidebar_items(sec).into_iter().map(|e| e.key).collect();
                                let lay = &mut self.state.sidebar;
                                for k in keys {
                                    if k != key && !lay.hidden_items.contains(&k) {
                                        lay.hidden_items.push(k);
                                    }
                                }
                                lay.hidden_items.retain(|k| *k != key);
                            } else {
                                SidebarLayout::toggle(&mut lay.hidden_items, &key);
                                // The last item turned off hides the section too.
                                let keys: Vec<String> = self.sidebar_items(sec).into_iter().map(|e| e.key).collect();
                                let lay = &mut self.state.sidebar;
                                if keys.iter().all(|k| lay.hidden_items.contains(k)) {
                                    lay.hidden_sections.push(sec.to_string());
                                    lay.hidden_items.retain(|k| !keys.contains(k));
                                }
                            }
                            self.save_state();
                            Some(Popup::SidebarMenu { section, pos, sel })
                        }
                        Some((2, key, sec)) => {
                            // A section turns on or off with all its items.
                            let keys: Vec<String> = if tree { self.sidebar_items(sec).into_iter().map(|e| e.key).collect() } else { Vec::new() };
                            let lay = &mut self.state.sidebar;
                            let shown = !lay.hidden_sections.iter().any(|h| *h == key);
                            let any_child = keys.is_empty() || keys.iter().any(|k| !lay.hidden_items.contains(k));
                            if shown && any_child {
                                lay.hidden_sections.push(key);
                            } else {
                                lay.hidden_sections.retain(|h| *h != key);
                            }
                            lay.hidden_items.retain(|k| !keys.contains(k));
                            self.save_state();
                            Some(Popup::SidebarMenu { section, pos, sel })
                        }
                        _ => Some(Popup::SidebarMenu { section, pos, sel }),
                    },
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::SidebarMenu { section, pos, sel }),
                }
            }
            Popup::TabMenu { panel, tab, pos, mut sel } => {
                let cmds = [
                    Some(Cmd::ShiftTabLeft),
                    Some(Cmd::ShiftTabRight),
                    None,
                    Some(Cmd::DuplicateTab),
                    Some(Cmd::DuplicateTabNewWindow),
                    None,
                    Some(Cmd::ToggleTabLock),
                    None,
                    Some(Cmd::CloseTab),
                    Some(Cmd::CloseOtherTabs),
                    Some(Cmd::CloseLeftTabs),
                    Some(Cmd::CloseRightTabs),
                    Some(Cmd::CloseAllTabs),
                    None,
                    Some(Cmd::ReopenClosedTab),
                ];
                let locks: Vec<bool> = self.panel(panel).map(|p| p.tabs.iter().map(|t| t.locked).collect()).unwrap_or_default();
                let n = locks.len();
                let locked = locks.get(tab).copied().unwrap_or(false);
                let any_open = |pick: &dyn Fn(usize) -> bool| locks.iter().enumerate().any(|(k, l)| !*l && pick(k));
                let items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| match c {
                        None => DItem::sep(),
                        Some(c) => {
                            let enabled = match c {
                                Cmd::ShiftTabLeft => tab > 0,
                                Cmd::ShiftTabRight => tab + 1 < n,
                                Cmd::CloseTab => !locked,
                                Cmd::CloseLeftTabs => any_open(&|k| k < tab),
                                Cmd::CloseRightTabs => any_open(&|k| k > tab),
                                Cmd::CloseOtherTabs => any_open(&|k| k != tab),
                                Cmd::CloseAllTabs => any_open(&|_| true),
                                Cmd::ReopenClosedTab => !self.closed_tabs.is_empty(),
                                _ => true,
                            };
                            let d = DItem::cmd(*c).on(enabled);
                            if *c == Cmd::ToggleTabLock {
                                d.keys(&tr("key.double_click")).checkbox(locked)
                            } else {
                                d
                            }
                        }
                    })
                    .collect();
                match self.dropdown(ctx, "tabmenu", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        if let Some(p) = self.panel_mut(panel) {
                            p.active = tab.min(p.tabs.len().saturating_sub(1));
                        }
                        if let Some(c) = cmds[i] {
                            self.exec(c);
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::TabMenu { panel, tab, pos, sel }),
                }
            }
            Popup::StripMenu { panel, pos, mut sel } => {
                let cmds = [Cmd::NewTab, Cmd::ReopenClosedTab];
                let items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| DItem::cmd(*c).on(*c != Cmd::ReopenClosedTab || !self.closed_tabs.is_empty()))
                    .collect();
                match self.dropdown(ctx, "stripmenu", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        self.side_focus = false;
                        self.exec(cmds[i]);
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::StripMenu { panel, pos, sel }),
                }
            }
            Popup::TabList { panel, pos, mut sel } => {
                let tabs: Vec<(String, PathBuf, bool)> = self
                    .panel(panel)
                    .map(|p| p.tabs.iter().enumerate().map(|(i, t)| (t.title(), t.path.clone(), i == p.active)).collect())
                    .unwrap_or_default();
                let items: Vec<DItem> = tabs
                    .iter()
                    .map(|(t, path, active)| DItem::new(t.clone()).tex(self.icons.item_icon(&icon_source(path), 32)).check(*active))
                    .collect();
                match self.dropdown(ctx, "tablist", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = self.panel_mut(panel) {
                            p.active = i;
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::TabList { panel, pos, sel }),
                }
            }
            Popup::Folder { panel, dir, pos, mut sel, items } => {
                let list: Vec<DItem> = if items.is_empty() {
                    vec![DItem::new(tr("dropdown.no_subfolders")).on(false)]
                } else {
                    items
                        .iter()
                        .map(|p| {
                            let label = if fsutil::is_this_pc(&dir) { fsutil::Entry::drive(&crate::platform::DriveInfo { root: p.clone(), letter: p.to_string_lossy().chars().next().unwrap_or('?'), label: String::new(), kind: crate::platform::drive_kind(&p.to_string_lossy()), total: 0, free: 0 }).name } else { fsutil::display_name(p) };
                            DItem::new(label).tex(self.icons.item_icon(&icon_source(p), 32))
                        })
                        .collect()
                };
                match self.dropdown(ctx, "folder", pos, &mut sel, &list) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = items.get(i) {
                            self.active_panel = panel;
                            self.tab_mut().navigate(p.clone());
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Folder { panel, dir, pos, sel, items }),
                }
            }
            Popup::History { panel, pos, mut sel } => {
                let (back, fwd, cur) = self
                    .panel(panel)
                    .map(|p| (p.tab().back.clone(), p.tab().forward.clone(), p.tab().path.clone()))
                    .unwrap_or_default();
                let mut paths: Vec<PathBuf> = fwd.iter().cloned().collect();
                paths.push(cur.clone());
                paths.extend(back.iter().rev().cloned());
                let items: Vec<DItem> = paths
                    .iter()
                    .map(|p| DItem::new(fsutil::display_name(p)).tex(self.icons.item_icon(&icon_source(p), 32)).check(*p == cur))
                    .collect();
                match self.dropdown(ctx, "history", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        let fwd_n = fwd.len();
                        if i < fwd_n {
                            for _ in 0..(fwd_n - i) {
                                self.tab_mut().go_forward();
                            }
                        } else if i > fwd_n {
                            for _ in 0..(i - fwd_n) {
                                self.tab_mut().go_back();
                            }
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::History { panel, pos, sel }),
                }
            }
            Popup::Types { panel, pos, mut sel } => {
                let (types, hidden) = self
                    .panel(panel)
                    .map(|p| (p.tab().types(), p.tab().hidden_types.clone()))
                    .unwrap_or_default();
                let mut items = vec![DItem::new(tr("dropdown.all_types")).check(hidden.is_empty()), DItem::sep()];
                for t in &types {
                    // The kind's name, with the extension at the right.
                    let label = fsutil::ext_type_label(t, false);
                    let ext = if t.is_empty() { String::new() } else { format!(".{t}") };
                    items.push(DItem::new(label).keys(&ext).check(!hidden.contains(t)));
                }
                match self.dropdown(ctx, "types", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = self.panel_mut(panel) {
                            let tab = p.tab_mut();
                            if i == 0 {
                                tab.hidden_types.clear();
                            } else if let Some(t) = types.get(i - 2) {
                                if !tab.hidden_types.remove(t) {
                                    tab.hidden_types.insert(t.clone());
                                }
                            }
                            tab.mark_dirty();
                        }
                        Some(Popup::Types { panel, pos, sel })
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Types { panel, pos, sel }),
                }
            }
            Popup::Recents { pos, mut sel } => {
                let recents: Vec<PathBuf> = self.state.recents.iter().filter(|p| fsutil::is_unc(p) || p.exists()).take(25).cloned().collect();
                let items: Vec<DItem> = if recents.is_empty() {
                    vec![DItem::new(tr("dropdown.no_recents")).on(false)]
                } else {
                    recents.iter().map(|p| DItem::new(fsutil::display_name(p)).tex(self.icons.item_icon(&icon_source(p), 32)).keys(&compact(p.parent().unwrap_or(p)))).collect()
                };
                match self.dropdown(ctx, "recents", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(p) = recents.get(i).cloned() {
                            if p.is_dir() {
                                self.tab_mut().navigate(p);
                            } else {
                                self.open_file(&p);
                            }
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::Recents { pos, sel }),
                }
            }
            Popup::PanelMenu { panel, pos, mut sel } => {
                // File Pilot's panel menu: every row has an icon, toggles
                // carry a checkbox at the right.
                let (inspector, subfolders) = self
                    .panel(panel)
                    .map(|p| (p.inspector.is_some(), p.tab().subfolders))
                    .unwrap_or_default();
                let (ext, hidden, system) = (self.opts.show_extensions, self.opts.show_hidden, self.opts.show_system);
                let cmds: Vec<Option<Cmd>> = vec![
                    Some(Cmd::ToggleSubfolders),
                    None,
                    Some(Cmd::ResetView),
                    Some(Cmd::SetDefaultView),
                    Some(Cmd::ResetDefaultView),
                    None,
                    Some(Cmd::ToggleInspector),
                    None,
                    Some(Cmd::SplitRight),
                    Some(Cmd::SplitBottom),
                    None,
                    Some(Cmd::NewTab),
                    Some(Cmd::CloseTab),
                    None,
                    Some(Cmd::Options),
                    Some(Cmd::OpenFileExplorer),
                    Some(Cmd::OpenConsole),
                    None,
                    Some(Cmd::ToggleExtensions),
                    Some(Cmd::ToggleHidden),
                    Some(Cmd::ToggleSystem),
                ];
                let items: Vec<DItem> = cmds
                    .iter()
                    .map(|c| match c {
                        None => DItem::sep(),
                        Some(c) => {
                            let d = DItem::cmd_all(*c);
                            match c {
                                Cmd::ToggleSubfolders => d.g(glyph::SUBFOLDERS).checkbox(subfolders),
                                Cmd::ToggleInspector => d.g(glyph::EYE).checkbox(inspector),
                                Cmd::ResetView => d.g(glyph::RESET),
                                Cmd::SetDefaultView => d.g(glyph::PIN),
                                Cmd::ResetDefaultView => d.g(glyph::RESET).on(crate::views::has_own_default()),
                                Cmd::SplitRight => d.g(glyph::SPLIT_V),
                                Cmd::SplitBottom => d.g(glyph::SPLIT_H),
                                Cmd::NewTab => d.g(glyph::NEW_TAB),
                                Cmd::CloseTab => {
                                    let keys = format!("{}   {}", tr("key.mouse_middle"), d.shortcut);
                                    d.g(glyph::CLOSE).keys(&keys)
                                }
                                Cmd::Options => d.g(glyph::SETTINGS),
                                Cmd::OpenFileExplorer => d.g(glyph::EXPLORER),
                                Cmd::OpenConsole => d.g(glyph::COMMAND),
                                Cmd::ToggleExtensions => d.g(glyph::EXTENSION).checkbox(ext),
                                Cmd::ToggleHidden => d.g(glyph::HIDDEN).checkbox(hidden),
                                Cmd::ToggleSystem => d.g(glyph::SYSTEM).checkbox(system).on(hidden),
                                _ => d,
                            }
                        }
                    })
                    .collect();
                match self.dropdown(ctx, "panelmenu", pos, &mut sel, &items) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        self.active_panel = panel;
                        if let Some(c) = cmds[i] {
                            self.exec(c);
                        }
                        self.popup.take()
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::PanelMenu { panel, pos, sel }),
                }
            }
            Popup::InspectorFilter { panel, anchor, mut sel } => {
                let nearest = self.panel(panel).and_then(|p| p.inspector.as_ref()).map(|i| i.nearest).unwrap_or(false);
                let items = [DItem::new(tr("inspector.nearest")).check(nearest), DItem::new(tr("inspector.bilinear")).check(!nearest)];
                let h = 2.0 * (self.font_px() + 14.0).round() + 14.0;
                let pos = Pos2::new(anchor.x, anchor.y - h - 4.0);
                match self.dropdown_ex(ctx, "inspector_filter", pos, &mut sel, &items, 120.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            insp.nearest = i == 0;
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::InspectorFilter { panel, anchor, sel }),
                }
            }
            Popup::InspectorChannels { panel, anchor, mut sel } => {
                let Some((available, shown)) = self.panel(panel).and_then(|p| p.inspector.as_ref()).and_then(|i| i.channels()) else {
                    return None;
                };
                let names = ["inspector.channel_red", "inspector.channel_green", "inspector.channel_blue", "inspector.channel_alpha"];
                let all: String = "RGBA".chars().zip(available).filter(|(_, on)| *on).map(|(c, _)| c).collect();
                let all = if all.is_empty() { "RGB".to_string() } else if available[..3].iter().all(|&on| !on) { format!("RGB{all}") } else { all };
                let every = shown.iter().zip(available).all(|(&s, a)| s || !a) && shown[..3].iter().any(|&on| on);
                let mut items = vec![DItem::new(all).checkbox(every).check_apart(), DItem::sep()];
                items.extend(names.iter().enumerate().map(|(c, n)| DItem::new(tr(n)).checkbox(shown[c]).on(available[c]).check_apart()));
                let h = 4.0 * (self.font_px() + 14.0).round() + 9.0 + (self.font_px() + 14.0).round() + 14.0;
                let pos = Pos2::new(anchor.x, anchor.y - h - 4.0);
                match self.dropdown_ex(ctx, "inspector_channels", pos, &mut sel, &items, 140.0) {
                    DResult::Close => None,
                    DResult::Chose(0) => {
                        if let Some(i) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            i.all_channels();
                        }
                        None
                    }
                    DResult::Chose(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            insp.solo_channel(i - 2);
                        }
                        None
                    }
                    DResult::Toggled(i) => {
                        if let Some(insp) = self.panel_mut(panel).and_then(|p| p.inspector.as_mut()) {
                            if i == 0 {
                                insp.all_channels();
                            } else {
                                insp.toggle_channel(i - 2);
                            }
                        }
                        Some(Popup::InspectorChannels { panel, anchor, sel })
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) => Some(Popup::InspectorChannels { panel, anchor, sel }),
                }
            }
            Popup::MarkdownTheme { anchor, mut sel } => {
                use crate::markdown::{label, LIGHT_END, THEMES};
                let mut items = Vec::new();
                let mut ids = Vec::new();
                for (i, id) in THEMES.iter().enumerate() {
                    if i == 1 || i == LIGHT_END {
                        items.push(DItem::sep());
                        ids.push("");
                    }
                    items.push(DItem::new(label(id)).check(*id == self.opts.markdown_theme));
                    ids.push(*id);
                }
                let row = (self.font_px() + 14.0).round();
                let h = THEMES.len() as f32 * row + 2.0 * 9.0 + 14.0;
                let pos = Pos2::new(anchor.x, anchor.y - h - 4.0);
                match self.dropdown_ex(ctx, "markdown_theme", pos, &mut sel, &items, 160.0) {
                    DResult::Close => None,
                    DResult::Chose(i) => {
                        if let Some(id) = ids.get(i).filter(|id| !id.is_empty()) {
                            self.opts.markdown_theme = id.to_string();
                        }
                        None
                    }
                    DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_) => Some(Popup::MarkdownTheme { anchor, sel }),
                }
            }
            Popup::ViewMenu { panel, pos, sel } => {
                if self.view_popup(ctx, panel, pos) {
                    Some(Popup::ViewMenu { panel, pos, sel })
                } else {
                    None
                }
            }
            other => Some(other),
        }
    }

    /// File Pilot's view popup: the views stacked at their zoom position
    /// (extra large icons on top, details at the bottom) with a vertical zoom
    /// slider on the right. `anchor` is the top-right corner of the button.
    /// Returns false when it should close.
    fn view_popup(&mut self, ctx: &Context, panel: u64, anchor: Pos2) -> bool {
        let p = self.pal;
        let round = self.opts.round_corners;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            return false;
        }
        let Some((zoom, current)) = self.panel(panel).map(|pn| (pn.tab().zoom, pn.tab().view)) else {
            return false;
        };
        let font = FontId::proportional(self.font_px());
        let row_h = (self.font_px() + 8.0).round();
        let range = 10.0 * row_h; // 100% of the slider
        let width = 190.0;
        let height = range + row_h + 20.0;
        let pos = Pos2::new(anchor.x - width, anchor.y - height - 6.0);
        let views = [
            ViewMode::XlIcons,
            ViewMode::LargeIcons,
            ViewMode::MediumIcons,
            ViewMode::List,
            ViewMode::Tree,
            ViewMode::Details,
        ];
        let mut set_zoom: Option<u32> = None;
        let mut set_view: Option<ViewMode> = None;
        let area = egui::Area::new(egui::Id::new("view_popup"))
            .order(egui::Order::Foreground)
            .fixed_pos(pos)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(round, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(10.0)
                    .show(ui, |ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(width - 20.0, height - 20.0), Sense::hover());
                        let bottom = r.bottom() - row_h / 2.0;
                        let y_of = |z: u32| bottom - range * z as f32 / 100.0;
                        let list_r = r.right() - 30.0;
                        for v in views {
                            let cy = y_of(v.default_zoom());
                            let item = Rect::from_min_max(Pos2::new(r.left(), cy - row_h / 2.0 + 1.0), Pos2::new(list_r, cy + row_h / 2.0 - 1.0));
                            let resp = ui.interact(item, ui.id().with(("view", v.label_key())), Sense::click());
                            if v == current {
                                ui.painter().rect_filled(item, widgets::radius(round, 4), p.accent);
                            } else if resp.hovered() {
                                ui.painter().rect_filled(item, widgets::radius(round, 4), p.accent.gamma_multiply(0.4));
                            }
                            ui.painter().hline(item.x_range(), item.bottom() + 1.0, Stroke::new(1.0_f32, p.border));
                            let g = match v {
                                ViewMode::Details => glyph::LIST,
                                ViewMode::Tree => glyph::TREE,
                                ViewMode::List => glyph::LIST,
                                _ => glyph::IMAGE,
                            };
                            paint_glyph(ui, Pos2::new(item.left() + 14.0, cy), g, 13.0, p.text);
                            ui.painter().text(Pos2::new(item.left() + 30.0, cy), Align2::LEFT_CENTER, tr(v.label_key()), font.clone(), p.text);
                            let cmd = match v {
                                ViewMode::Details => Cmd::ViewDetails,
                                ViewMode::Tree => Cmd::ViewTree,
                                ViewMode::List => Cmd::ViewList,
                                ViewMode::MediumIcons => Cmd::ViewMediumIcons,
                                ViewMode::LargeIcons => Cmd::ViewLargeIcons,
                                ViewMode::XlIcons => Cmd::ViewXlIcons,
                            };
                            let info = commands::info(cmd);
                            let tip = format!(
                                "{} {}",
                                trf("bottom.cmd", &[("name", &tr(&format!("cmd.{}", info.id)))]),
                                commands::first_chip(cmd)
                            );
                            if resp.on_hover_text(tip).clicked() {
                                set_view = Some(v);
                            }
                        }
                        // Vertical slider: drag the knob (the track itself does not jump).
                        let track = Rect::from_min_max(Pos2::new(r.right() - 12.0, y_of(100)), Pos2::new(r.right() - 6.0, y_of(0)));
                        ui.painter().rect_filled(track.expand2(Vec2::new(0.0, 3.0)), egui::CornerRadius::same(3), p.control);
                        let knob = Pos2::new(track.center().x, y_of(zoom));
                        let knob_rect = Rect::from_center_size(knob, Vec2::splat(18.0));
                        let kresp = ui.interact(knob_rect, ui.id().with("view_knob"), Sense::drag());
                        let knob_color = if kresp.hovered() || kresp.dragged() { Color32::from_gray(225) } else { p.accent };
                        ui.painter().circle_filled(knob, 8.0, knob_color);
                        ui.painter().circle_stroke(knob, 8.0, Stroke::new(1.0_f32, p.accent));
                        if kresp.dragged() {
                            if let Some(pt) = ctx.pointer_latest_pos() {
                                let f = ((y_of(0) - pt.y) / range).clamp(0.0, 1.0);
                                set_zoom = Some((f * 100.0).round() as u32);
                            }
                        }
                    });
            });
        if let Some(pn) = self.panel_mut(panel) {
            let t = pn.tab_mut();
            if let Some(v) = set_view {
                t.set_view(v);
            }
            if let Some(z) = set_zoom {
                t.set_zoom(z);
            }
        }
        if set_view.is_some() {
            return false;
        }
        // Close on a click outside, or when the pointer wanders well away
        // from the popup and its button (File Pilot closes on leaving).
        let popup_rect = area.response.rect;
        let button = Rect::from_min_max(Pos2::new(anchor.x - 260.0, anchor.y), Pos2::new(anchor.x, anchor.y + 40.0));
        let near = |pt: Pos2| popup_rect.expand(24.0).contains(pt) || button.expand(8.0).contains(pt);
        let dragging = ctx.dragged_id().is_some();
        let outside_click = ctx.input(|i| i.pointer.any_pressed()) && ctx.input(|i| i.pointer.interact_pos()).is_some_and(|pt| !popup_rect.contains(pt));
        let wandered = !dragging && ctx.pointer_latest_pos().is_some_and(|pt| !near(pt));
        !(outside_click || wandered)
    }

    // ------------------------------------------------------------ dialogs

    /// The keyboard focus among the buttons of the dialog `key` (`enabled`
    /// each): it starts on `default`; Left/Right and Tab/Shift+Tab move it,
    /// wrapping round, past disabled buttons. Returns it, and whether Enter
    /// or Space pressed it.
    fn dialog_focus(&mut self, ctx: &Context, key: egui::Id, enabled: &[bool], default: usize) -> (usize, bool) {
        let pass = ctx.cumulative_pass_nr();
        let mut at = match self.dialog_focus {
            Some((k, at, last)) if k == key && last + 1 >= pass => at,
            _ => default,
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
        self.dialog_focus = Some((key, at, pass));
        (at, press && enabled.get(at) == Some(&true))
    }

    pub fn draw_confirm(&mut self, ctx: &Context) {
        let Some(c) = &self.confirm else { return };
        ctx.request_repaint();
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
        let why = c.not_trashed.clone();
        let mut result = None;
        let key = egui::Id::new(("confirm", c.paths.len(), c.paths.first().cloned(), c.bookmark.is_some()));
        let (focus, press) = self.dialog_focus(ctx, key, &[true, true], 0);
        if press {
            result = Some(focus == 0);
        }
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("confirm"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_max_width((screen.width() - 80.0).min(460.0));
                        ui.label(egui::RichText::new(tr("confirm.title")).color(p.text).size(self.font_px() * 1.15));
                        ui.add_space(6.0);
                        ui.label(&msg);
                        if let Some(why) = &why {
                            ui.colored_label(p.text_dim, trf("confirm.not_trashed_code", &[("code", why)]));
                        }
                        if permanent {
                            ui.colored_label(p.danger, tr("confirm.irreversible"));
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            for (i, b) in [tr("common.ok"), tr("common.cancel")].iter().enumerate() {
                                if ui.add(dialog_button(&p, b, i == focus)).clicked() {
                                    result = Some(i == 0);
                                }
                            }
                        });
                    });
            });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            result = Some(false);
        }
        if let Some(ok) = result {
            let c = self.confirm.take().unwrap();
            if let Some(at) = c.bookmark {
                if ok {
                    self.bookmark_op(crate::app::BmOp::Remove(at));
                }
            } else if ok {
                self.start_job(if c.permanent { OpKind::Delete } else { OpKind::Trash }, c.paths, None);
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
        let msg = if c.src_dir && c.target_dir {
            trf("clash.folder", &[("name", &name), ("dir", &dir)])
        } else if c.can_overwrite() {
            trf("clash.file", &[("name", &name), ("dir", &dir)])
        } else {
            trf("clash.other_kind", &[("name", &name), ("dir", &dir)])
        };
        let describe = |path: &Path| -> Option<String> {
            let md = std::fs::metadata(path).ok().filter(|m| m.is_file())?;
            let time = md.modified().map(fsutil::format_time).unwrap_or_default();
            Some(format!("{}  {}", fsutil::format_size(md.len()), time))
        };
        let details = [("clash.source", describe(&c.src)), ("clash.existing", describe(&c.target))];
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
        let (focus, press) = self.dialog_focus(ctx, egui::Id::new(("clash", &c.target)), &enabled, 0);
        if press {
            result = Some(buttons[focus].1);
        }
        let mut all = self.clash_all;
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("clash"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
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
                            if resp.clicked() {
                                all = !all;
                            }
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            for (i, (label, choice)) in buttons.iter().enumerate() {
                                if ui.add_enabled(enabled[i], dialog_button(&p, label, i == focus)).clicked() {
                                    result = Some(*choice);
                                }
                            }
                        });
                    });
            });
        self.clash_all = all;
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            result = Some(None);
        }
        match result {
            Some(Some(choice)) => self.jobs[job].answer(choice, all && c.more),
            Some(None) => self.jobs[job].cancel.store(true, std::sync::atomic::Ordering::Relaxed),
            None => return,
        }
        // The next question starts unticked.
        self.clash_all = false;
        ctx.request_repaint();
    }

    /// Edits a bookmark: the name shown (empty: the folder's or file's
    /// own), its path and the command-line arguments a file is opened with.
    fn bookmark_edit_dialog(&mut self, ctx: &Context, at: crate::bookmarks::BmPath, mut edit: crate::app::BmEdit) -> Option<Popup> {
        let p = self.pal;
        let screen = ctx.screen_rect();
        let mut result = None;
        let width = (screen.width() - 80.0).clamp(280.0, 460.0);
        egui::Area::new(egui::Id::new("bookmark_edit"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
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
        let Some(rel) = &self.update_offer else { return };
        let p = self.pal;
        let msg = trf("update.offer", &[("version", &rel.version), ("current", &crate::update::current())]);
        let page = rel.page.clone();
        let mut result = None;
        let (focus, press) = self.dialog_focus(ctx, egui::Id::new(("update_offer", &rel.version)), &[true, true], 0);
        if press {
            result = Some(focus == 0);
        }
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("update_offer"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_max_width((screen.width() - 80.0).min(460.0));
                        ui.label(egui::RichText::new(tr("update.title")).color(p.text).size(self.font_px() * 1.15));
                        ui.add_space(6.0);
                        ui.label(&msg);
                        if ui.link(egui::RichText::new(tr("update.notes")).color(p.highlight)).clicked() {
                            crate::update::open_page(&page);
                        }
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            for (i, b) in [tr("update.now"), tr("update.later")].iter().enumerate() {
                                if ui.add(dialog_button(&p, b, i == focus)).clicked() {
                                    result = Some(i == 0);
                                }
                            }
                        });
                    });
            });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            result = Some(false);
        }
        if let Some(ok) = result {
            let rel = self.update_offer.take().unwrap();
            if ok {
                self.start_update(rel);
            }
        }
    }

    /// Google Drive needs Google Drive for desktop: install it (winget or
    /// the download page) or start it.
    pub fn draw_gdrive_prompt(&mut self, ctx: &Context) {
        use crate::app::GdrivePrompt;
        let Some((prompt, _)) = self.gdrive_prompt.clone() else { return };
        let p = self.pal;
        let (msg, buttons): (String, Vec<String>) = match &prompt {
            GdrivePrompt::NotInstalled => (tr("gdrive.not_installed"), vec![tr("gdrive.install_winget"), tr("gdrive.download_page"), tr("gdrive.close")]),
            GdrivePrompt::NotRunning(_) => (tr("gdrive.not_running"), vec![tr("gdrive.launch"), tr("gdrive.close")]),
            GdrivePrompt::Uninstall => (tr("gdrive.uninstall_confirm"), vec![tr("gdrive.uninstall"), tr("common.cancel")]),
        };
        let mut chosen = None;
        // Uninstalling cannot be undone: the focus starts on Cancel.
        let default = if prompt == GdrivePrompt::Uninstall { buttons.len() - 1 } else { 0 };
        let (focus, press) = self.dialog_focus(ctx, egui::Id::new(("gdrive_prompt", &msg)), &vec![true; buttons.len()], default);
        if press {
            chosen = Some(focus);
        }
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("gdrive_prompt"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_max_width((screen.width() - 80.0).min(460.0));
                        ui.label(egui::RichText::new(tr("place.gdrive")).color(p.text).size(self.font_px() * 1.15));
                        ui.add_space(6.0);
                        ui.label(&msg);
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            for (i, b) in buttons.iter().enumerate() {
                                if ui.add(dialog_button(&p, b, i == focus)).clicked() {
                                    chosen = Some(i);
                                }
                            }
                        });
                    });
            });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            chosen = Some(buttons.len() - 1);
        }
        let Some(i) = chosen else { return };
        self.gdrive_prompt = None;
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
        let Some(vid) = self.close_prompt else { return };
        let p = self.pal;
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let count: usize = ids.iter().filter_map(|id| self.panel(*id)).map(|pn| pn.tabs.iter().filter(|t| t.locked).count()).sum();
        let msg = trf("close_locked.message", &[("count", &count)]);
        let buttons = [tr("close_locked.carry"), tr("close_locked.discard"), tr("common.cancel")];
        let mut chosen = None;
        let (focus, press) = self.dialog_focus(ctx, egui::Id::new(("close_prompt", vid)), &[true; 3], 0);
        if press {
            chosen = Some(focus);
        }
        let screen = ctx.screen_rect();
        egui::Area::new(egui::Id::new("close_prompt"))
            .order(egui::Order::Foreground)
            .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
            .show(ctx, |ui| {
                egui::Frame::new()
                    .fill(p.popup)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .corner_radius(widgets::radius(self.opts.round_corners, 8))
                    .shadow(ctx.style().visuals.popup_shadow)
                    .inner_margin(16.0)
                    .show(ui, |ui| {
                        ui.set_max_width((screen.width() - 80.0).min(460.0));
                        ui.label(egui::RichText::new(tr("close_locked.title")).color(p.text).size(self.font_px() * 1.15));
                        ui.add_space(6.0);
                        ui.label(&msg);
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            for (i, b) in buttons.iter().enumerate() {
                                if ui.add(dialog_button(&p, b, i == focus)).clicked() {
                                    chosen = Some(i);
                                }
                            }
                        });
                    });
            });
        if ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            chosen = Some(2);
        }
        let Some(i) = chosen else { return };
        self.close_prompt = None;
        if i < 2 {
            self.close_request = Some((vid, i == 0));
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
    }

    /// The items of the menu's Google Drive submenu, by the state of Google
    /// Drive for desktop, with what each does.
    fn gdrive_menu(&self) -> (Vec<DItem>, Vec<Option<GdriveAct>>) {
        let status = self.gdrive_status.lock().unwrap().clone();
        let mut items = Vec::new();
        let mut acts = Vec::new();
        match (status.exe.is_some(), status.running) {
            (false, _) => {
                items.push(DItem::new(tr("gdrive.menu_install")).g(glyph::DOWNLOAD));
                acts.push(Some(GdriveAct::Install));
                items.push(DItem::new(tr("gdrive.menu_download_page")).g(glyph::EXPLORER));
                acts.push(Some(GdriveAct::DownloadPage));
            }
            (true, running) => {
                if running {
                    items.push(DItem::new(tr("gdrive.menu_open")).g(glyph::CLOUD));
                    acts.push(Some(GdriveAct::Open));
                    items.push(DItem::new(tr("gdrive.menu_quit")).g(glyph::MINIMIZE));
                    acts.push(Some(GdriveAct::Quit));
                } else {
                    items.push(DItem::new(tr("gdrive.menu_start")).g(glyph::CLOUD));
                    acts.push(Some(GdriveAct::Open));
                }
                items.push(DItem::sep());
                acts.push(None);
                items.push(DItem::new(tr("gdrive.menu_uninstall")).g(glyph::CLOSE));
                acts.push(Some(GdriveAct::Uninstall));
            }
        }
        (items, acts)
    }

    fn gdrive_menu_act(&mut self, act: GdriveAct) {
        match act {
            GdriveAct::Install => match crate::gdrive_desktop::install() {
                Ok(()) => self.toast(tr("gdrive.installing"), false),
                Err(e) => self.toast(trf("gdrive.start_failed", &[("error", &e)]), true),
            },
            GdriveAct::DownloadPage => crate::update::open_page(crate::gdrive_desktop::DOWNLOAD_PAGE),
            GdriveAct::Open => self.google_drive(),
            GdriveAct::Quit => self.quit_google_drive(),
            GdriveAct::Uninstall => self.exec(Cmd::UninstallGoogleDrive),
        }
    }

    pub fn draw_toast(&mut self, ctx: &Context) {
        let Some((msg, err, _)) = &self.toast else { return };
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

/// Short display of a path for secondary text.
/// Where "Add a key" is in the keys of a command: after the header and
/// its keys (or the row saying it has none).
fn add_row(cmd: Cmd) -> usize {
    1 + commands::keys(cmd).len().max(1)
}

fn compact(p: &Path) -> String {
    let s = p.display().to_string();
    if let Some(home) = dirs::home_dir() {
        if let Ok(rest) = p.strip_prefix(&home) {
            return format!("~\\{}", rest.display());
        }
    }
    s
}

/// Shell verbs FileR runs itself (with its own undo, progress and dialogs).
fn verb_cmd(verb: &str) -> Option<Cmd> {
    match verb {
        "rename" => Some(Cmd::Rename),
        "copy" => Some(Cmd::Copy),
        "cut" => Some(Cmd::Cut),
        "paste" => Some(Cmd::Paste),
        "delete" => Some(Cmd::Delete),
        "properties" => Some(Cmd::Properties),
        // New > Folder in the empty area: made and named by FileR.
        "NewFolder" => Some(Cmd::NewFolder),
        _ => None,
    }
}

/// Key chips shown next to a shell menu item, as File Pilot does.
fn verb_keys(verb: &str) -> RowRight {
    match verb_cmd(verb) {
        Some(cmd) => {
            let keys: Vec<String> = commands::chips(cmd);
            if keys.is_empty() {
                RowRight::None
            } else {
                RowRight::Chips(keys)
            }
        }
        None => RowRight::None,
    }
}

/// A button of a dialog: the one with the keyboard focus (the one Enter
/// presses) alone is filled with the accent color.
fn dialog_button<'a>(p: &crate::theme::Palette, label: &str, focused: bool) -> egui::Button<'a> {
    let button = if focused {
        egui::Button::new(egui::RichText::new(label).color(Color32::WHITE)).fill(p.accent)
    } else {
        egui::Button::new(label)
    };
    button.min_size(Vec2::new(90.0, 28.0))
}
