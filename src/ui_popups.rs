//! Popups: command / GoTo / options / context-menu palettes, dropdown menus,
//! the delete confirmation and toasts.

use crate::app::{App, Popup, TITLE_H};
use crate::commands::{self, Cat, Cmd};
use crate::fsutil;
use crate::i18n::{self, tr, trf};
use crate::ops::OpKind;
use crate::palette::{self, PEvent, PRow, RowIcon, RowRight, Rows, Spec};
use crate::settings::{CharKeyAction, ClickSelect, NewTabShow, NewWindowShow, Startup, ViewMode};
use crate::shell::MenuItem;
use crate::tab::match_name;
use crate::theme::glyph;
use crate::ui_chrome::icon_source;
use crate::widgets::{self, paint_glyph};
use egui::{Align2, Color32, Context, FontId, Key, Modifiers, Pos2, Rect, Sense, Stroke, TextureId, Vec2};
use std::path::{Path, PathBuf};

mod dialogs;
mod dropdown;
mod options;
mod palettes;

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

/// The choice `d` steps from the one at `at` (the first, when the value
/// is none of them), going round past either end.
fn step_choice(n: usize, at: Option<usize>, d: i32) -> usize {
    ((at.unwrap_or(0) as i32 + d).rem_euclid(n as i32)) as usize
}

/// The value `d` steps from `cur` among `all`, going round.
fn next_choice<T: Copy + PartialEq>(all: &[T], cur: T, d: i32) -> T {
    all[step_choice(all.len(), all.iter().position(|a| *a == cur), d)]
}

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
        let kind = self.overlay.popup.as_ref().map(std::mem::discriminant);
        if kind != self.overlay.popup_kind {
            self.overlay.popup_kind = kind;
            self.overlay.popup_age = 0;
        }
        if kind.is_some() && self.overlay.popup_age < 4 {
            self.overlay.popup_age += 1;
            ctx.request_repaint();
        }
        let Some(popup) = self.overlay.popup.take() else { return };
        self.overlay.popup = match popup {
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
        if self.overlay.popup.is_none() {
            self.save_options();
        }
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

/// Most entries of a folder the GoTo palette shows.
const GOTO_SHOWN: usize = 400;

/// The entries of a folder whose names match `partial` (all of them when it
/// is empty), at most `GOTO_SHOWN`: matched first, so that a name far down a
/// big folder is still found. `skip` (the typed path, shown on its own) is
/// left out.
fn goto_matches<'a>(entries: &'a [(PathBuf, bool)], partial: &str, skip: Option<&Path>) -> Vec<(&'a PathBuf, String, Vec<(usize, usize)>)> {
    let query = crate::tab::Query::new(partial);
    let skip = skip.map(|p| p.to_string_lossy());
    entries
        .iter()
        .filter_map(|(sub, _)| {
            let name = fsutil::display_name(sub);
            let hl = query.matches(&name)?;
            let skipped = skip.as_ref().is_some_and(|s| sub.to_string_lossy().eq_ignore_ascii_case(s));
            (!skipped).then_some((sub, name, hl))
        })
        .take(GOTO_SHOWN)
        .collect()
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
/// A dialog over the middle of the window, in its frame; `add` draws what
/// is in it.
fn dialog_frame<R>(ctx: &Context, id: &str, p: &crate::theme::Palette, round: bool, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Area::new(egui::Id::new(id))
        .order(egui::Order::Foreground)
        .anchor(Align2::CENTER_CENTER, Vec2::ZERO)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.popup)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(widgets::radius(round, 8))
                .shadow(ctx.style().visuals.popup_shadow)
                .inner_margin(16.0)
                .show(ui, add)
                .inner
        })
        .inner
}

fn dialog_button<'a>(p: &crate::theme::Palette, label: &str, focused: bool) -> egui::Button<'a> {
    let button = if focused {
        egui::Button::new(egui::RichText::new(label).color(Color32::WHITE)).fill(p.accent)
    } else {
        egui::Button::new(label)
    };
    button.min_size(Vec2::new(90.0, 28.0))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn folder(names: &[String]) -> Vec<(PathBuf, bool)> {
        names.iter().map(|n| (PathBuf::from(format!("C:/dir/{n}")), false)).collect()
    }

    #[test]
    fn a_choice_steps_round_past_either_end() {
        use super::{next_choice, step_choice};
        assert_eq!(step_choice(3, Some(2), 1), 0);
        assert_eq!(step_choice(3, Some(0), -1), 2);
        assert_eq!(step_choice(3, None, 1), 1, "unknown: from the first");
        assert_eq!(next_choice(&['a', 'b', 'c'], 'b', 1), 'c');
        assert_eq!(next_choice(&['a', 'b', 'c'], 'z', -1), 'c');
    }

    #[test]
    fn goto_finds_a_name_past_the_first_entries_it_shows() {
        let mut names: Vec<String> = (0..1000).map(|i| format!("a{i:04}.dll")).collect();
        names.push("notepad.exe".into());
        let entries = folder(&names);
        let found = goto_matches(&entries, "note", None);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].1, "notepad.exe");
    }

    #[test]
    fn goto_shows_at_most_so_many_and_leaves_out_the_typed_path() {
        let names: Vec<String> = (0..1000).map(|i| format!("a{i:04}")).collect();
        let entries = folder(&names);
        assert_eq!(goto_matches(&entries, "", None).len(), GOTO_SHOWN);
        let typed = PathBuf::from("C:/DIR/A0001");
        let found = goto_matches(&entries, "a000", Some(&typed));
        let names: Vec<&str> = found.iter().map(|f| f.1.as_str()).collect();
        assert!(!names.contains(&"a0001"), "the typed path is shown on its own");
        assert!(names.contains(&"a0000") && names.contains(&"a0002"));
    }
}
