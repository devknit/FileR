//! Saving the options and the state: what this FileR changed goes over the
//! files, keeping what another FileR saved meanwhile; and the session (the
//! panels and their tabs) to and from what is saved of it.

use crate::app::Panel;
use crate::fsutil;
use crate::layout::Node;
use crate::settings::{Options, SavedNode, SavedTab, State, ViewMode};
use crate::tab::Tab;
use egui::Context;
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// Options changed are saved as they are made, not more often than this.
const OPTIONS_EVERY: Duration = Duration::from_millis(300);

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

/// The panels of a saved session, added to `panels`; its tree.
pub fn restore(ctx: &Context, node: &SavedNode, panels: &mut Vec<Panel>) -> Node {
    match node {
        SavedNode::Panel { tabs, active } => {
            let tabs: Vec<Tab> = tabs
                .iter()
                .filter(|t| fsutil::is_this_pc(&t.path) || t.path.is_dir())
                .map(|t| {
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
            p.active = (*active).min(p.tabs.len() - 1);
            let id = p.id;
            panels.push(p);
            Node::Leaf(id)
        }
        SavedNode::Split { vertical, ratio, a, b } => Node::Split {
            vertical: *vertical,
            ratio: ratio.clamp(0.1, 0.9),
            a: Box::new(restore(ctx, a, panels)),
            b: Box::new(restore(ctx, b, panels)),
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
    use crate::settings::{Options, State};

    #[test]
    fn changed_options_are_due_a_moment_after_the_last_save() {
        let mut opts = Options::default();
        let persist = Persist::new(&opts, &State::default());
        assert!(!persist.options_due(&opts), "nothing changed");
        opts.font_size += 1.0;
        std::thread::sleep(OPTIONS_EVERY);
        assert!(persist.options_due(&opts));
    }
}
