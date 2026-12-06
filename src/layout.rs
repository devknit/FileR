//! Binary split tree of panels.

use egui::{Pos2, Rect};

#[derive(Clone, Debug)]
pub enum Node {
    Leaf(u64),
    /// `vertical` = children stacked top/bottom; otherwise side by side.
    Split {
        vertical: bool,
        ratio: f32,
        a: Box<Node>,
        b: Box<Node>,
    },
}

impl Default for Node {
    fn default() -> Self {
        Node::Leaf(0)
    }
}

/// A draggable divider between two subtrees.
pub struct Splitter {
    pub path: Vec<bool>,
    pub rect: Rect,
    pub vertical: bool,
    pub parent: Rect,
}

pub const GAP: f32 = 1.0;

impl Node {
    pub fn leaves(&self, out: &mut Vec<u64>) {
        match self {
            Node::Leaf(id) => out.push(*id),
            Node::Split { a, b, .. } => {
                a.leaves(out);
                b.leaves(out);
            }
        }
    }

    pub fn layout(&self, rect: Rect, path: &mut Vec<bool>, panels: &mut Vec<(u64, Rect)>, splitters: &mut Vec<Splitter>) {
        match self {
            Node::Leaf(id) => panels.push((*id, rect)),
            Node::Split { vertical, ratio, a, b } => {
                let (ra, rb, div) = if *vertical {
                    let y = rect.top() + (rect.height() * ratio).round();
                    (
                        Rect::from_min_max(rect.min, Pos2::new(rect.right(), y - GAP)),
                        Rect::from_min_max(Pos2::new(rect.left(), y), rect.max),
                        Rect::from_min_max(Pos2::new(rect.left(), y - 3.0), Pos2::new(rect.right(), y + 2.0)),
                    )
                } else {
                    let x = rect.left() + (rect.width() * ratio).round();
                    (
                        Rect::from_min_max(rect.min, Pos2::new(x - GAP, rect.bottom())),
                        Rect::from_min_max(Pos2::new(x, rect.top()), rect.max),
                        Rect::from_min_max(Pos2::new(x - 3.0, rect.top()), Pos2::new(x + 2.0, rect.bottom())),
                    )
                };
                splitters.push(Splitter {
                    path: path.clone(),
                    rect: div,
                    vertical: *vertical,
                    parent: rect,
                });
                path.push(false);
                a.layout(ra, path, panels, splitters);
                path.pop();
                path.push(true);
                b.layout(rb, path, panels, splitters);
                path.pop();
            }
        }
    }

    pub fn ratio_mut(&mut self, path: &[bool]) -> Option<&mut f32> {
        match self {
            Node::Leaf(_) => None,
            Node::Split { ratio, a, b, .. } => match path.split_first() {
                None => Some(ratio),
                Some((false, rest)) => a.ratio_mut(rest),
                Some((true, rest)) => b.ratio_mut(rest),
            },
        }
    }

    /// Replaces leaf `id` by a split containing it and `new_id`.
    pub fn split(&mut self, id: u64, new_id: u64, vertical: bool) -> bool {
        self.split_side(id, new_id, vertical, false)
    }

    /// Like `split`; `new_first` puts the new leaf left of / above `id`.
    pub fn split_side(&mut self, id: u64, new_id: u64, vertical: bool, new_first: bool) -> bool {
        match self {
            Node::Leaf(l) if *l == id => {
                let (a, b) = if new_first { (new_id, id) } else { (id, new_id) };
                *self = Node::Split {
                    vertical,
                    ratio: 0.5,
                    a: Box::new(Node::Leaf(a)),
                    b: Box::new(Node::Leaf(b)),
                };
                true
            }
            Node::Leaf(_) => false,
            Node::Split { a, b, .. } => {
                a.split_side(id, new_id, vertical, new_first) || b.split_side(id, new_id, vertical, new_first)
            }
        }
    }

    /// Puts `new_id` along a side of the whole tree.
    pub fn wrap(&mut self, new_id: u64, vertical: bool, new_first: bool) {
        let old = std::mem::replace(self, Node::Leaf(new_id));
        let (a, b) = if new_first { (Node::Leaf(new_id), old) } else { (old, Node::Leaf(new_id)) };
        *self = Node::Split {
            vertical,
            ratio: 0.5,
            a: Box::new(a),
            b: Box::new(b),
        };
    }

    /// How the split directly holding leaf `id` is laid out (`Some(true)`
    /// = stacked); None for the root leaf.
    pub fn parent_vertical(&self, id: u64) -> Option<bool> {
        match self {
            Node::Leaf(_) => None,
            Node::Split { vertical, a, b, .. } => {
                if matches!(**a, Node::Leaf(l) if l == id) || matches!(**b, Node::Leaf(l) if l == id) {
                    Some(*vertical)
                } else {
                    a.parent_vertical(id).or_else(|| b.parent_vertical(id))
                }
            }
        }
    }

    /// Removes leaf `id`; its sibling takes the parent's place. Returns false
    /// when `id` is the only leaf.
    /// Panel `from` is panel `to` now.
    pub fn rename(&mut self, from: u64, to: u64) {
        match self {
            Node::Leaf(id) => {
                if *id == from {
                    *id = to;
                }
            }
            Node::Split { a, b, .. } => {
                a.rename(from, to);
                b.rename(from, to);
            }
        }
    }

    pub fn remove(&mut self, id: u64) -> bool {
        let Node::Split { a, b, .. } = self else {
            return false;
        };
        if matches!(**a, Node::Leaf(l) if l == id) {
            *self = (**b).clone();
            return true;
        }
        if matches!(**b, Node::Leaf(l) if l == id) {
            *self = (**a).clone();
            return true;
        }
        a.remove(id) || b.remove(id)
    }
}

/// Picks the panel adjacent to `from` in a direction (dx, dy ∈ {-1, 0, 1}):
/// the closest one along that axis, then the one overlapping most, then the
/// top-most / left-most.
pub fn neighbor(panels: &[(u64, Rect)], from: u64, dx: i32, dy: i32) -> Option<u64> {
    let r = panels.iter().find(|(id, _)| *id == from)?.1;
    let horizontal = dx != 0;
    panels
        .iter()
        .filter(|(id, _)| *id != from)
        .filter_map(|(id, o)| {
            let (gap, overlap) = if horizontal {
                let gap = if dx > 0 { o.left() - r.right() } else { r.left() - o.right() };
                (gap, o.bottom().min(r.bottom()) - o.top().max(r.top()))
            } else {
                let gap = if dy > 0 { o.top() - r.bottom() } else { r.top() - o.bottom() };
                (gap, o.right().min(r.right()) - o.left().max(r.left()))
            };
            (gap >= -2.0 && overlap > 0.0).then_some((*id, gap, (overlap / 8.0).round(), if horizontal { o.top() } else { o.left() }))
        })
        .min_by(|a, b| {
            a.1.partial_cmp(&b.1)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(b.2.partial_cmp(&a.2).unwrap_or(std::cmp::Ordering::Equal))
                .then(a.3.partial_cmp(&b.3).unwrap_or(std::cmp::Ordering::Equal))
        })
        .map(|(id, ..)| id)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_and_remove() {
        let mut n = Node::Leaf(1);
        assert!(n.split(1, 2, false));
        assert!(n.split(2, 3, true));
        let mut ids = Vec::new();
        n.leaves(&mut ids);
        assert_eq!(ids, vec![1, 2, 3]);
        assert!(n.remove(2));
        ids.clear();
        n.leaves(&mut ids);
        assert_eq!(ids, vec![1, 3]);
        assert!(n.remove(1));
        assert!(matches!(n, Node::Leaf(3)));
        assert!(!n.remove(3));
    }

    #[test]
    fn layout_and_neighbors() {
        let mut n = Node::Leaf(1);
        n.split(1, 2, false);
        n.split(2, 3, true);
        let mut panels = Vec::new();
        let mut splitters = Vec::new();
        n.layout(Rect::from_min_max(Pos2::ZERO, Pos2::new(200.0, 100.0)), &mut Vec::new(), &mut panels, &mut splitters);
        assert_eq!(panels.len(), 3);
        assert_eq!(splitters.len(), 2);
        assert_eq!(neighbor(&panels, 1, 1, 0), Some(2));
        assert_eq!(neighbor(&panels, 2, 0, 1), Some(3));
        assert_eq!(neighbor(&panels, 3, 0, -1), Some(2));
        assert_eq!(neighbor(&panels, 3, -1, 0), Some(1));
        *n.ratio_mut(&[]).unwrap() = 0.25;
    }
}
