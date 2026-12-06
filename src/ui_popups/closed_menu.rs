//! The menu of the tabs and windows closed, opened beside an item of the
//! tab menus, and the menu of a closed window's tabs beside it.

use super::*;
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
        let menu = ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", key))))?;
        Some(Pos2::new(menu.right() - 4.0, row.top() - 6.0))
    }

    /// The press of the pointer this frame is in one of the open menus of
    /// the closed tabs (`subs`), past the first `skip`.
    pub(super) fn pressed_in_closed_menus(&self, ctx: &Context, subs: &[SubMenu], skip: usize) -> bool {
        let keys = [LIST, WINDOW];
        let press = ctx.input(|i| i.pointer.any_pressed().then(|| i.pointer.interact_pos()).flatten());
        let Some(at) = press else { return false };
        keys.iter().take(subs.len()).skip(skip).any(|k| ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", *k)))).is_some_and(|r| r.contains(at)))
    }

    /// The item of the tab menus opening the menu of the closed tabs.
    pub(super) fn closed_menu_item(&self) -> DItem {
        DItem::new(tr("closed.menu")).keys("\u{203A}").on(!self.closed_tabs.is_empty())
    }

    fn closed_tab_item(&mut self, t: &ClosedTab) -> DItem {
        DItem::new(fsutil::display_name(&t.path)).tex(self.icons.item_icon(&icon_source(&t.path), 32))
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
                        items.push(self.closed_tab_item(t));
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
                            fit_beside(ctx, WINDOW, LIST, &mut s);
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
                    Closed::Tab(t) => self.closed_tab_item(t),
                    Closed::Window(w) => DItem::new(trf("closed.window", &[("count", &w.tabs().count().to_string())])).g(glyph::MAXIMIZE).keys("\u{203A}"),
                });
            }
            let in_window_menu = self.pressed_in_closed_menus(ctx, subs, 1);
            let back = left(ctx);
            let base = s.pos;
            let open_window = |this: &Self, i: usize| SubMenu { pos: this.beside_item(ctx, LIST, i).unwrap_or(base + Vec2::new(200.0, 0.0)), sel: 0, from: i };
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
                    fit_beside(ctx, LIST, parent, &mut s);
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

    /// The menu of the closed tabs opens beside item `i` of menu `key`.
    pub(super) fn open_closed_menu(&self, ctx: &Context, key: &str, i: usize, pos: Pos2) -> Vec<SubMenu> {
        vec![SubMenu { pos: self.beside_item(ctx, key, i).unwrap_or(pos), sel: 0, from: i }]
    }
}

/// A menu `key` opened at the right of menu `parent` that did not fit there
/// (moved left, over the parent) goes to the parent's left instead.
fn fit_beside(ctx: &Context, key: &str, parent: &str, s: &mut SubMenu) {
    let area = |k: &str| ctx.memory(|m| m.area_rect(egui::Id::new(("dropdown", k))));
    let (Some(r), Some(p)) = (area(key), area(parent)) else { return };
    if r.left() < s.pos.x - 0.5 {
        let x = (p.left() + 4.0 - r.width()).max(ctx.screen_rect().left() + 4.0);
        if (x - s.pos.x).abs() > 0.5 {
            s.pos.x = x;
            ctx.request_repaint();
        }
    }
}
