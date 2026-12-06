//! The menu of the tabs and windows closed, opened beside an item of the
//! tab menus, and the menu of a closed window's tabs beside it.

use super::*;
use crate::ui_chrome::small_icon_px;
use crate::app::{Closed, ClosedTab, SubMenu};

/// The menu of the closed tabs and windows.
const LIST: &str = "closed_list";
/// The menu of a closed window's tabs.
const WINDOW: &str = "closed_window";

impl App {
    /// Where a menu opens beside item `i` of menu `key` (as last drawn).
    pub(super) fn beside_item(&self, ctx: &Context, key: &str, i: usize) -> Option<Pos2> {
        let rows: Vec<Rect> = ctx.data(|m| m.get_temp(egui::Id::new(("dropdown_rows", key))))?;
        let row = rows.get(i)?;
        let menu = area(ctx, key)?;
        Some(Pos2::new(menu.right() - 4.0, row.top() - 6.0))
    }

    /// The press of the pointer this frame is in one of the open menus of
    /// the closed tabs (`subs`), past the first `skip`.
    pub(super) fn pressed_in_closed_menus(&self, ctx: &Context, subs: &[SubMenu], skip: usize) -> bool {
        let keys = [LIST, WINDOW];
        let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        let Some(at) = press else { return false };
        keys.iter().take(subs.len()).skip(skip).any(|k| area(ctx, k).is_some_and(|r| r.contains(at)))
    }

    /// The item of the tab menus opening the menu of the closed tabs.
    pub(super) fn closed_menu_item(&self) -> DItem {
        DItem::new(tr("closed.menu")).keys("\u{203A}").on(!self.closed_tabs.is_empty())
    }

    fn closed_tab_item(&mut self, ctx: &Context, t: &ClosedTab) -> DItem {
        DItem::new(fsutil::display_name(&t.path)).tex(self.icons.item_icon(&icon_source(&t.path), small_icon_px(ctx.pixels_per_point())))
    }

    /// The menus of the closed tabs and windows open beside a menu (`subs`:
    /// the list, then a window's tabs), drawn before that menu: their keys
    /// and clicks come first. A tab chosen opens in this window, a window
    /// in a new one. True when one was chosen: every menu closes.
    pub(super) fn closed_menus(&mut self, ctx: &Context, parent: &str, subs: &mut Vec<SubMenu>) -> bool {
        // Newest first.
        let list: Vec<Closed> = self.closed_tabs.iter().rev().cloned().collect();
        if list.is_empty() {
            subs.clear();
            return false;
        }
        let left = |ctx: &Context| ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowLeft));
        if subs.len() > 1 {
            let mut s = subs[1];
            match list.get(s.from) {
                Some(Closed::Window(w)) => {
                    let mut items = vec![DItem::new(tr("closed.restore_window")).g(glyph::RESTORE), DItem::sep()];
                    for t in w.tabs() {
                        items.push(self.closed_tab_item(ctx, t));
                    }
                    let back = left(ctx);
                    match self.dropdown(ctx, WINDOW, s.pos, &mut s.sel, &items) {
                        DResult::Chose(0) => {
                            self.reopen_closed_at(s.from);
                            return true;
                        }
                        DResult::Chose(i) => {
                            self.reopen_closed_window_tab(s.from, i - 2);
                            return true;
                        }
                        DResult::Close => subs.truncate(1),
                        _ if back => subs.truncate(1),
                        _ => {
                            fit_beside(ctx, WINDOW, LIST, opened_left(ctx, LIST, parent), &mut s);
                            subs[1] = s;
                        }
                    }
                }
                _ => subs.truncate(1),
            }
        }
        if let Some(mut s) = subs.first().copied() {
            let mut items = Vec::new();
            for c in &list {
                items.push(match c {
                    Closed::Tab(t) => self.closed_tab_item(ctx, t),
                    Closed::Window(w) => DItem::new(trf("closed.window", &[("count", &w.tabs().count().to_string())])).g(glyph::MAXIMIZE).keys("\u{203A}"),
                });
            }
            let in_window_menu = self.pressed_in_closed_menus(ctx, subs, 1);
            let back = left(ctx);
            let base = s.pos;
            let open_window = |this: &Self, i: usize| {
                let mut pos = this.beside_item(ctx, LIST, i).unwrap_or(base + Vec2::new(200.0, 0.0));
                if let Some(x) = left_of(ctx, WINDOW, LIST).filter(|_| opened_left(ctx, LIST, parent)).and_then(fitting) {
                    pos.x = x;
                }
                SubMenu { pos, sel: 0, from: i }
            };
            match self.dropdown(ctx, LIST, s.pos, &mut s.sel, &items) {
                DResult::Chose(i) => match list.get(i) {
                    Some(Closed::Window(_)) => {
                        let w = open_window(self, i);
                        subs.truncate(1);
                        subs[0].sel = i;
                        subs.push(w);
                    }
                    _ => {
                        self.reopen_closed_at(i);
                        return true;
                    }
                },
                DResult::Close if in_window_menu => {}
                DResult::Close => subs.clear(),
                _ if back => subs.clear(),
                _ => {
                    fit_beside(ctx, LIST, parent, false, &mut s);
                    subs[0] = s;
                    let on_window = matches!(list.get(s.sel), Some(Closed::Window(_)));
                    if subs.len() == 1 && on_window && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                        let w = open_window(self, s.sel);
                        subs.push(w);
                    }
                }
            }
        }
        false
    }

    /// Menu `key` of `items` with the item opening the menu of the closed
    /// tabs after them, and that menu (`subs`) beside it: the item chosen,
    /// or → on it, opens the menu; a click in it keeps this one open. `None`
    /// when a closed tab or window was chosen (every menu closes); else the
    /// result for `items`.
    pub(super) fn with_closed_menus(&mut self, ctx: &Context, key: &str, pos: Pos2, sel: &mut usize, subs: &mut Vec<SubMenu>, mut items: Vec<DItem>) -> Option<DResult> {
        if self.closed_menus(ctx, key, subs) {
            return None;
        }
        let closed = items.len();
        items.push(self.closed_menu_item());
        let in_subs = self.pressed_in_closed_menus(ctx, subs, 0);
        Some(match self.dropdown(ctx, key, pos, sel, &items) {
            DResult::Close if in_subs => DResult::None,
            DResult::Chose(i) if i == closed => {
                *subs = self.open_closed_menu(ctx, key, i, pos);
                DResult::None
            }
            r @ (DResult::None | DResult::Moved(..) | DResult::Reordered(_) | DResult::Toggled(_)) => {
                if subs.is_empty() && *sel == closed && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::ArrowRight)) {
                    *subs = self.open_closed_menu(ctx, key, *sel, pos);
                }
                r
            }
            r => r,
        })
    }

    /// The menu of the closed tabs opens beside item `i` of menu `key`.
    pub(super) fn open_closed_menu(&self, ctx: &Context, key: &str, i: usize, pos: Pos2) -> Vec<SubMenu> {
        vec![SubMenu { pos: self.beside_item(ctx, key, i).unwrap_or(pos), sel: 0, from: i }]
    }
}

/// The place of menu `key` as last drawn.
fn area(ctx: &Context, key: &str) -> Option<Rect> {
    ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key))))
}

/// Menu `key` went to the left of menu `parent` (it had no room at the
/// right), as last drawn.
fn opened_left(ctx: &Context, key: &str, parent: &str) -> bool {
    matches!((area(ctx, key), area(ctx, parent)), (Some(r), Some(p)) if r.center().x < p.center().x)
}

/// Where menu `key` opens at the left of menu `parent`, and whether it fits
/// there (else it is cut at the screen's left) (`None` before either was
/// drawn).
fn left_of(ctx: &Context, key: &str, parent: &str) -> Option<(f32, bool)> {
    let (r, p) = (area(ctx, key)?, area(ctx, parent)?);
    let edge = ctx.screen_rect().left() + 4.0;
    let x = p.left() + 4.0 - r.width();
    Some((x.max(edge), x >= edge - 0.5))
}

/// The place at the left, when the menu fits there.
fn fitting((x, fits): (f32, bool)) -> Option<f32> {
    fits.then_some(x)
}

/// Menu `key` beside menu `parent`, placed by `place_beside` for its width
/// as last drawn. Told by its width as the dropdown moves it, not by where
/// it was drawn: a menu shown for the first time is placed for egui's
/// default size.
fn fit_beside(ctx: &Context, key: &str, parent: &str, left: bool, s: &mut SubMenu) {
    let (Some(r), Some(p)) = (area(ctx, key), area(ctx, parent)) else { return };
    let x = place_beside(ctx.screen_rect(), p, r.width(), s.pos.x, left);
    if (x - s.pos.x).abs() > 0.5 {
        s.pos.x = x;
        ctx.request_repaint();
    }
}

/// Where a menu `width` wide (with its frame), at `x` beside menu `parent`,
/// goes. One at the parent's right that does not fit there (the dropdown
/// would move it left, over the parent) goes to the parent's left instead;
/// so does one opened from a menu that went left (`left`), as Windows'
/// menus do, when it fits there (else it stays at the right, over the
/// grandparent only). With room at neither side, it goes to the side with
/// more (over the parent the least). One left at the parent's left by an
/// older width (a narrower menu's) that no longer fits there goes back to
/// the right when the right is the side for it now.
pub(super) fn place_beside(screen: Rect, parent: Rect, width: f32, x: f32, left: bool) -> f32 {
    let edge = screen.left() + 4.0;
    let right_edge = screen.right() - 8.0 + 0.5;
    let at_left = parent.left() + 4.0 - width;
    let at_right = parent.right() - 4.0;
    let fits_left = at_left >= edge - 0.5;
    let fits_right = at_right + width <= right_edge;
    let rather_left = fits_left || (!fits_right && at_left - edge > right_edge - (at_right + width));
    if (left && fits_left) || (x + width > right_edge && rather_left) {
        at_left.max(edge)
    } else if x < at_right - 0.5 && !rather_left {
        at_right
    } else {
        x
    }
}
