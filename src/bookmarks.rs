//! Bookmarks in the sidebar: folders (containers, not real folders) that
//! can be nested, holding bookmarked paths.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Bm {
    Path(PathBuf),
    Folder { name: String, items: Vec<Bm>, open: bool },
}

/// Where a node is: indices from the top level down.
pub type BmPath = Vec<usize>;

/// Where a dragged node goes relative to the node it is dropped on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Before,
    After,
    /// Into a folder (at its end).
    Into,
}

pub fn contains(tree: &[Bm], p: &Path) -> bool {
    tree.iter().any(|b| match b {
        Bm::Path(x) => x == p,
        Bm::Folder { items, .. } => contains(items, p),
    })
}

/// Removes every bookmark of `p`.
pub fn remove_path(tree: &mut Vec<Bm>, p: &Path) {
    tree.retain(|b| !matches!(b, Bm::Path(x) if x == p));
    for b in tree.iter_mut() {
        if let Bm::Folder { items, .. } = b {
            remove_path(items, p);
        }
    }
}

/// Every bookmarked path, in order (for older settings and searching).
pub fn flatten(tree: &[Bm]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for b in tree {
        match b {
            Bm::Path(p) => out.push(p.clone()),
            Bm::Folder { items, .. } => out.extend(flatten(items)),
        }
    }
    out
}

pub fn get<'a>(tree: &'a [Bm], at: &[usize]) -> Option<&'a Bm> {
    let (first, rest) = at.split_first()?;
    let node = tree.get(*first)?;
    if rest.is_empty() {
        return Some(node);
    }
    match node {
        Bm::Folder { items, .. } => get(items, rest),
        Bm::Path(_) => None,
    }
}

pub fn get_mut<'a>(tree: &'a mut [Bm], at: &[usize]) -> Option<&'a mut Bm> {
    let (first, rest) = at.split_first()?;
    let node = tree.get_mut(*first)?;
    if rest.is_empty() {
        return Some(node);
    }
    match node {
        Bm::Folder { items, .. } => get_mut(items, rest),
        Bm::Path(_) => None,
    }
}

/// The list holding the node at `at` (the top level for a top-level node).
fn parent_list<'a>(tree: &'a mut Vec<Bm>, at: &[usize]) -> Option<&'a mut Vec<Bm>> {
    if at.len() <= 1 {
        return Some(tree);
    }
    match get_mut(tree, &at[..at.len() - 1])? {
        Bm::Folder { items, .. } => Some(items),
        Bm::Path(_) => None,
    }
}

pub fn take(tree: &mut Vec<Bm>, at: &[usize]) -> Option<Bm> {
    let i = *at.last()?;
    let list = parent_list(tree, at)?;
    (i < list.len()).then(|| list.remove(i))
}

/// Removes a folder; what it held takes its place.
pub fn unwrap_folder(tree: &mut Vec<Bm>, at: &[usize]) {
    let Some(i) = at.last().copied() else { return };
    let Some(list) = parent_list(tree, at) else { return };
    if let Some(Bm::Folder { items, .. }) = list.get(i).cloned() {
        list.splice(i..=i, items);
    }
}

/// Moves the node at `from` next to (or into) the node at `to`. A folder
/// cannot go into itself or a folder inside it.
pub fn move_node(tree: &mut Vec<Bm>, from: &[usize], to: &[usize], place: Place) -> bool {
    if from.is_empty() || to.is_empty() || to.starts_with(from) {
        return false;
    }
    if place == Place::Into && !matches!(get(tree, to), Some(Bm::Folder { .. })) {
        return false;
    }
    let Some(node) = take(tree, from) else { return false };
    // Taking the node shifts later siblings on the way to `to` up by one.
    let mut to = to.to_vec();
    let d = from.len() - 1;
    if to.len() > d && to[..d] == from[..d] && to[d] > from[d] {
        to[d] -= 1;
    }
    match place {
        Place::Into => {
            if let Some(Bm::Folder { items, open, .. }) = get_mut(tree, &to) {
                items.push(node);
                *open = true;
                return true;
            }
        }
        Place::Before | Place::After => {
            let i = *to.last().unwrap() + usize::from(place == Place::After);
            if let Some(list) = parent_list(tree, &to) {
                let i = i.min(list.len());
                list.insert(i, node);
                return true;
            }
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Bm {
        Bm::Path(PathBuf::from(s))
    }
    fn f(name: &str, items: Vec<Bm>) -> Bm {
        Bm::Folder { name: name.into(), items, open: true }
    }

    #[test]
    fn moving_into_folders_and_between_items() {
        let mut t = vec![p("a"), f("F", vec![p("b")]), p("c")];
        // c into F
        assert!(move_node(&mut t, &[2], &[1], Place::Into));
        assert_eq!(t, vec![p("a"), f("F", vec![p("b"), p("c")])]);
        // a after b (inside F): the folder moves up by one when a leaves
        assert!(move_node(&mut t, &[0], &[1, 0], Place::After));
        assert_eq!(t, vec![f("F", vec![p("b"), p("a"), p("c")])]);
        // c out, before F
        assert!(move_node(&mut t, &[0, 2], &[0], Place::Before));
        assert_eq!(t, vec![p("c"), f("F", vec![p("b"), p("a")])]);
    }

    #[test]
    fn a_folder_does_not_go_into_itself() {
        let mut t = vec![f("F", vec![f("G", vec![])])];
        assert!(!move_node(&mut t, &[0], &[0, 0], Place::Into));
        assert!(!move_node(&mut t, &[0], &[0], Place::Into));
        assert_eq!(t, vec![f("F", vec![f("G", vec![])])]);
    }

    #[test]
    fn removing_finds_nested_bookmarks_and_folders_unwrap() {
        let mut t = vec![p("a"), f("F", vec![p("b"), p("a")])];
        assert!(contains(&t, Path::new("b")));
        remove_path(&mut t, Path::new("a"));
        assert_eq!(t, vec![f("F", vec![p("b")])]);
        unwrap_folder(&mut t, &[0]);
        assert_eq!(t, vec![p("b")]);
        assert_eq!(flatten(&t), vec![PathBuf::from("b")]);
    }
}
