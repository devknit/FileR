//! The keyboard: keys held and letters typed, and what they do in the
//! listing, the sidebar, the inspector and the filter.

use crate::app::{App, Popup, VK_DELETE, VK_INSERT, VK_V};
use crate::commands::{self, Cmd};
use crate::platform;
use crate::settings::ViewMode;
use egui::{Context, Event, Key, Modifiers, Pos2};
use std::time::{Duration, Instant};

const VK_APPS: i32 = 0x5D;

/// Keys held and letters typed, as of the last frame.
pub struct Keys {
    pub paste_down: bool,
    pub insert_down: bool,
    pub apps_down: bool,
    /// When the last paste ran: egui's paste event and the key read here
    /// come for the same press, which pastes once.
    pub last_paste: Instant,
    /// The letters typed to jump to a name, and when the last came: as in
    /// Explorer, letters typed within a second add up.
    pub jump: (String, Instant),
}

impl Keys {
    pub fn new() -> Self {
        Self { paste_down: false, insert_down: false, apps_down: false, last_paste: Instant::now(), jump: (String::new(), Instant::now()) }
    }
}

impl App {
    pub(crate) fn handle_keys(&mut self, ctx: &Context) {
        let focused = ctx.input(|i| i.focused);
        let v = platform::key_down(VK_V);
        let ins = platform::key_down(VK_INSERT);
        let v_edge = v && !self.keys.paste_down;
        let ins_edge = ins && !self.keys.insert_down;
        self.keys.paste_down = v;
        self.keys.insert_down = ins;
        let apps = platform::key_down(VK_APPS);
        let apps_edge = apps && !self.keys.apps_down;
        self.keys.apps_down = apps;

        // Keys go to an open dialog (Enter, Escape), not to the listing.
        if self.dialog_open() {
            return;
        }

        // Escape while renaming drops the new name. egui takes the focus from
        // the field before it is drawn (the field would see no Escape, as
        // the listing below takes the key, and keep the name).
        // Only this window's: a rename in another window goes on there.
        let ids = self.window_panel_ids();
        let renaming = ids.iter().filter_map(|id| self.panel(*id)).any(|p| p.tab().renaming.is_some()) || self.bm_renaming.is_some();
        if renaming && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            for id in ids {
                if let Some(p) = self.panel_mut(id) {
                    p.tab_mut().renaming = None;
                }
            }
            self.bm_renaming = None;
            return;
        }

        // Mouse side buttons: back / forward in the hovered panel.
        let (x1, x2, hover) = ctx.input(|i| {
            (
                i.pointer.button_pressed(egui::PointerButton::Extra1),
                i.pointer.button_pressed(egui::PointerButton::Extra2),
                i.pointer.hover_pos(),
            )
        });
        if x1 || x2 {
            if let Some(pos) = hover {
                if let Some((id, _)) = self.panel_rects.iter().find(|(_, r)| r.contains(pos)) {
                    self.active_panel = *id;
                }
            }
            self.exec(if x1 { Cmd::Back } else { Cmd::Forward });
        }

        if self.filter_focus {
            self.filter_keys(ctx);
            return;
        }
        let side = self.side_focus && self.sidebar_visible;
        self.insp_focus &= !side && self.active().inspector.is_some();
        let insp = self.insp_focus;
        // A rename just started takes the keys before its field is drawn
        // and focused (in this frame, after the keys): an arrow would move
        // the listing (or the sidebar) off the item being renamed.
        let typing = ctx.wants_keyboard_input() || self.rename_coming();
        if apps_edge && focused && !side && !typing {
            self.exec(Cmd::ContextMenu);
        }
        if typing {
            return;
        }
        // Escape calls off a place told as being checked (#508): after a
        // dialog, a menu or palette, a drag, a rename and a field typed in
        // (each takes it first), before the sidebar, the inspector and the
        // listing (the filter, the selection).
        if self.checking_told_in(ctx.viewport_id()) && ctx.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.call_off_asked();
        }
        if side {
            self.side_keys(ctx);
        }
        if insp {
            self.insp_keys(ctx);
        }

        let (events, mods) = ctx.input(|i| (i.events.clone(), i.modifiers));
        let mut cmds = Vec::new();
        let mut typed = String::new();
        let mut skip_text = false;
        for ev in &events {
            match ev {
                Event::Key { key, physical_key, pressed: true, modifiers, .. } => {
                    skip_text = modifiers.ctrl || modifiers.alt || modifiers.command;
                    // The key is the character typed (Shift+1 is "!" on many
                    // keyboards): without a command for it, the key pressed.
                    let c = self.key_command(*key, *modifiers).or_else(|| physical_key.filter(|p| p != key).and_then(|p| commands::lookup(p, *modifiers)));
                    if let Some(c) = c {
                        cmds.push(c);
                        skip_text = true;
                    }
                }
                Event::Text(t) if !skip_text => typed.push_str(t),
                Event::Text(_) => skip_text = false,
                // egui turns these keys into clipboard events (with Shift
                // or Alt too): the command is the one bound to the key.
                Event::Copy => cmds.extend(commands::lookup(if ins { Key::Insert } else { Key::C }, mods)),
                Event::Cut => cmds.extend(commands::lookup(if platform::key_down(VK_DELETE) { Key::Delete } else { Key::X }, mods)),
                Event::Paste(_) => {
                    if self.keys.last_paste.elapsed() > Duration::from_millis(200) {
                        self.keys.last_paste = Instant::now();
                        cmds.extend(commands::lookup(if ins { Key::Insert } else { Key::V }, mods));
                    }
                }
                _ => {}
            }
        }
        // Without text on the clipboard egui sends no paste: the keys are
        // read here.
        let paste_key = if v_edge && (mods.ctrl || mods.command) {
            Some(Key::V)
        } else if ins_edge && mods.shift {
            Some(Key::Insert)
        } else {
            None
        };
        if let Some(k) = paste_key.filter(|_| focused && self.keys.last_paste.elapsed() > Duration::from_millis(200)) {
            self.keys.last_paste = Instant::now();
            cmds.extend(commands::lookup(k, mods));
        }
        // Consume handled keys so egui widgets do not react to them. The
        // copy goes on to the text chosen in a Markdown preview only while
        // the inspector has the keys.
        ctx.input_mut(|i| {
            i.events.retain(|e| !matches!(e, Event::Key { pressed: true, .. } | Event::Text(_)) && (insp || !matches!(e, Event::Copy | Event::Cut)));
        });
        // While the sidebar or the inspector has the keys, nothing acts on
        // the listing's items.
        if side || insp {
            cmds.retain(|c| !acts_on_items(*c));
        }
        for c in cmds {
            self.exec(c);
        }
        let typed: String = typed.chars().filter(|c| !c.is_control()).collect();
        // A rename started by a key takes the letters typed with it: its
        // field is drawn in this frame, after the keys.
        if !typed.is_empty() && self.rename_coming() {
            ctx.input_mut(|i| i.events.push(Event::Text(typed)));
            return;
        }
        if !typed.is_empty() && !side && !insp {
            match self.opts.char_key_action {
                crate::settings::CharKeyAction::TypeInFilter => {
                    let t = self.tab_mut();
                    let f = format!("{}{}", t.filter, typed);
                    t.set_filter(f);
                    self.filter_focus = true;
                }
                crate::settings::CharKeyAction::JumpToName => {
                    if self.keys.jump.1.elapsed() > Duration::from_secs(1) {
                        self.keys.jump.0.clear();
                    }
                    self.keys.jump.0.push_str(&typed.to_lowercase());
                    self.keys.jump.1 = Instant::now();
                    let q = self.keys.jump.0.clone();
                    let t = self.tab_mut();
                    let names: Vec<String> = t.rows.iter().map(|r| r.e.name.to_lowercase()).collect();
                    if let Some(i) = jump_target(&names, t.cursor(), &q) {
                        t.move_cursor(i as isize, false);
                    }
                }
                crate::settings::CharKeyAction::Ignore => {}
            }
        }
    }

    /// Whether a rename has started whose field is not yet given the focus
    /// (in this window).
    fn rename_coming(&self) -> bool {
        self.window_panel_ids().into_iter().filter_map(|id| self.panel(id)).any(|p| p.tab().renaming.as_ref().is_some_and(|r| r.focus.pending()))
            || self.bm_renaming.as_ref().is_some_and(|(_, _, focus)| focus.pending())
    }

    /// The panels of this window (`panels` holds every window's).
    fn window_panel_ids(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        ids
    }

    /// Where Tab goes, in order: the sidebar (when shown), then each panel's
    /// listing and its inspector (when open).
    pub(crate) fn focus_stops(&self) -> Vec<FocusStop> {
        let mut ids = Vec::new();
        self.root.leaves(&mut ids);
        let mut stops = Vec::new();
        if self.sidebar_visible {
            stops.push(FocusStop::Sidebar);
        }
        for id in ids {
            stops.push(FocusStop::Listing(id));
            if self.panel(id).is_some_and(|p| p.inspector.is_some()) {
                stops.push(FocusStop::Inspector(id));
            }
        }
        stops
    }

    /// The keys of the inspector: the arrows, the page keys, Home and End
    /// scroll it; Ctrl+PageUp and Ctrl+PageDown turn a PDF's pages; Ctrl+A
    /// chooses all its text and Ctrl+C copies what is chosen; Esc lets go
    /// of what is chosen, then gives the keys back to the listing.
    fn insp_keys(&mut self, ctx: &Context) {
        use crate::inspector::Nav;
        let mut navs = Vec::new();
        let paged = self.active().inspector.as_ref().is_some_and(|i| i.page_nav().is_some());
        let mut turn = 0;
        let (all, esc, copy) = ctx.input_mut(|i| {
            // The moving keys with Shift and Ctrl, in order; not with Alt
            // (Alt+Left is Back), nor Ctrl+PageUp and Ctrl+PageDown (the
            // tabs), but where they turn a PDF's pages (#618).
            i.events.retain(|e| {
                let Event::Key { key, pressed: true, modifiers: m, .. } = e else { return true };
                let ctrl = m.ctrl || m.command;
                if paged && ctrl && !m.shift && !m.alt && matches!(key, Key::PageUp | Key::PageDown) {
                    turn += if *key == Key::PageUp { -1 } else { 1 };
                    return false;
                }
                let n = match key {
                    Key::ArrowUp => Nav::Up,
                    Key::ArrowDown => Nav::Down,
                    Key::ArrowLeft => Nav::Left,
                    Key::ArrowRight => Nav::Right,
                    Key::PageUp if !ctrl => Nav::PageUp,
                    Key::PageDown if !ctrl => Nav::PageDown,
                    Key::Home => Nav::Home,
                    Key::End => Nav::End,
                    _ => return true,
                };
                if m.alt {
                    return true;
                }
                navs.push((n, m.shift, ctrl));
                false
            });
            let all = crate::ui_chrome::take_key(i, true, Key::A);
            let esc = crate::ui_chrome::take_key(i, false, Key::Escape);
            (all, esc, i.events.iter().any(|e| matches!(e, Event::Copy)))
        });
        let Some(insp) = self.active_mut().inspector.as_mut() else { return };
        for (n, shift, ctrl) in navs {
            insp.nav(n, shift, ctrl);
        }
        if turn != 0 {
            insp.turn_page(turn);
        }
        if all {
            insp.select_all();
        }
        if copy {
            insp.copy(ctx);
        }
        if esc {
            if insp.has_selection() {
                insp.clear_selection();
            } else {
                self.insp_focus = false;
            }
        }
    }

    /// Plain navigation keys first, then the command table.
    fn key_command(&mut self, key: Key, m: Modifiers) -> Option<Cmd> {
        let view = self.tab().view;
        let plain = !m.ctrl && !m.alt && !m.command;
        let (rows_per_col, cols_per_row) = self.active().grid;
        let cur = self.tab().cursor().map(|c| c as isize).unwrap_or(-1);
        let step: Option<isize> = match (key, view) {
            (Key::ArrowDown, v) if v.is_icons() => Some(cols_per_row as isize),
            (Key::ArrowUp, v) if v.is_icons() => Some(-(cols_per_row as isize)),
            (Key::ArrowRight, v) if v.is_icons() => Some(1),
            (Key::ArrowLeft, v) if v.is_icons() => Some(-1),
            (Key::ArrowRight, ViewMode::List) => Some(rows_per_col as isize),
            (Key::ArrowLeft, ViewMode::List) => Some(-(rows_per_col as isize)),
            (Key::ArrowDown, _) => Some(1),
            (Key::ArrowUp, _) => Some(-1),
            _ => None,
        };
        if let Some(s) = step {
            if plain || m.ctrl || m.command {
                let target = if cur < 0 { 0 } else { (cur + s).max(0) };
                let t = self.tab_mut();
                if m.ctrl || m.command {
                    let n = t.rows.len() as isize;
                    if n > 0 {
                        t.set_cursor(target.clamp(0, n - 1) as usize);
                        t.scroll_to_cursor = true;
                    }
                } else {
                    t.move_cursor(target, m.shift);
                }
                return None;
            }
        }
        // Home, End and the page keys as in Explorer: Shift chooses from the
        // anchor, Ctrl moves the cursor alone (with the page keys, Ctrl
        // switches and moves tabs).
        let page = self.active().page_rows.max(1) as isize;
        let n = self.tab().rows.len() as isize;
        let jump = match key {
            Key::Home => Some(0),
            Key::End => Some(n - 1),
            Key::PageUp => Some(cur.max(0) - page),
            Key::PageDown => Some(cur.max(0) + page),
            _ => None,
        };
        let ctrl = m.ctrl || m.command;
        let page_key = matches!(key, Key::PageUp | Key::PageDown);
        if let Some(target) = jump.filter(|_| n > 0 && !m.alt && !(page_key && ctrl)) {
            let t = self.tab_mut();
            if m.shift {
                t.move_cursor(target.max(0), true);
                return None;
            }
            if ctrl {
                t.set_cursor(target.clamp(0, n - 1) as usize);
                t.scroll_to_cursor = true;
                return None;
            }
        }
        if key == Key::F10 && plain {
            let pos = Pos2::new(8.0, self.title_h());
            self.open_popup(Popup::Hamburger { pos, sel: 0, sub: None });
            return None;
        }
        if key == Key::Escape && plain {
            let t = self.tab_mut();
            if !t.filter.is_empty() {
                t.set_filter(String::new());
            } else if t.subfolders {
                t.toggle_subfolders();
            } else {
                t.clear_selection();
            }
            return None;
        }
        if key == Key::Backspace && plain && !self.tab().filter.is_empty() {
            let t = self.tab_mut();
            let mut f = t.filter.clone();
            f.pop();
            t.set_filter(f);
            return None;
        }
        commands::lookup(key, m)
    }

    fn filter_keys(&mut self, ctx: &Context) {
        let take = |m: Modifiers, k: Key| ctx.input_mut(|i| i.consume_key(m, k));
        // Esc leaves the filter with its text: Esc in the listing clears it.
        if take(Modifiers::NONE, Key::Escape) {
            self.filter_focus = false;
            return;
        }
        let mut moves: Vec<isize> = Vec::new();
        if take(Modifiers::NONE, Key::ArrowDown) {
            moves.push(1);
        }
        if take(Modifiers::NONE, Key::ArrowUp) {
            moves.push(-1);
        }
        let page = self.active().page_rows as isize;
        if take(Modifiers::NONE, Key::PageDown) {
            moves.push(page);
        }
        if take(Modifiers::NONE, Key::PageUp) {
            moves.push(-page);
        }
        let ctrl_enter = take(Modifiers::COMMAND, Key::Enter);
        let enter = take(Modifiers::NONE, Key::Enter);
        // The keys for the subfolders (Ctrl+E, Ctrl+Shift+F) change what is
        // filtered: they work while typing too.
        let subfolders = ctx.input_mut(|i| {
            let before = i.events.len();
            i.events.retain(|e| !matches!(e, Event::Key { key, pressed: true, modifiers, .. } if commands::lookup(*key, *modifiers) == Some(Cmd::ToggleSubfolders)));
            i.events.len() != before
        });
        if subfolders {
            self.exec(Cmd::ToggleSubfolders);
        }
        for m in moves {
            let t = self.tab_mut();
            let cur = t.cursor().map(|c| c as isize).unwrap_or(-1);
            t.move_cursor((cur + m).max(0), false);
        }
        if ctrl_enter {
            self.exec(Cmd::OpenInNewTab);
        } else if enter {
            self.exec(Cmd::Activate);
        }
    }
}

/// Where Tab takes the keys: the sidebar, a panel's listing or its
/// inspector.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum FocusStop {
    Sidebar,
    Listing(u64),
    Inspector(u64),
}

/// Where typing `q` (lowercase) jumps among `names` (lowercase) with the
/// cursor at `cursor`: the first name from the cursor on that starts with
/// it; a letter alone, or typed again and again, goes on to the next name
/// with it.
pub(crate) fn jump_target(names: &[String], cursor: Option<usize>, q: &str) -> Option<usize> {
    let mut chars = q.chars();
    let first = chars.next()?;
    let repeated = chars.all(|c| c == first);
    let n = names.len();
    let from = cursor.unwrap_or(0);
    let find = |q: &str, skip: usize| (0..n).map(|k| (from + skip + k) % n).find(|&i| names[i].starts_with(q));
    if repeated {
        return find(&first.to_string(), 1);
    }
    find(q, 0)
}

/// Commands on the listing's cursor or selection (Delete and F2 also work
/// on the sidebar's bookmarks, so they are not here).
fn acts_on_items(c: Cmd) -> bool {
    matches!(
        c,
        Cmd::Activate
            | Cmd::ToggleCursorSelection
            | Cmd::OpenInNewTab
            | Cmd::OpenInRightSplit
            | Cmd::OpenInBottomSplit
            | Cmd::OpenInNewWindow
            | Cmd::TreeOpen
            | Cmd::TreeClose
            | Cmd::TreeOpenAll
            | Cmd::Properties
            | Cmd::ContextMenu
            | Cmd::Copy
            | Cmd::Cut
            | Cmd::SelectAll
            | Cmd::CopyPath
            | Cmd::BookmarkSelection
            | Cmd::SelectFirst
            | Cmd::SelectLast
            | Cmd::ScrollSelectUp
            | Cmd::ScrollSelectDown
    )
}
