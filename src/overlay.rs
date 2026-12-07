//! What shows over the panels of a window: a popup (a palette, a menu, a
//! dropdown), a confirmation, the question about a name already in the
//! target folder, the dialogs about Google Drive and about closing a window
//! with locked tabs, and a message; each in the window it opened in.

use crate::app::{Confirm, GdrivePrompt, Popup};
use egui::ViewportId;
use std::time::{Duration, Instant};

/// A message shows this long.
pub(crate) const TOAST_FOR: Duration = Duration::from_secs(6);

#[derive(Default)]
pub struct Overlay {
    pub popup: Option<Popup>,
    /// The kind of popup shown, and the frames it has been shown (it is
    /// laid out over the first few).
    pub popup_kind: Option<std::mem::Discriminant<Popup>>,
    pub popup_age: u8,
    pub confirm: Option<Confirm>,
    /// A message: its text, whether it tells of an error, and when it came.
    pub toast: Option<(String, bool, Instant)>,
    /// How long the message shows: `TOAST_FOR`, longer for one to read
    /// through (`toast_for`).
    pub toast_lasts: Duration,
    /// The message tells of something still under way: it stays until
    /// taken away (`drop_held_toast`), or another message takes its place.
    pub toast_held: bool,
    /// The window a popup, confirmation or toast belongs to.
    pub popup_vid: Option<ViewportId>,
    pub confirm_vid: Option<ViewportId>,
    pub toast_vid: Option<ViewportId>,
    /// The window asking about a name already in the target folder.
    pub clash_vid: Option<ViewportId>,
    /// "The same for the rest" is ticked in that dialog.
    pub clash_all: bool,
    /// The dialog about Google Drive for desktop, in the window it opened in.
    pub gdrive_prompt: Option<(GdrivePrompt, ViewportId)>,
    /// A window with locked tabs asked to close while other windows are
    /// open: asks (in that window) whether to carry the tabs over.
    pub close_prompt: Option<ViewportId>,
    /// The button of a dialog with the keyboard focus: the dialog, the
    /// button, and the frame it was last drawn in.
    pub dialog_focus: Option<(egui::Id, usize, u64)>,
}

impl Overlay {
    /// Opens `popup` in window `at`, in place of the one open (in this
    /// window or another): returned, to release what it holds (#394).
    #[must_use = "a context menu replaced holds the shell's menu"]
    pub fn open_popup(&mut self, popup: Popup, at: ViewportId) -> Option<Popup> {
        self.popup_vid = Some(at);
        self.popup.replace(popup)
    }

    pub fn open_confirm(&mut self, confirm: Confirm, at: ViewportId) {
        self.confirm = Some(confirm);
        self.confirm_vid = Some(at);
    }

    pub fn toast(&mut self, msg: String, error: bool, at: ViewportId) {
        self.toast = Some((msg, error, Instant::now()));
        self.toast_lasts = TOAST_FOR;
        self.toast_vid = Some(at);
        self.toast_held = false;
    }

    /// Shows `msg` in window `at` for `long`, longer than other messages (one
    /// to read through).
    pub fn toast_for(&mut self, msg: String, at: ViewportId, long: Duration) {
        self.toast(msg, false, at);
        self.toast_lasts = long;
    }

    /// When the message shown goes; none for one held (it stays until
    /// taken away).
    pub fn toast_ends(&self) -> Option<Instant> {
        self.toast.as_ref().filter(|_| !self.toast_held).map(|t| t.2 + self.toast_lasts)
    }

    /// Shows `msg` in window `at` until taken away (`drop_held_toast`).
    pub fn hold_toast(&mut self, msg: String, at: ViewportId) {
        self.toast(msg, false, at);
        self.toast_held = true;
    }

    /// Takes away the message held (not another that took its place).
    pub fn drop_held_toast(&mut self) {
        if self.toast_held {
            self.toast = None;
            self.toast_held = false;
        }
    }

    /// The message held shows.
    pub fn holds_toast(&self) -> bool {
        self.toast_held && self.toast.is_some()
    }

    /// The message goes once it has shown long enough (one held stays).
    pub fn expire_toast(&mut self) {
        if self.toast_ends().is_some_and(|ends| Instant::now() > ends) {
            self.toast = None;
        }
    }

    /// A job asks about a name already in the target folder (`asked`): the
    /// question shows in window `at` (the one it first showed in while it
    /// stays asked), "the same for the rest" not ticked.
    pub fn clash_asked(&mut self, asked: bool, at: ViewportId) {
        if asked {
            if self.clash_vid.is_none() {
                self.clash_vid = Some(at);
                self.clash_all = false;
            }
        } else {
            self.clash_vid = None;
        }
    }

    /// The popup is drawn in window `vid` (one not yet placed, in any).
    pub fn popup_in(&self, vid: ViewportId) -> bool {
        self.popup_vid.is_none_or(|v| v == vid)
    }

    /// Window `vid` is drawn, in front (`focused`) or not: the popup is left
    /// behind when this is its window and no longer in front, or another
    /// window is in front instead (#393). One not yet placed is not.
    pub fn popup_left_behind(&self, vid: ViewportId, focused: bool) -> bool {
        self.popup.is_some() && self.popup_vid.is_some_and(|v| (v == vid) != focused)
    }

    pub fn confirm_in(&self, vid: ViewportId) -> bool {
        self.confirm_vid.is_none_or(|v| v == vid)
    }

    /// The question about a name already there, unless a confirmation shows.
    pub fn clash_in(&self, vid: ViewportId) -> bool {
        self.confirm.is_none() && self.clash_vid == Some(vid)
    }

    pub fn toast_in(&self, vid: ViewportId) -> bool {
        self.toast_vid.is_none_or(|v| v == vid)
    }

    pub fn gdrive_in(&self, vid: ViewportId) -> bool {
        self.gdrive_prompt.as_ref().is_some_and(|(_, v)| *v == vid)
    }

    /// Window `vid` goes: what shows in it moves to the main window, but a
    /// popup (a menu of that window, say) closes: returned, to release
    /// what it holds. So does the question about closing that window.
    pub fn window_gone(&mut self, vid: ViewportId) -> Option<Popup> {
        let mut closed = None;
        if self.popup_vid == Some(vid) {
            closed = self.popup.take();
            self.popup_vid = None;
        }
        for v in [&mut self.confirm_vid, &mut self.toast_vid, &mut self.clash_vid] {
            if *v == Some(vid) {
                *v = Some(ViewportId::ROOT);
            }
        }
        if let Some((_, v)) = &mut self.gdrive_prompt {
            if *v == vid {
                *v = ViewportId::ROOT;
            }
        }
        if self.close_prompt == Some(vid) {
            self.close_prompt = None;
        }
        closed
    }

    /// After window `vid` is drawn: popups and messages stay in the window
    /// that opened them (those not yet placed, in this one); gone, they
    /// belong to none.
    pub fn stay_in(&mut self, vid: ViewportId) {
        self.popup_vid = self.popup.as_ref().map(|_| self.popup_vid.unwrap_or(vid));
        self.confirm_vid = self.confirm.as_ref().map(|_| self.confirm_vid.unwrap_or(vid));
        self.toast_vid = self.toast.as_ref().map(|_| self.toast_vid.unwrap_or(vid));
    }
}

#[cfg(test)]
mod tests {
    use super::Overlay;
    use egui::ViewportId;

    #[test]
    fn a_message_stays_in_the_window_it_came_in() {
        let (a, b) = (ViewportId::from_hash_of("a"), ViewportId::from_hash_of("b"));
        let mut o = Overlay::default();
        assert!(o.toast_in(a) && o.toast_in(b), "nothing placed: any window");
        o.toast("x".into(), false, a);
        o.stay_in(b);
        assert!(o.toast_in(a) && !o.toast_in(b));
        o.toast = None;
        o.stay_in(b);
        assert!(o.toast_vid.is_none(), "gone: in no window");
    }

    #[test]
    fn a_message_held_stays_until_taken_away_and_takes_away_no_other() {
        let a = ViewportId::from_hash_of("a");
        let mut o = Overlay::default();
        o.hold_toast("checking".into(), a);
        o.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(super::TOAST_FOR * 2).unwrap();
        o.expire_toast();
        assert!(o.holds_toast(), "held: it stays");
        o.drop_held_toast();
        assert!(o.toast.is_none() && !o.holds_toast(), "taken away");
        o.hold_toast("checking".into(), a);
        o.toast("error".into(), true, a);
        assert!(!o.holds_toast());
        o.drop_held_toast();
        assert_eq!(o.toast.as_ref().map(|t| t.0.as_str()), Some("error"), "another message in its place stays");
    }

    #[test]
    fn a_message_shown_longer_goes_once_shown_that_long() {
        use super::TOAST_FOR;
        use std::time::Duration;
        let a = ViewportId::from_hash_of("a");
        let mut o = Overlay::default();
        let came = |o: &Overlay| o.toast.as_ref().unwrap().2;
        // As if shown for `d`.
        let stays_after = |o: &mut Overlay, d: Duration| {
            o.toast.as_mut().unwrap().2 = std::time::Instant::now().checked_sub(d).unwrap();
            o.expire_toast();
            o.toast.is_some()
        };
        o.toast_for("read me".into(), a, TOAST_FOR * 3);
        assert!(came(&o) <= std::time::Instant::now(), "dated when it came");
        assert_eq!(o.toast_ends(), Some(came(&o) + TOAST_FOR * 3));
        assert!(stays_after(&mut o, TOAST_FOR * 2), "longer than another message: it stays");
        assert!(!o.holds_toast(), "not held: it goes by itself");
        assert!(!stays_after(&mut o, TOAST_FOR * 3 + Duration::from_secs(1)), "once shown as long as asked: gone");
        // Another message in its place shows as long as others do.
        o.toast_for("read me".into(), a, TOAST_FOR * 3);
        o.toast("other".into(), false, a);
        assert_eq!(o.toast_ends(), Some(came(&o) + TOAST_FOR));
        assert!(!stays_after(&mut o, TOAST_FOR + Duration::from_secs(1)));
        // One held does not go by itself.
        o.hold_toast("checking".into(), a);
        assert_eq!(o.toast_ends(), None);
    }

    #[test]
    fn the_question_about_a_name_keeps_its_window_while_asked() {
        let (a, b) = (ViewportId::from_hash_of("a"), ViewportId::from_hash_of("b"));
        let mut o = Overlay::default();
        o.clash_asked(true, a);
        o.clash_all = true;
        o.clash_asked(true, b);
        assert!(o.clash_in(a) && !o.clash_in(b));
        assert!(o.clash_all, "still the same question");
        o.clash_asked(false, b);
        o.clash_asked(true, b);
        assert!(o.clash_in(b));
        assert!(!o.clash_all, "a new question starts unticked");
    }

    #[test]
    fn a_popup_is_left_behind_once_its_window_is_not_in_front() {
        use crate::app::Popup;
        let (a, b) = (ViewportId::from_hash_of("a"), ViewportId::from_hash_of("b"));
        let mut o = Overlay::default();
        assert!(!o.popup_left_behind(a, false), "no popup");
        let _ = o.open_popup(Popup::Recents { pos: egui::Pos2::ZERO, sel: 0 }, a);
        assert!(!o.popup_left_behind(a, true), "its window in front");
        assert!(!o.popup_left_behind(b, false), "another window behind");
        assert!(o.popup_left_behind(a, false), "its window behind");
        assert!(o.popup_left_behind(b, true), "another window in front");
        o.popup_vid = None;
        assert!(!o.popup_left_behind(a, false) && !o.popup_left_behind(b, true), "not yet placed");
    }

    #[test]
    fn what_shows_in_a_window_that_goes_moves_to_the_main_one() {
        let (a, b) = (ViewportId::from_hash_of("a"), ViewportId::from_hash_of("b"));
        let mut o = Overlay::default();
        o.toast("x".into(), false, a);
        o.clash_asked(true, a);
        o.window_gone(b);
        assert!(o.toast_in(a) && o.clash_in(a), "another window going changes nothing");
        o.window_gone(a);
        assert!(o.toast_in(ViewportId::ROOT) && o.clash_in(ViewportId::ROOT));
        assert!(!o.toast_in(a) && !o.clash_in(a));
    }
}
