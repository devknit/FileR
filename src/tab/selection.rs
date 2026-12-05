//! What is chosen in a tab: the items, the cursor and the anchor, by path.

use super::Row;
use std::collections::HashSet;
use std::path::{Path, PathBuf};

/// The items chosen, the cursor (the outlined item) and the anchor (where
/// Shift chooses from), all by path: they stay with their items when the
/// rows are built again. The rows of the cursor and the anchor are found
/// once then (see `Tab::take_built`), not each time they are asked for.
#[derive(Default)]
pub struct Selection {
    pub set: HashSet<PathBuf>,
    cursor: Option<Spot>,
    anchor: Option<Spot>,
}

/// An item and its row among the rows shown.
struct Spot {
    path: PathBuf,
    row: usize,
}

impl Spot {
    fn at(rows: &[Row], i: Option<usize>) -> Option<Spot> {
        let i = i?;
        rows.get(i).map(|r| Spot { path: r.e.path.clone(), row: i })
    }
}

impl Selection {
    pub fn cursor_row(&self) -> Option<usize> {
        self.cursor.as_ref().map(|s| s.row)
    }

    pub fn anchor_row(&self) -> Option<usize> {
        self.anchor.as_ref().map(|s| s.row)
    }

    pub fn cursor_path(&self) -> Option<&Path> {
        self.cursor.as_ref().map(|s| s.path.as_path())
    }

    pub fn anchor_path(&self) -> Option<&Path> {
        self.anchor.as_ref().map(|s| s.path.as_path())
    }

    /// Puts the cursor on row `i` of `rows` (nowhere without one).
    pub fn set_cursor(&mut self, rows: &[Row], i: Option<usize>) {
        self.cursor = Spot::at(rows, i);
    }

    /// Makes row `i` of `rows` where Shift chooses from (nowhere without
    /// one).
    pub fn set_anchor(&mut self, rows: &[Row], i: Option<usize>) {
        self.anchor = Spot::at(rows, i);
    }

    /// Chooses the rows from `a` to `b` alone.
    pub fn select_range(&mut self, rows: &[Row], a: usize, b: usize) {
        let (lo, hi) = (a.min(b), a.max(b).min(rows.len().saturating_sub(1)));
        self.set = rows[lo..=hi].iter().map(|r| r.e.path.clone()).collect();
    }

    /// Lets go of the items not among `rows` (filtered out, folded away in
    /// the tree, or hidden): what is chosen is what is seen, as the
    /// commands work on the rows chosen.
    pub fn keep_shown(&mut self, rows: &[Row]) {
        if self.set.is_empty() || rows.iter().filter(|r| self.set.contains(&r.e.path)).count() == self.set.len() {
            return;
        }
        let shown: HashSet<&Path> = rows.iter().map(|r| r.e.path.as_path()).collect();
        self.set.retain(|p| shown.contains(p.as_path()));
    }

    /// Nothing chosen, and neither cursor nor anchor (another folder).
    pub fn reset(&mut self) {
        *self = Selection::default();
    }
}
