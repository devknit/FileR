//! The searchable popup list used for commands, GoTo, options and the shell
//! context menu.

use crate::theme::{glyph, icon_font, Palette};
use crate::widgets::{self, chip, highlighted, paint_glyph, paint_switch};
use egui::{Align2, Color32, CornerRadius, FontId, Key, Modifiers, PointerButton, Pos2, Rect, Sense, Stroke, StrokeKind, TextureId, Ui, Vec2};

/// The rows of a palette, each with what choosing it does. A row and its
/// target are added together, so the two never get out of step (a row
/// running the action of another).
pub struct Rows<T> {
    rows: Vec<PRow>,
    targets: Vec<T>,
}

impl<T> Default for Rows<T> {
    fn default() -> Self {
        Self { rows: Vec::new(), targets: Vec::new() }
    }
}

impl<T> Rows<T> {
    pub fn push(&mut self, row: PRow, target: T) {
        self.rows.push(row);
        self.targets.push(target);
    }

    /// The rows, to show.
    pub fn rows(&self) -> &[PRow] {
        &self.rows
    }

    /// What row `i` does.
    pub fn get(&self, i: usize) -> Option<&T> {
        self.targets.get(i)
    }

    /// The first row whose target is so.
    pub fn position(&self, f: impl FnMut(&T) -> bool) -> Option<usize> {
        self.targets.iter().position(f)
    }

    /// Each row, to change, with its target.
    pub fn iter_mut(&mut self) -> impl Iterator<Item = (&mut PRow, &T)> {
        self.rows.iter_mut().zip(&self.targets)
    }
}

impl<T> std::ops::Index<usize> for Rows<T> {
    type Output = T;
    fn index(&self, i: usize) -> &T {
        &self.targets[i]
    }
}

#[derive(Clone)]
pub enum RowIcon {
    None,
    Glyph(char),
    Tex(TextureId),
}

#[derive(Clone)]
pub enum RowRight {
    None,
    Chips(Vec<String>),
    Switch(bool),
    Stepper(String),
    Slider(f32),
    Choice(String),
}

#[derive(Clone)]
pub struct PRow {
    pub header: bool,
    pub expanded: bool,
    pub separator: bool,
    /// Category label shown at the left in flattened search results.
    pub category: Option<(char, String)>,
    pub icon: RowIcon,
    pub title: String,
    pub hl: Vec<(usize, usize)>,
    pub desc: Option<String>,
    /// Dim text after the title (paths).
    pub trail: Option<String>,
    pub right: RowRight,
    pub enabled: bool,
    pub submenu: bool,
    pub indent: f32,
    pub bar: Option<f32>,
    pub pinned: Option<bool>,
    /// Differs from the default: show a reset button before the control.
    pub reset: bool,
    /// The row's dropdown is open (draws the choice button pressed).
    pub open: bool,
    /// A button shown on the selected or hovered row (`PEvent::Action`).
    pub action: Option<char>,
}

impl Default for PRow {
    fn default() -> Self {
        Self {
            header: false,
            expanded: false,
            separator: false,
            category: None,
            icon: RowIcon::None,
            title: String::new(),
            hl: Vec::new(),
            desc: None,
            trail: None,
            right: RowRight::None,
            enabled: true,
            submenu: false,
            indent: 0.0,
            bar: None,
            pinned: None,
            reset: false,
            open: false,
            action: None,
        }
    }
}

impl PRow {
    fn selectable(&self) -> bool {
        !self.separator
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum PEvent {
    None,
    Close,
    Activate(usize),
    Left(usize),
    Right(usize),
    Tab(usize),
    CtrlEnter(usize),
    SetValue(usize, f32),
    TogglePin(usize),
    Reset(usize),
    Action(usize),
    /// Backspace with an empty query (go up a level).
    Back,
    /// The back / forward / up buttons (or Alt+arrows) of a palette that
    /// browses folders.
    NavBack,
    NavForward,
    NavUp,
}

#[derive(Default)]
pub struct PaletteState {
    pub query: String,
    pub sel: usize,
    pub opened: bool,
    /// Select the whole query when the palette opens.
    pub select_all: bool,
    /// Screen rects of the rows' choice buttons, for dropdowns.
    pub anchors: Vec<(usize, Rect)>,
    scroll_to: bool,
    last_query: String,
    /// The width a palette fitting its rows (`Spec::fit`) was widened to
    /// while open: never narrowed again, so it does not shift as submenus
    /// open and close or the query changes.
    fit_w: f32,
}

impl PaletteState {
    /// Chooses row `i` (and keeps it chosen although the query changed).
    pub fn select(&mut self, i: usize) {
        self.sel = i;
        self.scroll_to = true;
        self.last_query = self.query.clone();
    }
}

pub struct Spec<'a> {
    pub id: &'a str,
    pub placeholder: String,
    pub footer: Vec<(Vec<&'static str>, String)>,
    pub arrows_lr: bool,
    /// Back, forward and up buttons in the search row, and whether each is
    /// enabled (a palette that browses folders).
    pub nav: Option<[bool; 3]>,
    /// The search row shows a folder instead of the magnifier (browsing).
    pub folder: bool,
    /// Height of a row (the "spacing" option applies, as in File Pilot).
    pub row_h: f32,
    pub width: f32,
    pub top: f32,
    pub center_x: f32,
    pub round: bool,
    pub title: Option<String>,
    /// Place the popup at this point (context menus) instead of the top center.
    pub anchor: Option<Pos2>,
    /// Another popup on top owns the input (a dropdown of an option).
    pub inert: bool,
    /// The height of the window's tab strips (its title bar), taller with a
    /// larger font (#544): a press there moves the window, it does not close
    /// the palette.
    pub title_h: f32,
    /// Widened from `width` to the rows shown, as far as the window allows:
    /// none of them cut short (a context menu and its submenus, #653).
    pub fit: bool,
}

/// A row's height: `row_h` (from the font size and the spacing option, as
/// the list's rows) and a little more for headers and rows with a
/// description.
fn row_height(r: &PRow, row_h: f32) -> f32 {
    if r.separator {
        9.0
    } else if r.header {
        row_h + 12.0
    } else if r.desc.is_some() {
        row_h + 16.0
    } else {
        row_h
    }
}

fn step(rows: &[PRow], from: usize, delta: isize) -> usize {
    if rows.is_empty() {
        return 0;
    }
    let n = rows.len() as isize;
    let mut i = from as isize;
    for _ in 0..rows.len() {
        i = (i + delta).clamp(0, n - 1);
        if rows[i as usize].selectable() {
            return i as usize;
        }
        if i == 0 || i == n - 1 {
            break;
        }
    }
    from.min(rows.len() - 1)
}

pub fn show(ctx: &egui::Context, p: &Palette, st: &mut PaletteState, spec: &Spec, rows: &[PRow]) -> PEvent {
    let mut ev = PEvent::None;
    // A new palette starts at the top, not where the last one scrolled
    // (nor at a row the pointer happens to be over when it opens).
    let just_opened = !st.opened;
    if st.query != st.last_query {
        st.last_query = st.query.clone();
        st.sel = 0;
        st.scroll_to = true;
    }
    if !rows.is_empty() {
        st.sel = st.sel.min(rows.len() - 1);
        if !rows[st.sel].selectable() {
            st.sel = step(rows, st.sel, 1);
        }
    }

    // Keyboard (consumed before the text field sees it).
    let inert = spec.inert;
    let take = |m: Modifiers, k: Key| !inert && ctx.input_mut(|i| i.consume_key(m, k));
    if take(Modifiers::NONE, Key::Escape) {
        return PEvent::Close;
    }
    // Alt+arrows first: the plain arrows below also match them.
    if let Some([back, fwd, up]) = spec.nav {
        let x1 = !inert && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra1));
        let x2 = !inert && ctx.input(|i| i.pointer.button_pressed(egui::PointerButton::Extra2));
        if back && (take(Modifiers::ALT, Key::ArrowLeft) || x1) {
            ev = PEvent::NavBack;
        } else if fwd && (take(Modifiers::ALT, Key::ArrowRight) || x2) {
            ev = PEvent::NavForward;
        } else if up && take(Modifiers::ALT, Key::ArrowUp) {
            ev = PEvent::NavUp;
        }
    }
    if take(Modifiers::NONE, Key::ArrowDown) {
        st.sel = step(rows, st.sel, 1);
        st.scroll_to = true;
    }
    if take(Modifiers::NONE, Key::ArrowUp) {
        st.sel = step(rows, st.sel, -1);
        st.scroll_to = true;
    }
    if take(Modifiers::NONE, Key::PageDown) {
        st.sel = step(rows, (st.sel + 8).min(rows.len().saturating_sub(1)), 0);
        st.scroll_to = true;
    }
    if take(Modifiers::NONE, Key::PageUp) {
        st.sel = step(rows, st.sel.saturating_sub(8), 0);
        st.scroll_to = true;
    }
    if !rows.is_empty() {
        if take(Modifiers::COMMAND, Key::Enter) {
            ev = PEvent::CtrlEnter(st.sel);
        } else if take(Modifiers::NONE, Key::Enter) {
            ev = PEvent::Activate(st.sel);
        } else if take(Modifiers::NONE, Key::Tab) {
            ev = PEvent::Tab(st.sel);
        } else if spec.arrows_lr && take(Modifiers::NONE, Key::ArrowRight) {
            ev = PEvent::Right(st.sel);
        } else if spec.arrows_lr && take(Modifiers::NONE, Key::ArrowLeft) {
            ev = PEvent::Left(st.sel);
        }
    }
    if st.query.is_empty() && take(Modifiers::NONE, Key::Backspace) {
        ev = PEvent::Back;
    }

    let font = FontId::proportional(12.0);
    let small = FontId::proportional(11.0);
    let width = if spec.fit {
        // The frame's stroke and the margins kept from the window's edges.
        let most = (ctx.screen_rect().width() - 16.0).max(spec.width);
        let need = rows.iter().map(|r| row_width(ctx, r, &font, &small)).fold(0.0, f32::max) + 12.0;
        st.fit_w = st.fit_w.max(need).max(spec.width);
        st.fit_w.min(most)
    } else {
        spec.width
    };
    let rows_h = rows.iter().map(|r| row_height(r, spec.row_h)).sum::<f32>();
    let footer_h = if spec.footer.is_empty() { 0.0 } else { 30.0 };
    // The whole menu's height: from its rows, corrected by how far that was
    // off when last shown in full (so a menu above the point ends right at
    // it). Not the height it was cut to, or where it opened last time would
    // decide where it opens now.
    let shown_h_id = egui::Id::new(("palette_h", spec.id));
    let pos = match spec.anchor {
        Some(a) => {
            let screen = ctx.screen_rect();
            let est_h = 44.0 + rows_h + footer_h;
            // Below the window's title bar (its buttons stay clear).
            let top = screen.top() + crate::app::TITLE_H;
            let bottom = screen.bottom() - 8.0;
            let h = (est_h + ctx.data(|m| m.get_temp::<f32>(shown_h_id)).unwrap_or(0.0)).min(bottom - top);
            let x = a.x.min(screen.right() - width - 8.0).max(screen.left() + 4.0);
            // Below the point; else above it when it fits there; else moved
            // up only as far as needed to fit.
            let y = if a.y + h <= bottom {
                a.y.max(top)
            } else if a.y - h >= top {
                a.y - h
            } else {
                (bottom - h).max(top)
            };
            Pos2::new(x, y)
        }
        None => Pos2::new(spec.center_x - width / 2.0, spec.top),
    };
    let screen = ctx.screen_rect();
    // Context menus may run down to the bottom of the window.
    let max_list_h = if spec.anchor.is_some() {
        (screen.bottom() - 8.0 - pos.y - 44.0 - footer_h).max(120.0)
    } else {
        (screen.bottom() - pos.y - 110.0).clamp(120.0, 430.0)
    };

    let area = egui::Area::new(egui::Id::new(("palette", spec.id)))
        .order(egui::Order::Foreground)
        .fixed_pos(pos)
        .show(ctx, |ui| {
            egui::Frame::new()
                .fill(p.popup)
                .stroke(Stroke::new(1.0_f32, p.border))
                .corner_radius(widgets::radius(spec.round, 8))
                .shadow(ctx.style().visuals.popup_shadow)
                .show(ui, |ui| {
                    ui.set_width(width);
                    // Search row
                    ui.horizontal(|ui| {
                        ui.set_height(36.0);
                        ui.add_space(10.0);
                        let (r, _) = ui.allocate_exact_size(Vec2::new(16.0, 16.0), Sense::hover());
                        paint_glyph(ui, r.center(), if spec.folder { glyph::FOLDER } else { glyph::SEARCH }, 13.0, p.text_dim);
                        let te_w = width - if spec.nav.is_some() { 160.0 } else { 80.0 };
                        let te = ui.add(
                            egui::TextEdit::singleline(&mut st.query)
                                .id(egui::Id::new(("palette_query", spec.id)))
                                .hint_text(egui::RichText::new(&spec.placeholder).color(p.text_dim))
                                .frame(false)
                                .desired_width(te_w)
                                .font(font.clone()),
                        );
                        crate::widgets::edit_menu(&te, &mut st.query, true);
                        let te_id = egui::Id::new(("palette_query", spec.id));
                        if !st.opened {
                            te.request_focus();
                            st.opened = true;
                            if st.select_all {
                                if let Some(mut state) = egui::TextEdit::load_state(ctx, te_id) {
                                    let n = st.query.chars().count();
                                    state.cursor.set_char_range(Some(egui::text::CCursorRange::two(
                                        egui::text::CCursor::new(0),
                                        egui::text::CCursor::new(n),
                                    )));
                                    state.store(ctx, te_id);
                                } else {
                                    // The state exists from the next frame on.
                                    st.opened = false;
                                }
                            }
                        } else if !te.has_focus() && !inert {
                            te.request_focus();
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.add_space(6.0);
                            if widgets::icon_button(ui, p, glyph::CLOSE, 26.0, true, false, spec.round).clicked() {
                                ev = PEvent::Close;
                            }
                            if let Some([back, fwd, up]) = spec.nav {
                                // As in File Pilot: ← → ↑, then a divider before ×.
                                let (d, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), Sense::hover());
                                ui.painter().vline(d.center().x, d.y_range(), Stroke::new(1.0_f32, p.border));
                                let tip = |key: &str, keys: &str| format!("{}  ({keys})", crate::i18n::tr(key));
                                if widgets::icon_button(ui, p, glyph::UP, 26.0, up, false, spec.round).on_hover_text(tip("palette.nav_up", "Alt+Up")).clicked() {
                                    ev = PEvent::NavUp;
                                }
                                if widgets::icon_button(ui, p, glyph::FORWARD, 26.0, fwd, false, spec.round).on_hover_text(tip("palette.nav_forward", "Alt+Right")).clicked() {
                                    ev = PEvent::NavForward;
                                }
                                if widgets::icon_button(ui, p, glyph::BACK, 26.0, back, false, spec.round).on_hover_text(tip("palette.nav_back", "Alt+Left")).clicked() {
                                    ev = PEvent::NavBack;
                                }
                            }
                        });
                    });
                    let sep_y = ui.cursor().top();
                    ui.painter().hline(ui.max_rect().x_range(), sep_y, Stroke::new(1.0_f32, p.border));
                    if let Some(t) = &spec.title {
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(egui::RichText::new(t).color(p.section).size(11.0));
                        });
                    }
                    ui.add_space(4.0);

                    st.anchors.clear();
                    // Sized from the rows themselves: the scroll area would
                    // otherwise start from the content size it remembered.
                    let rows_h: f32 = rows.iter().map(|r| row_height(r, spec.row_h)).sum();
                    egui::ScrollArea::vertical()
                        .max_height(max_list_h)
                        .min_scrolled_height(rows_h.min(max_list_h))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            for (i, r) in rows.iter().enumerate() {
                                let h = row_height(r, spec.row_h);
                                let sense = if inert {
                                    Sense::hover()
                                } else if matches!(r.right, RowRight::Slider(_)) {
                                    Sense::click_and_drag()
                                } else {
                                    Sense::click()
                                };
                                let (rect, resp) = ui.allocate_exact_size(Vec2::new(width - 12.0, h), sense);
                                let rect = rect.translate(Vec2::new(6.0, 0.0));
                                if r.separator {
                                    ui.painter().hline(rect.x_range(), rect.center().y, Stroke::new(1.0_f32, p.border));
                                    continue;
                                }
                                if !inert && resp.hovered() && ctx.input(|i| i.pointer.delta() != Vec2::ZERO) {
                                    st.sel = i;
                                }
                                let selected = i == st.sel;
                                if just_opened && i == 0 {
                                    // No animation: a new palette simply starts at the top.
                                    ui.scroll_to_rect_animation(rect, Some(egui::Align::TOP), egui::style::ScrollAnimation::none());
                                } else if selected && st.scroll_to && !just_opened {
                                    ui.scroll_to_rect(rect, None);
                                }
                                paint_row(ui, p, rect, r, selected, &font, &small, spec.round, i, &mut ev, &resp, &mut st.anchors);
                                if resp.clicked() && matches!(ev, PEvent::None) {
                                    ev = PEvent::Activate(i);
                                }
                            }
                            if rows.is_empty() {
                                ui.add_space(8.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(14.0);
                                    ui.label(egui::RichText::new(crate::i18n::tr("palette.no_results")).color(p.text_dim));
                                });
                                ui.add_space(8.0);
                            }
                        });
                    st.scroll_to = false;

                    // Footer hints
                    ui.add_space(2.0);
                    if !spec.footer.is_empty() {
                        let fy = ui.cursor().top();
                        ui.painter().hline(ui.max_rect().x_range(), fy, Stroke::new(1.0_f32, p.border));
                        let (frect, _) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::hover());
                        paint_footer(ui, p, frect, &spec.footer, &small);
                    }
                });
        });
    if spec.anchor.is_some() && rows_h <= max_list_h {
        let off = area.response.rect.height() - (44.0 + rows_h + footer_h);
        if ctx.data(|m| m.get_temp::<f32>(shown_h_id)).is_none_or(|o| (o - off).abs() > 0.5) {
            ctx.data_mut(|m| m.insert_temp(shown_h_id, off));
            ctx.request_repaint();
        }
    }

    // A press outside closes the palette -- but not one that moves or
    // resizes the window (title bar, window edges), as in File Pilot.
    let screen = ctx.screen_rect();
    let window_chrome = |pos: Pos2| pos.y < screen.top() + spec.title_h || !screen.shrink(6.0).contains(pos);
    // A press in the menu of the query field (right click) is not outside.
    let clicked_outside = !inert
        && !crate::widgets::edit_menu_open(ctx)
        && ctx.input(|i| i.pointer.any_pressed())
        && ctx
            .input(|i| i.pointer.interact_pos())
            .is_some_and(|pos| !area.response.rect.contains(pos) && !window_chrome(pos));
    if clicked_outside {
        return PEvent::Close;
    }
    if inert {
        return PEvent::None;
    }
    ev
}

/// The width row `r` takes with nothing cut short: its indent, icon, text
/// and what is on its right, as `paint_row` lays them out.
fn row_width(ctx: &egui::Context, r: &PRow, font: &FontId, small: &FontId) -> f32 {
    if r.separator {
        return 0.0;
    }
    let text_w = |s: &str, f: &FontId| ctx.fonts(|fs| fs.layout_no_wrap(s.to_string(), f.clone(), Color32::WHITE).size().x);
    let mut left = 8.0 + r.indent;
    if r.category.is_some() {
        left += 104.0;
    }
    left += match r.icon {
        RowIcon::None if r.header || r.category.is_some() => 0.0,
        RowIcon::None => 22.0,
        _ => 24.0,
    };
    let mut right: f32 = 8.0;
    right += match &r.right {
        RowRight::None => 0.0,
        RowRight::Chips(chips) => chips.iter().map(|c| text_w(c, small) + 12.0 + 6.0).sum(),
        RowRight::Switch(_) => 48.0,
        RowRight::Stepper(_) | RowRight::Choice(_) => 168.0,
        RowRight::Slider(_) => 164.0,
    };
    if r.reset {
        right += 28.0;
    }
    if r.action.is_some() {
        if r.submenu {
            right = right.max(28.0);
        }
        right += 28.0;
    }
    if r.pinned.is_some() {
        right += 28.0;
    }
    if r.submenu || r.header {
        right = right.max(28.0);
    }
    let title_font = if r.header { FontId::proportional(12.5) } else { font.clone() };
    let mut text = text_w(&r.title, &title_font);
    if let Some(t) = &r.trail {
        text += text_w("   ", small) + text_w(t, small);
    }
    if let Some(d) = &r.desc {
        text = text.max(text_w(d, small));
    }
    // A little over, so rounding never cuts the last letter.
    left + text.ceil() + 2.0 + 8.0 + right
}

#[allow(clippy::too_many_arguments)]
fn paint_row(
    ui: &Ui,
    p: &Palette,
    rect: Rect,
    r: &PRow,
    selected: bool,
    font: &FontId,
    small: &FontId,
    round: bool,
    i: usize,
    ev: &mut PEvent,
    resp: &egui::Response,
    anchors: &mut Vec<(usize, Rect)>,
) {
    let painter = ui.painter();
    if selected {
        let fill = if r.header { p.accent } else { p.accent.gamma_multiply(0.75) };
        painter.rect_filled(rect, widgets::radius(round, 5), fill);
    } else if resp.hovered() {
        painter.rect_filled(rect, widgets::radius(round, 5), p.hover);
    }
    let text_color = if r.enabled { p.text } else { p.text_dim };
    let desc_color = if selected { p.text.gamma_multiply(0.8) } else { p.text_dim };
    let mut x = rect.left() + 8.0 + r.indent;

    if let Some((g, label)) = &r.category {
        paint_glyph(ui, Pos2::new(x + 8.0, rect.center().y), *g, 13.0, desc_color);
        painter.text(Pos2::new(x + 22.0, rect.center().y), Align2::LEFT_CENTER, label, small.clone(), desc_color);
        paint_glyph(ui, Pos2::new(x + 92.0, rect.center().y), glyph::CHEVRON_RIGHT_SMALL, 9.0, desc_color);
        x += 104.0;
    }

    match &r.icon {
        RowIcon::None => {
            if r.header {
                x += 0.0;
            } else if r.category.is_none() {
                x += 22.0;
            }
        }
        RowIcon::Glyph(g) => {
            paint_glyph(ui, Pos2::new(x + 8.0, rect.center().y), *g, 14.0, text_color);
            x += 24.0;
        }
        RowIcon::Tex(t) => {
            let ir = Rect::from_center_size(Pos2::new(x + 8.0, rect.center().y), Vec2::splat(16.0));
            painter.image(*t, ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
            x += 24.0;
        }
    }

    // Right side widgets
    let mut right = rect.right() - 8.0;
    match &r.right {
        RowRight::None => {}
        RowRight::Chips(chips) => {
            for c in chips.iter().rev() {
                let w = chip(ui, p, right, rect.center().y, c, small.clone());
                right -= w + 6.0;
            }
        }
        RowRight::Switch(on) => {
            let sr = Rect::from_center_size(Pos2::new(right - 20.0, rect.center().y), Vec2::new(40.0, 20.0));
            paint_switch(ui, p, sr, *on);
            right -= 48.0;
        }
        RowRight::Stepper(v) => {
            let sr = Rect::from_min_max(Pos2::new(right - 160.0, rect.center().y - 11.0), Pos2::new(right, rect.center().y + 11.0));
            painter.rect(sr, widgets::radius(round, 11), p.bg, Stroke::new(1.0_f32, p.border), StrokeKind::Inside);
            paint_glyph(ui, Pos2::new(sr.left() + 14.0, sr.center().y), '\u{E738}', 11.0, p.text);
            paint_glyph(ui, Pos2::new(sr.right() - 14.0, sr.center().y), glyph::ADD, 11.0, p.text);
            painter.text(sr.center(), Align2::CENTER_CENTER, v, font.clone(), p.text);
            if resp.clicked() {
                if let Some(pos) = resp.interact_pointer_pos() {
                    if pos.x < sr.left() + 28.0 && pos.x >= sr.left() {
                        *ev = PEvent::Left(i);
                    } else if pos.x > sr.right() - 28.0 {
                        *ev = PEvent::Right(i);
                    }
                }
            }
            right -= 168.0;
        }
        RowRight::Slider(f) => {
            let sr = Rect::from_min_max(Pos2::new(right - 156.0, rect.center().y - 4.0), Pos2::new(right - 4.0, rect.center().y + 4.0));
            painter.rect_filled(sr, widgets::rr(4), p.control);
            let fx = sr.left() + sr.width() * f.clamp(0.0, 1.0);
            painter.rect_filled(Rect::from_min_max(sr.min, Pos2::new(fx, sr.bottom())), widgets::rr(4), p.accent);
            let knob = Pos2::new(fx, sr.center().y);
            if widgets::is_round() {
                painter.circle_filled(knob, 9.0, p.accent);
            } else {
                painter.rect_filled(Rect::from_center_size(knob, Vec2::new(10.0, 18.0)), CornerRadius::ZERO, p.accent);
            }
            // Click or drag anywhere on the track; a drag that started on
            // the track keeps following the pointer.
            let on_track = |pos: Pos2| pos.x >= sr.left() - 10.0 && pos.x <= sr.right() + 10.0;
            let started_on_track = resp.ctx.input(|inp| inp.pointer.press_origin()).is_some_and(on_track);
            if (resp.clicked() || resp.dragged_by(PointerButton::Primary)) && started_on_track {
                if let Some(pos) = resp.interact_pointer_pos() {
                    *ev = PEvent::SetValue(i, ((pos.x - sr.left()) / sr.width()).clamp(0.0, 1.0));
                }
            }
            right -= 164.0;
        }
        RowRight::Choice(v) => {
            let sr = Rect::from_min_max(Pos2::new(right - 160.0, rect.center().y - 11.0), Pos2::new(right, rect.center().y + 11.0));
            anchors.push((i, sr));
            let fill = if r.open { p.accent } else { p.control };
            painter.rect(sr, widgets::radius(round, 5), fill, Stroke::NONE, StrokeKind::Inside);
            painter.text(sr.center(), Align2::CENTER_CENTER, v, font.clone(), p.text);
            let g = if r.open { glyph::CHEVRON_DOWN_SMALL } else { glyph::CHEVRON_RIGHT_SMALL };
            paint_glyph(ui, Pos2::new(sr.right() - 12.0, sr.center().y), g, 9.0, p.text);
            right -= 168.0;
        }
    }
    if r.reset {
        let rr_ = Rect::from_center_size(Pos2::new(right - 10.0, rect.center().y), Vec2::splat(22.0));
        let hovered = resp.hover_pos().is_some_and(|pos| rr_.contains(pos));
        if hovered {
            painter.rect_filled(rr_, widgets::radius(round, 4), p.hover);
        }
        paint_glyph(ui, rr_.center(), glyph::RESET, 12.0, p.text);
        if resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| rr_.contains(pos)) {
            *ev = PEvent::Reset(i);
        }
        right -= 28.0;
    }
    if let Some(g) = r.action {
        // Left of a submenu's chevron.
        if r.submenu {
            right = right.min(rect.right() - 28.0);
        }
        if selected || resp.hovered() {
            let ar = Rect::from_center_size(Pos2::new(right - 12.0, rect.center().y), Vec2::splat(22.0));
            let over = resp.hover_pos().is_some_and(|pos| ar.contains(pos));
            if over {
                painter.rect_filled(ar, widgets::radius(round, 4), p.hover);
            }
            paint_glyph(ui, ar.center(), g, 12.0, if over { p.text } else { p.text_dim });
            if resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| ar.contains(pos)) {
                *ev = PEvent::Action(i);
            }
        }
        right -= 28.0;
    }
    if let Some(pinned) = r.pinned {
        if selected {
            let pr = Rect::from_center_size(Pos2::new(right - 12.0, rect.center().y), Vec2::splat(20.0));
            paint_glyph(ui, pr.center(), if pinned { glyph::STAR_FILLED } else { glyph::STAR }, 13.0, p.text);
            if resp.clicked() && resp.interact_pointer_pos().is_some_and(|pos| pr.expand(4.0).contains(pos)) {
                *ev = PEvent::TogglePin(i);
            }
            right -= 28.0;
        }
    }
    if r.submenu || r.header {
        let g = if r.expanded { glyph::CHEVRON_DOWN } else { glyph::CHEVRON_RIGHT };
        paint_glyph(ui, Pos2::new(rect.right() - 14.0, rect.center().y), g, 11.0, text_color);
        right = right.min(rect.right() - 28.0);
    }

    let text_w = (right - x - 8.0).max(20.0);
    let title_font = if r.header { FontId::proportional(12.5) } else { font.clone() };
    if let Some(desc) = &r.desc {
        let tr = Rect::from_min_size(Pos2::new(x, rect.top() + 5.0), Vec2::new(text_w, 17.0));
        widgets::paint_truncated(ui, tr, highlighted(&r.title, &r.hl, title_font, text_color, p.highlight), false);
        let dr = Rect::from_min_size(Pos2::new(x, rect.top() + 22.0), Vec2::new(text_w, 15.0));
        widgets::paint_truncated(ui, dr, widgets::simple_job(desc, small.clone(), desc_color), false);
    } else {
        let mut job = highlighted(&r.title, &r.hl, title_font, text_color, p.highlight);
        if let Some(t) = &r.trail {
            job.append("   ", 0.0, egui::TextFormat::simple(small.clone(), desc_color));
            job.append(t, 0.0, egui::TextFormat::simple(small.clone(), desc_color));
        }
        let tr = Rect::from_min_size(Pos2::new(x, rect.top()), Vec2::new(text_w, rect.height()));
        widgets::paint_truncated(ui, tr, job, false);
    }
    if let Some(frac) = r.bar {
        let br = Rect::from_min_size(Pos2::new(x, rect.bottom() - 5.0), Vec2::new(90.0, 3.0));
        painter.rect_filled(br, widgets::rr(1), p.control);
        let fill = if frac > 0.9 { p.danger } else { p.accent };
        painter.rect_filled(Rect::from_min_size(br.min, Vec2::new(90.0 * frac, 3.0)), widgets::rr(1), fill);
    }
}

fn paint_footer(ui: &Ui, p: &Palette, rect: Rect, hints: &[(Vec<&'static str>, String)], font: &FontId) {
    // Measure first to center the whole line.
    let mut parts: Vec<(Vec<f32>, f32)> = Vec::new();
    let mut total = 0.0;
    for (keys, label) in hints {
        let mut ws = Vec::new();
        for k in keys {
            let g = ui.painter().layout_no_wrap(k.to_string(), font.clone(), p.text_dim);
            ws.push(g.size().x + 12.0);
            total += g.size().x + 16.0;
        }
        let lw = ui.painter().layout_no_wrap(label.clone(), font.clone(), p.text_dim).size().x;
        parts.push((ws, lw));
        total += lw + 18.0;
    }
    let mut x = rect.center().x - total / 2.0;
    for ((keys, label), (ws, lw)) in hints.iter().zip(parts) {
        for (k, w) in keys.iter().zip(ws) {
            chip(ui, p, x + w, rect.center().y, k, font.clone());
            x += w + 4.0;
        }
        ui.painter()
            .text(Pos2::new(x + 2.0, rect.center().y), Align2::LEFT_CENTER, label, font.clone(), p.text_dim);
        x += lw + 18.0;
    }
    let _ = icon_font(1.0);
}

#[cfg(test)]
mod rows_tests {
    use super::{PRow, Rows};

    #[test]
    fn each_row_keeps_its_target() {
        let mut rows = Rows::default();
        rows.push(PRow { title: "a".into(), ..Default::default() }, 'a');
        rows.push(PRow { title: "b".into(), ..Default::default() }, 'b');
        assert_eq!(rows.rows().len(), 2);
        assert_eq!(rows.get(1), Some(&'b'));
        assert_eq!(rows.get(2), None);
        assert_eq!(rows.position(|t| *t == 'b'), Some(1));
        for (r, t) in rows.iter_mut() {
            assert_eq!(r.title, t.to_string());
        }
    }
}
