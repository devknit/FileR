//! Bookmark operations: the tree, its changes from the sidebar and the
//! dialog, and bookmarking a folder.

use super::*;

impl App {
    pub fn is_bookmarked(&self, p: &Path) -> bool {
        crate::bookmarks::contains(self.bm_tree(), p)
    }

    /// The bookmarks with their folders.
    pub fn bm_tree(&self) -> &[crate::bookmarks::Bm] {
        self.state.bookmark_tree.as_deref().unwrap_or(&[])
    }

    pub fn bm_tree_mut(&mut self) -> &mut Vec<crate::bookmarks::Bm> {
        let flat = self.state.bookmarks.clone();
        self.state.bookmark_tree.get_or_insert_with(|| flat.into_iter().map(|p| crate::bookmarks::Bm::Path(crate::bookmarks::Link::new(p))).collect())
    }

    /// After the bookmarks changed: keeps the flat list in step and saves.
    pub fn bookmarks_changed(&mut self) {
        self.state.bookmarks = crate::bookmarks::flatten(self.bm_tree());
        self.save_state();
    }

    /// Asks before removing a bookmark or a bookmark folder.
    pub fn ask_remove_bookmark(&mut self, at: crate::bookmarks::BmPath) {
        if crate::bookmarks::get(self.bm_tree(), &at).is_some() {
            self.open_confirm(Confirm { paths: Vec::new(), permanent: false, bookmark: Some(at), not_trashed: None });
        }
    }

    pub fn bookmark_op(&mut self, op: BmOp) {
        use crate::bookmarks::{self, Bm};
        match op {
            BmOp::NewFolder(parent) => {
                let name = tr("bookmarks.new_folder");
                let node = Bm::Folder { name, items: Vec::new(), open: true };
                let tree = self.bm_tree_mut();
                let at = match parent.as_deref().and_then(|p| bookmarks::get_mut(tree, p)) {
                    Some(Bm::Folder { items, open, .. }) => {
                        *open = true;
                        items.push(node);
                        let mut at = parent.clone().unwrap_or_default();
                        at.push(items.len() - 1);
                        at
                    }
                    _ => {
                        tree.push(node);
                        vec![tree.len() - 1]
                    }
                };
                // Shown at once, to be named.
                self.collapsed.remove("bookmarks");
                self.sidebar_filter.clear();
                self.start_bm_rename(at, tr("bookmarks.new_folder"));
            }
            BmOp::Rename(at, name) => match bookmarks::get_mut(self.bm_tree_mut(), &at) {
                Some(Bm::Folder { name: n, .. }) => {
                    let name = name.trim();
                    if !name.is_empty() {
                        *n = name.to_string();
                    }
                }
                // Only the name shown: the folder or file keeps its own. An
                // empty name (or the item's own) shows its own again.
                Some(Bm::Path(l)) => l.set_name(&name),
                None => {}
            },
            BmOp::StartRename(at) => {
                let text = match bookmarks::get(self.bm_tree(), &at) {
                    Some(Bm::Folder { name, .. }) => Some(name.clone()),
                    Some(Bm::Path(l)) => Some(l.label()),
                    None => None,
                };
                if let Some(text) = text {
                    self.start_bm_rename(at, text);
                }
            }
            BmOp::Edit(at) => {
                if let Some(Bm::Path(l)) = bookmarks::get(self.bm_tree(), &at) {
                    let edit = BmEdit { name: l.name.clone(), path: l.path.display().to_string(), args: l.args.clone(), focus: true, refocus: false };
                    self.open_popup(Popup::BookmarkEdit { at, edit });
                }
                return;
            }
            BmOp::SetLink(at, link) => {
                if let Some(Bm::Path(l)) = bookmarks::get_mut(self.bm_tree_mut(), &at) {
                    *l = link;
                }
            }
            BmOp::Open(link, new_tab) => {
                // Asked only now, off the UI thread when on the network (a
                // share that is gone would stall the window, #474): a
                // folder is shown, anything else opened.
                let args = link.args;
                self.when_folder(
                    link.path,
                    move |s, p| {
                        if new_tab {
                            s.open_tab_in(s.active_panel, p);
                        } else {
                            s.tab_mut().navigate(p);
                        }
                    },
                    move |s, p| s.open_file_with(&p, &args),
                );
                return;
            }
            BmOp::Toggle(at) => {
                if let Some(Bm::Folder { open, .. }) = bookmarks::get_mut(self.bm_tree_mut(), &at) {
                    *open = !*open;
                }
            }
            BmOp::Remove(at) => {
                bookmarks::take(self.bm_tree_mut(), &at);
                self.forget_side_cursors();
            }
            BmOp::Unwrap(at) => {
                bookmarks::unwrap_folder(self.bm_tree_mut(), &at);
                self.forget_side_cursors();
            }
            BmOp::Move(from, to, place) => {
                bookmarks::move_node(self.bm_tree_mut(), &from, &to, place);
                self.forget_side_cursors();
            }
            BmOp::AddPaths(paths, to, place) => {
                let mut new: Vec<PathBuf> = Vec::new();
                for p in paths {
                    // One on the network is left out only once known gone
                    // (asked in the background): asking here could stall
                    // the window (#474).
                    let there = if fsutil::on_network(&p) { self.probe.may_exist(&p) } else { fsutil::exact(&p).exists() };
                    if there && !bookmarks::contains(self.bm_tree(), &p) && !new.contains(&p) {
                        new.push(p);
                    }
                }
                let nodes = new.into_iter().map(|p| Bm::Path(bookmarks::Link::new(p))).collect();
                bookmarks::insert(self.bm_tree_mut(), nodes, to.as_deref(), place);
            }
        }
        self.bookmarks_changed();
    }

    pub fn toggle_bookmark(&mut self, p: PathBuf) {
        if p.as_os_str().is_empty() {
            return;
        }
        if self.is_bookmarked(&p) {
            crate::bookmarks::remove_path(self.bm_tree_mut(), &p);
        } else {
            self.bm_tree_mut().push(crate::bookmarks::Bm::Path(crate::bookmarks::Link::new(p)));
        }
        self.bookmarks_changed();
    }
}
