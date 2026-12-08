//! Saving the options and the state: what this FileR changed goes over the
//! files, keeping what another FileR saved meanwhile; and the session (the
//! panels and their tabs) to and from what is saved of it.

use crate::app::Panel;
use crate::fsutil;
#[cfg(test)]
use crate::fsutil::test_dirs as dirs;
use crate::layout::Node;
use crate::settings::{Options, SavedNode, SavedTab, State, ViewMode};
use crate::tab::Tab;
use egui::Context;
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Options changed are saved as they are made, not more often than this.
const OPTIONS_EVERY: Duration = Duration::from_millis(300);

/// What bringing the options up to date changed shows this long: longer
/// than other messages, to be read through.
const NOTICE_FOR: Duration = Duration::from_secs(15);

/// What this FileR last read or wrote of the files: only what changed since
/// goes over them.
pub struct Persist {
    opts_base: Options,
    /// When the options were last saved.
    opts_saved_at: Instant,
    state_base: State,
}

impl Persist {
    pub fn new(opts: &Options, state: &State) -> Self {
        Self { opts_base: opts.clone(), opts_saved_at: Instant::now(), state_base: state.clone() }
    }

    /// Options changed and not saved for a moment: due to be saved.
    pub fn options_due(&self, opts: &Options) -> bool {
        *opts != self.opts_base && self.opts_saved_at.elapsed() >= OPTIONS_EVERY
    }

    /// Saves the options changed in this FileR, keeping the ones another
    /// FileR saved meanwhile (and taking those on into `opts`). False: not
    /// saved (the file could not be read or written), kept as changed to be
    /// saved again a moment later.
    pub fn save_options(&mut self, opts: &mut Options) -> bool {
        self.opts_saved_at = Instant::now();
        let Some(merged) = opts.save_changes(&self.opts_base) else { return false };
        *opts = merged.clone();
        self.opts_base = merged;
        true
    }

    /// Saves what changed in `state`, keeping what another FileR saved
    /// meanwhile and taking that on. Not saved: kept as changed, for the
    /// next save.
    pub fn save_state(&mut self, state: &mut State) {
        let mine = (state.saved_views.clone(), state.default_view.clone());
        let Some(merged) = state.save_changes(&self.state_base) else { return };
        // Views another FileR saved: into the views in use, or the next
        // save would take them for removed here.
        let views_v = |s: &(BTreeMap<String, (PathBuf, crate::views::Saved)>, Option<crate::views::View>)| serde_json::to_value(s).ok();
        let theirs = (merged.saved_views.clone(), merged.default_view.clone());
        if views_v(&theirs) != views_v(&mine) {
            crate::views::load(&merged.saved_views, merged.default_view.clone());
        }
        *state = merged.clone();
        self.state_base = merged;
    }
}

impl crate::app::App {
    /// Tells, as FileR starts, what bringing the options up to date at
    /// startup changed: the memory kept for thumbnails lowered (#529).
    pub fn tell_options_brought_up_to_date(&mut self) {
        let Some(from) = self.opts.cache_mb_lowered_from else { return };
        let msg = crate::i18n::trf("toast.cache_lowered", &[("from", &from), ("to", &self.opts.cache_mb)]);
        self.overlay.toast_for(msg, egui::ViewportId::ROOT, NOTICE_FOR);
    }
}

/// How long the folders opened on start are waited on to tell whether they
/// are there: a share that does not answer (about 20 s) does not hold back
/// the window.
pub const CHECK_WITHIN: Duration = Duration::from_millis(300);

/// `check` of each of `paths`, asked on threads of its own: None for one
/// not answered within `within` (left to answer, unheard).
pub fn checked_within(paths: &[PathBuf], within: Duration, check: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Vec<Option<bool>> {
    let check = Arc::new(check);
    let (tx, rx) = std::sync::mpsc::channel();
    for (i, p) in paths.iter().enumerate() {
        let (tx, check, p) = (tx.clone(), check.clone(), p.clone());
        let _ = std::thread::Builder::new().name("check-folder".into()).spawn(move || {
            let _ = tx.send((i, check(&p)));
        });
    }
    drop(tx);
    let mut out = vec![None; paths.len()];
    let until = Instant::now() + within;
    while let Ok((i, found)) = rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
        out[i] = Some(found);
    }
    out
}

/// The panels of a saved session, added to `panels`; its tree. Tabs whose
/// folder is gone are left out; one not told in time (a share that does
/// not answer) is kept, its listing (read off the UI thread) telling.
pub fn restore(ctx: &Context, node: &SavedNode, panels: &mut Vec<Panel>) -> Node {
    restore_with(ctx, node, panels, CHECK_WITHIN, fsutil::is_folder)
}

fn restore_with(ctx: &Context, node: &SavedNode, panels: &mut Vec<Panel>, within: Duration, is_folder: impl Fn(&Path) -> bool + Send + Sync + 'static) -> Node {
    let mut paths = Vec::new();
    saved_paths(node, &mut paths);
    paths.sort();
    paths.dedup();
    let found = checked_within(&paths, within, is_folder);
    let gone: HashSet<PathBuf> = paths.into_iter().zip(found).filter(|(_, f)| *f == Some(false)).map(|(p, _)| p).collect();
    build(ctx, node, panels, &gone)
}

/// The folders of the tabs of `node`.
fn saved_paths(node: &SavedNode, out: &mut Vec<PathBuf>) {
    match node {
        SavedNode::Panel { tabs, .. } => out.extend(tabs.iter().map(|t| t.path.clone())),
        SavedNode::Split { a, b, .. } => {
            saved_paths(a, out);
            saved_paths(b, out);
        }
    }
}

/// The panels of `node`, without the tabs of the folders `gone`.
fn build(ctx: &Context, node: &SavedNode, panels: &mut Vec<Panel>, gone: &HashSet<PathBuf>) -> Node {
    match node {
        SavedNode::Panel { tabs, active } => {
            let kept: Vec<(usize, &SavedTab)> = tabs.iter().enumerate().filter(|(_, t)| !gone.contains(&t.path)).collect();
            // The active tab, where it is among those kept; gone, the next
            // one kept (the last, past the end) takes its place.
            let active = kept.iter().filter(|(i, _)| *i < *active).count();
            let tabs: Vec<Tab> = kept
                .into_iter()
                .map(|(_, t)| {
                    let mut tab = Tab::new(ctx, t.path.clone(), t.view);
                    tab.view = t.view;
                    tab.zoom = t.zoom;
                    tab.locked = t.locked;
                    tab
                })
                .collect();
            let tabs = if tabs.is_empty() {
                vec![Tab::new(ctx, dirs::home_dir().unwrap_or_default(), ViewMode::Details)]
            } else {
                tabs
            };
            let mut it = tabs.into_iter();
            let mut p = Panel::new(it.next().expect("at least one tab"));
            p.tabs.extend(it);
            p.active = active.min(p.tabs.len() - 1);
            let id = p.id;
            panels.push(p);
            Node::Leaf(id)
        }
        SavedNode::Split { vertical, ratio, a, b } => Node::Split {
            vertical: *vertical,
            ratio: ratio.clamp(0.1, 0.9),
            a: Box::new(build(ctx, a, panels, gone)),
            b: Box::new(build(ctx, b, panels, gone)),
        },
    }
}

/// What is saved of the tree `node` and its panels.
pub fn save_node(node: &Node, panels: &[Panel]) -> SavedNode {
    match node {
        Node::Leaf(id) => {
            let p = panels.iter().find(|p| p.id == *id);
            SavedNode::Panel {
                tabs: p
                    .map(|p| {
                        p.tabs
                            .iter()
                            .map(|t| SavedTab { path: t.path.clone(), view: t.view, zoom: t.zoom, locked: t.locked })
                            .collect()
                    })
                    .unwrap_or_default(),
                active: p.map_or(0, |p| p.active),
            }
        }
        Node::Split { vertical, ratio, a, b } => SavedNode::Split {
            vertical: *vertical,
            ratio: *ratio,
            a: Box::new(save_node(a, panels)),
            b: Box::new(save_node(b, panels)),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::{Persist, OPTIONS_EVERY};
    use crate::settings::{Options, SavedNode, SavedTab, State, ViewMode};
    use std::time::Duration;

    /// Checks that answer at once are told within this, even on a machine
    /// under load (which may take longer than `CHECK_WITHIN` to run them).
    const ANSWERED_WITHIN: Duration = Duration::from_secs(2);

    /// A check that does not answer (a share) is held until let go of (its
    /// `let_go` dropped), or this has passed.
    const HELD_FOR: Duration = Duration::from_secs(30);

    #[test]
    fn changed_options_are_due_a_moment_after_the_last_save() {
        let mut opts = Options::default();
        let persist = Persist::new(&opts, &State::default());
        assert!(!persist.options_due(&opts), "nothing changed");
        opts.font_size += 1.0;
        std::thread::sleep(OPTIONS_EVERY);
        assert!(persist.options_due(&opts));
    }

    #[test]
    fn the_active_tab_stays_active_when_tabs_before_it_are_gone() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let base = std::env::temp_dir().join(format!("filer_restore_active_{}", std::process::id()));
        let (a, b, c) = (base.join("a"), base.join("b"), base.join("c"));
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(&c).unwrap();
        let tab = |p: &std::path::PathBuf| SavedTab { path: p.clone(), view: ViewMode::Details, zoom: 0, locked: false };
        let active_of = |tabs: Vec<SavedTab>, active: usize| {
            let mut panels = Vec::new();
            // As `restore`, waiting long enough for the folders to answer:
            // `CHECK_WITHIN` may pass first on a machine under load.
            super::restore_with(&ctx, &SavedNode::Panel { tabs, active }, &mut panels, ANSWERED_WITHIN, super::fsutil::is_folder);
            let p = &panels[0];
            p.tabs[p.active].path.clone()
        };
        // a is gone: b, the active one, is still the active one.
        assert_eq!(active_of(vec![tab(&a), tab(&b), tab(&c)], 1), b);
        // The active one is gone: the next one takes its place.
        assert_eq!(active_of(vec![tab(&b), tab(&a), tab(&c)], 1), c);
        // ... or the last, when it was the last.
        assert_eq!(active_of(vec![tab(&b), tab(&c), tab(&a)], 2), c);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn a_folder_that_does_not_answer_does_not_hold_back_the_session() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let tab = |p: &str| SavedTab { path: std::path::PathBuf::from(p), view: ViewMode::Details, zoom: 0, locked: false };
        // Like a share that does not answer: told (gone) only once let go
        // of, after the session is restored.
        let (let_go, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let is_folder = move |p: &std::path::Path| match p.to_str() {
            Some(r"\\server\slow") => {
                let _ = held.lock().unwrap().recv_timeout(HELD_FOR);
                false
            }
            Some(r"C:\here") => true,
            _ => false,
        };
        let node = SavedNode::Split {
            vertical: true,
            ratio: 0.5,
            a: Box::new(SavedNode::Panel { tabs: vec![tab(r"\\server\slow"), tab(r"C:\gone")], active: 0 }),
            b: Box::new(SavedNode::Panel { tabs: vec![tab(r"C:\here"), tab(r"\\server\slow")], active: 1 }),
        };
        let mut panels = Vec::new();
        let started = std::time::Instant::now();
        super::restore_with(&ctx, &node, &mut panels, ANSWERED_WITHIN, is_folder);
        let took = started.elapsed();
        assert!(took < HELD_FOR, "waited {took:?} on the share");
        drop(let_go);
        let paths = |i: usize| panels[i].tabs.iter().map(|t| t.path.to_string_lossy().into_owned()).collect::<Vec<_>>();
        // Not told in time: kept. Told gone: left out.
        assert_eq!(paths(0), vec![r"\\server\slow"]);
        assert_eq!(paths(1), vec![r"C:\here", r"\\server\slow"]);
        assert_eq!(panels[1].active, 1);
    }

    #[test]
    fn checks_not_answered_in_time_are_left_untold() {
        let paths: Vec<std::path::PathBuf> = ["fast", "slow", "no"].iter().map(std::path::PathBuf::from).collect();
        // "slow" answers only once let go of, after the wait.
        let (let_go, held) = std::sync::mpsc::channel::<()>();
        let held = std::sync::Mutex::new(held);
        let started = std::time::Instant::now();
        let found = super::checked_within(&paths, ANSWERED_WITHIN, move |p: &std::path::Path| {
            if p.as_os_str() == "slow" {
                let _ = held.lock().unwrap().recv_timeout(HELD_FOR);
            }
            p.as_os_str() != "no"
        });
        let took = started.elapsed();
        drop(let_go);
        assert!(took < HELD_FOR, "back after {took:?}");
        assert_eq!(found, vec![Some(true), None, Some(false)]);
        // All answered: back as soon as they are, not at the end of the wait.
        let started = std::time::Instant::now();
        let found = super::checked_within(&paths, HELD_FOR, |p: &std::path::Path| p.as_os_str() != "no");
        assert!(started.elapsed() < HELD_FOR / 2, "back after {:?}", started.elapsed());
        assert_eq!(found, vec![Some(true), Some(true), Some(false)]);
    }
}
