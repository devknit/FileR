//! Bookmarks in the sidebar: folders (containers, not real folders) that
//! can be nested, holding bookmarked folders and files.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Bm {
    Path(Link),
    Folder { name: String, items: Vec<Bm>, open: bool },
}

/// A bookmarked folder or file. Saved as the bare path while it has no
/// name or arguments of its own (as older versions saved every bookmark).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(from = "LinkRepr", into = "LinkRepr")]
pub struct Link {
    pub path: PathBuf,
    /// Shown instead of the folder's or file's name (empty: its name). The
    /// folder or file itself keeps its name.
    pub name: String,
    /// Command-line arguments a file is opened with.
    pub args: String,
}

impl Link {
    pub fn new(path: PathBuf) -> Self {
        Self { path, name: String::new(), args: String::new() }
    }

    /// Sets the name shown; empty (or the item's own name) shows its own.
    pub fn set_name(&mut self, name: &str) {
        let name = name.trim();
        self.name = if name == crate::fsutil::display_name(&self.path) { String::new() } else { name.to_string() };
    }

    /// What the sidebar shows.
    pub fn label(&self) -> String {
        if self.name.trim().is_empty() {
            crate::fsutil::display_name(&self.path)
        } else {
            self.name.clone()
        }
    }
}

#[derive(Serialize, Deserialize)]
#[serde(untagged)]
enum LinkRepr {
    Plain(PathBuf),
    Full {
        path: PathBuf,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        name: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        args: String,
    },
}

impl From<LinkRepr> for Link {
    fn from(r: LinkRepr) -> Self {
        match r {
            LinkRepr::Plain(path) => Link::new(path),
            LinkRepr::Full { path, name, args } => Link { path, name, args },
        }
    }
}

impl From<Link> for LinkRepr {
    fn from(l: Link) -> Self {
        if l.name.is_empty() && l.args.is_empty() {
            LinkRepr::Plain(l.path)
        } else {
            LinkRepr::Full { path: l.path, name: l.name, args: l.args }
        }
    }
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
        Bm::Path(x) => x.path == p,
        Bm::Folder { items, .. } => contains(items, p),
    })
}

/// Removes every bookmark of `p`.
pub fn remove_path(tree: &mut Vec<Bm>, p: &Path) {
    tree.retain(|b| !matches!(b, Bm::Path(x) if x.path == p));
    for b in tree.iter_mut() {
        if let Bm::Folder { items, .. } = b {
            remove_path(items, p);
        }
    }
}

/// Every bookmark (not the folders holding them), in order.
pub fn links(tree: &[Bm]) -> Vec<Link> {
    let mut out = Vec::new();
    for b in tree {
        match b {
            Bm::Path(l) => out.push(l.clone()),
            Bm::Folder { items, .. } => out.extend(links(items)),
        }
    }
    out
}

/// Every bookmarked path, in order (for older settings and searching).
pub fn flatten(tree: &[Bm]) -> Vec<PathBuf> {
    let mut out = Vec::new();
    for b in tree {
        match b {
            Bm::Path(l) => out.push(l.path.clone()),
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

/// Adds `nodes` in their order next to (or into) the node at `to`, or at
/// the end without `to` or when `to` is not there.
pub fn insert(tree: &mut Vec<Bm>, nodes: Vec<Bm>, to: Option<&[usize]>, place: Place) {
    if let Some(to) = to.filter(|to| !to.is_empty()) {
        match place {
            Place::Into => {
                if let Some(Bm::Folder { items, open, .. }) = get_mut(tree, to) {
                    items.extend(nodes);
                    *open = true;
                    return;
                }
            }
            Place::Before | Place::After => {
                let i = *to.last().unwrap() + usize::from(place == Place::After);
                if let Some(list) = parent_list(tree, to) {
                    let i = i.min(list.len());
                    list.splice(i..i, nodes);
                    return;
                }
            }
        }
    }
    tree.extend(nodes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn p(s: &str) -> Bm {
        Bm::Path(Link::new(PathBuf::from(s)))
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
    fn several_added_at_once_keep_their_order() {
        let new = || vec![p("x"), p("y"), p("z")];
        let base = || vec![p("a"), f("F", vec![p("b")]), p("c")];
        let mut t = base();
        insert(&mut t, new(), None, Place::After);
        assert_eq!(t, vec![p("a"), f("F", vec![p("b")]), p("c"), p("x"), p("y"), p("z")]);
        let mut t = base();
        insert(&mut t, new(), Some(&[1]), Place::Into);
        assert_eq!(t, vec![p("a"), f("F", vec![p("b"), p("x"), p("y"), p("z")]), p("c")]);
        let mut t = base();
        insert(&mut t, new(), Some(&[1, 0]), Place::Before);
        assert_eq!(t, vec![p("a"), f("F", vec![p("x"), p("y"), p("z"), p("b")]), p("c")]);
        let mut t = base();
        insert(&mut t, new(), Some(&[0]), Place::After);
        assert_eq!(t, vec![p("a"), p("x"), p("y"), p("z"), f("F", vec![p("b")]), p("c")]);
        // Into something that is not a folder, or a folder that is gone: at the end.
        let mut t = base();
        insert(&mut t, new(), Some(&[0]), Place::Into);
        assert_eq!(t, vec![p("a"), f("F", vec![p("b")]), p("c"), p("x"), p("y"), p("z")]);
        let mut t = base();
        insert(&mut t, new(), Some(&[5, 0]), Place::Before);
        assert_eq!(t, vec![p("a"), f("F", vec![p("b")]), p("c"), p("x"), p("y"), p("z")]);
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

    #[test]
    fn bookmarks_saved_as_bare_paths_still_load_and_names_and_arguments_are_kept() {
        // As older versions saved them.
        let old: Vec<Bm> = serde_json::from_str(r#"[{"Path":"C:\\a"},{"Folder":{"name":"F","items":[{"Path":"C:\\b"}],"open":true}}]"#).unwrap();
        assert_eq!(old, vec![p(r"C:\a"), f("F", vec![p(r"C:\b")])]);
        // Without a name or arguments, saved the same way as before.
        assert_eq!(serde_json::to_string(&p("C:/a")).unwrap(), r#"{"Path":"C:/a"}"#);
        let named = Bm::Path(Link { path: PathBuf::from("C:/x.exe"), name: "X".into(), args: "-v".into() });
        let json = serde_json::to_string(&named).unwrap();
        assert_eq!(serde_json::from_str::<Bm>(&json).unwrap(), named);
        let Bm::Path(l) = &named else { unreachable!() };
        assert_eq!(l.label(), "X");
        assert_eq!(Link::new(PathBuf::from("C:/dir/y.txt")).label(), "y.txt");
    }
}
