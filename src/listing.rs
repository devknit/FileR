//! Builds the rows of a listing (filter, sort, tree) on a thread of its own.
//! With its subfolders a drive has millions of items: building their rows
//! takes long, and the window must not wait for it. The items are kept
//! sorted between builds, so a change of the filter only goes through them.

use crate::fsutil::{self, Entry};
use crate::tab::{Counts, FolderOrder, Query, Row, SortKey};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Items found together (the folder's, or a batch of the walk).
pub type Chunk = Arc<Vec<Arc<Entry>>>;

/// How items are ordered.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Order {
    pub key: SortKey,
    pub ascending: bool,
    pub folders: FolderOrder,
}

impl Order {
    /// `lx` and `ly` rank the kinds' names (for sorting by type).
    fn cmp(&self, x: &Entry, y: &Entry, lx: u32, ly: u32) -> Ordering {
        let group = match self.folders {
            FolderOrder::FoldersFirst => y.is_dir.cmp(&x.is_dir),
            FolderOrder::FilesFirst => x.is_dir.cmp(&y.is_dir),
            FolderOrder::Mixed => Ordering::Equal,
        };
        group.then_with(|| {
            let o = match self.key {
                SortKey::Name | SortKey::Folders | SortKey::Files => fsutil::natural_cmp(&x.name, &y.name),
                // By the kind's name (as shown), then the extension.
                SortKey::Type => lx.cmp(&ly).then_with(|| x.ext.cmp(&y.ext)),
                SortKey::Modified => x.modified.cmp(&y.modified),
                SortKey::Size => x.size.cmp(&y.size),
                SortKey::Created => x.created.cmp(&y.created),
                SortKey::Accessed => x.accessed.cmp(&y.accessed),
            };
            let o = if self.ascending { o } else { o.reverse() };
            o.then_with(|| fsutil::natural_cmp(&x.name, &y.name))
        })
    }

    /// Sorts `items` (stable: equal items keep their order); `None` when
    /// `stale` says the order is no longer wanted, as sorting millions of
    /// items takes seconds.
    pub fn sort(&self, items: Vec<Arc<Entry>>, stale: &dyn Fn() -> bool) -> Option<Vec<Arc<Entry>>> {
        if self.key != SortKey::Type {
            return sort_stoppable(items, &|x: &Arc<Entry>, y: &Arc<Entry>| self.cmp(x, y, 0, 0), stale);
        }
        // The kinds' names are looked up once for each kind, and ranked.
        let mut labels: HashMap<(Option<&str>, bool, &str, bool), String> = HashMap::new();
        for e in &items {
            labels.entry((e.kind.as_deref(), e.drive.is_some(), e.ext.as_str(), e.is_dir)).or_insert_with(|| fsutil::type_label(e));
        }
        let mut names: Vec<&String> = labels.values().collect();
        names.sort_by(|a, b| fsutil::natural_cmp(a, b));
        names.dedup();
        let rank: HashMap<&str, u32> = names.iter().enumerate().map(|(i0, n)| (n.as_str(), i0 as u32)).collect();
        let ranked: Vec<(u32, &Arc<Entry>)> = items
            .iter()
            .map(|e| (rank[labels[&(e.kind.as_deref(), e.drive.is_some(), e.ext.as_str(), e.is_dir)].as_str()], e))
            .collect();
        let ranked = sort_stoppable(ranked, &|(lx, x): &(u32, &Arc<Entry>), (ly, y): &(u32, &Arc<Entry>)| self.cmp(x, y, *lx, *ly), stale)?;
        Some(ranked.into_iter().map(|(_, e)| e.clone()).collect())
    }

    /// Merges two sorted lists (`a` first among equal items); `None` when
    /// `stale` says the order is no longer wanted.
    fn merge(&self, a: Vec<Arc<Entry>>, b: Vec<Arc<Entry>>, stale: &dyn Fn() -> bool) -> Option<Vec<Arc<Entry>>> {
        merge_by(a, b, &|x: &Arc<Entry>, y: &Arc<Entry>| self.cmp(x, y, 0, 0), stale)
    }
}

/// Items sorted at a time by `sort_stoppable`.
const RUN: usize = 1 << 16;

/// A stable sort that can be given up (`None`) when `stale` says so: runs of
/// `RUN` items are sorted, then merged in pairs, and `stale` is asked in
/// between. The comparison itself must not change midway: Rust's sorts may
/// panic when it is not a total order.
fn sort_stoppable<T>(items: Vec<T>, cmp: &dyn Fn(&T, &T) -> Ordering, stale: &dyn Fn() -> bool) -> Option<Vec<T>> {
    let mut runs: Vec<Vec<T>> = Vec::new();
    let mut rest = items.into_iter();
    loop {
        let mut run: Vec<T> = rest.by_ref().take(RUN).collect();
        if run.is_empty() {
            break;
        }
        if stale() {
            return None;
        }
        run.sort_by(|x, y| cmp(x, y));
        runs.push(run);
    }
    while runs.len() > 1 {
        let mut merged = Vec::with_capacity(runs.len() / 2 + 1);
        let mut pairs = runs.into_iter();
        while let Some(a) = pairs.next() {
            match pairs.next() {
                Some(b) => merged.push(merge_by(a, b, cmp, stale)?),
                None => merged.push(a),
            }
        }
        runs = merged;
    }
    Some(runs.pop().unwrap_or_default())
}

/// Merges two sorted lists, `a` first among equal items.
fn merge_by<T>(a: Vec<T>, b: Vec<T>, cmp: &dyn Fn(&T, &T) -> Ordering, stale: &dyn Fn() -> bool) -> Option<Vec<T>> {
    let mut out = Vec::with_capacity(a.len() + b.len());
    let mut b = b.into_iter().peekable();
    for (i0, x) in a.into_iter().enumerate() {
        if i0 % RUN == 0 && stale() {
            return None;
        }
        while let Some(y) = b.next_if(|y| cmp(&x, y) == Ordering::Greater) {
            out.push(y);
        }
        out.push(x);
    }
    out.extend(b);
    Some(out)
}

/// Which items are shown (before the filter).
#[derive(Clone, Default)]
pub struct Show {
    pub hidden: bool,
    pub system: bool,
    pub hidden_types: HashSet<String>,
    pub hide_dirs: bool,
    pub hide_files: bool,
}

impl Show {
    pub fn visible(&self, e: &Entry) -> bool {
        (self.hidden || !e.hidden)
            && (self.system || !(e.system && e.hidden))
            && (e.is_dir || !self.hidden_types.contains(&e.ext))
            && !(e.is_dir && self.hide_dirs)
            && !(!e.is_dir && self.hide_files)
    }
}

/// The expanded folders of the tree view.
pub struct Tree {
    pub expanded: HashSet<PathBuf>,
    pub children: HashMap<PathBuf, Vec<Arc<Entry>>>,
}

pub struct Request {
    pub gen: u64,
    /// Changes when the items are replaced (not when the walk adds some).
    pub data_gen: u64,
    pub chunks: Vec<Chunk>,
    /// The filter (lower case).
    pub query: String,
    pub order: Order,
    pub show: Show,
    pub tree: Option<Tree>,
    /// Paths whose rows are looked for.
    pub find: Vec<Option<PathBuf>>,
}

pub struct Built {
    pub gen: u64,
    pub rows: Vec<Row>,
    pub counts: Counts,
    /// The rows of `Request::find`.
    pub found: Vec<Option<usize>>,
}

/// The items kept sorted between builds.
#[derive(Default)]
pub struct Builder {
    data_gen: u64,
    order: Option<Order>,
    used: usize,
    sorted: Vec<Arc<Entry>>,
}

impl Builder {
    /// Builds the rows; `None` when `stale` says they are no longer wanted.
    pub fn build(&mut self, req: &Request, stale: &dyn Fn() -> bool) -> Option<Built> {
        let same = self.data_gen == req.data_gen && self.order == Some(req.order) && self.used <= req.chunks.len();
        if !same || self.used < req.chunks.len() {
            // Taken as unsorted until sorted again.
            self.order = None;
            let sorted = if !same {
                let all: Vec<Arc<Entry>> = req.chunks.iter().flat_map(|c| c.iter().cloned()).collect();
                req.order.sort(all, stale)?
            } else {
                let more: Vec<Arc<Entry>> = req.chunks[self.used..].iter().flat_map(|c| c.iter().cloned()).collect();
                if req.order.key == SortKey::Type {
                    let mut all = std::mem::take(&mut self.sorted);
                    all.extend(more);
                    req.order.sort(all, stale)?
                } else {
                    let more = req.order.sort(more, stale)?;
                    req.order.merge(std::mem::take(&mut self.sorted), more, stale)?
                }
            };
            self.sorted = sorted;
            self.data_gen = req.data_gen;
            self.order = Some(req.order);
            self.used = req.chunks.len();
        }
        if stale() {
            return None;
        }
        // Totals count everything in the folder (hidden items included);
        // the shown counts are what the listing actually displays.
        let dirs_total = self.sorted.iter().filter(|e| e.is_dir).count();
        let query = Query::new(&req.query);
        let mut rows = Vec::new();
        let mut counts = Counts::default();
        let mut cx = Cx { req, query: &query, rows: &mut rows };
        for (i0, e) in self.sorted.iter().enumerate() {
            if i0 % 4096 == 0 && stale() {
                return None;
            }
            if req.show.visible(e) {
                cx.push(e, 0, &mut counts);
            }
        }
        counts.dirs_total = dirs_total;
        counts.files_total = self.sorted.len() - dirs_total;
        let mut found = vec![None; req.find.len()];
        if req.find.iter().any(Option::is_some) {
            for (i0, r) in rows.iter().enumerate() {
                for (f, p) in found.iter_mut().zip(&req.find) {
                    if f.is_none() && p.as_ref() == Some(&r.e.path) {
                        *f = Some(i0);
                    }
                }
            }
        }
        Some(Built { gen: req.gen, rows, counts, found })
    }
}

struct Cx<'a> {
    req: &'a Request,
    query: &'a Query,
    rows: &'a mut Vec<Row>,
}

impl Cx<'_> {
    fn expanded(&self, e: &Entry) -> Option<&[Arc<Entry>]> {
        let t = self.req.tree.as_ref()?;
        (e.is_dir && t.expanded.contains(&e.path)).then(|| t.children.get(&e.path).map_or(&[][..], |k| k.as_slice()))
    }

    /// Adds the row of `e` (a shown item) and of its children when it is an
    /// expanded tree folder.
    fn push(&mut self, e: &Arc<Entry>, depth: u16, counts: &mut Counts) {
        let kids = self.expanded(e).map(|k| {
            let shown: Vec<Arc<Entry>> = k.iter().filter(|c| self.req.show.visible(c)).cloned().collect();
            self.req.order.sort(shown, &|| false).unwrap_or_default()
        });
        let Some(hl) = self.query.matches(&e.name) else {
            // Keep expanded folders whose children match.
            if let Some(kids) = kids {
                let before = self.rows.len();
                self.rows.push(Row { e: e.clone(), depth, hl: Vec::new() });
                // The folder is not counted; its children that match are.
                for k in &kids {
                    self.push(k, depth + 1, counts);
                }
                if self.rows.len() == before + 1 {
                    self.rows.pop();
                }
            }
            return;
        };
        if e.is_dir {
            counts.dirs += 1;
        } else {
            counts.files += 1;
        }
        self.rows.push(Row { e: e.clone(), depth, hl });
        for k in kids.iter().flatten() {
            self.push(k, depth + 1, counts);
        }
    }
}

/// A thread building the rows of one tab.
pub struct Worker {
    tx: Sender<Request>,
    rx: Receiver<Built>,
    latest: Arc<AtomicU64>,
}

impl Worker {
    pub fn new(ctx: egui::Context) -> Self {
        let (tx, requests) = channel::<Request>();
        let (done, rx) = channel::<Built>();
        let latest = Arc::new(AtomicU64::new(0));
        let newest = latest.clone();
        std::thread::spawn(move || {
            let mut builder = Builder::default();
            while let Ok(mut req) = requests.recv() {
                // Only the last request counts.
                while let Ok(r) = requests.try_recv() {
                    req = r;
                }
                let stale = || newest.load(AtomicOrdering::Relaxed) != req.gen;
                if let Some(b) = builder.build(&req, &stale) {
                    if done.send(b).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
        Worker { tx, rx, latest }
    }

    pub fn send(&self, req: Request) {
        self.latest.store(req.gen, AtomicOrdering::Relaxed);
        let _ = self.tx.send(req);
    }

    /// The newest rows built, if any; waits up to `wait` for those of
    /// `gen`.
    pub fn take(&self, gen: u64, wait: Duration) -> Option<Built> {
        let mut last = None;
        while let Ok(b) = self.rx.try_recv() {
            last = Some(b);
        }
        let until = Instant::now() + wait;
        while last.as_ref().is_none_or(|b: &Built| b.gen < gen) {
            match self.rx.recv_timeout(until.saturating_duration_since(Instant::now())) {
                Ok(b) => last = Some(b),
                Err(RecvTimeoutError::Timeout | RecvTimeoutError::Disconnected) => break,
            }
        }
        last
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, is_dir: bool, size: u64) -> Arc<Entry> {
        let mut e = Entry::share(PathBuf::from(path));
        e.name = path.rsplit('/').next().unwrap().to_string();
        e.is_dir = is_dir;
        e.size = size;
        e.ext = if is_dir { String::new() } else { e.name.rsplit_once('.').map(|(_, x)| x.to_lowercase()).unwrap_or_default() };
        Arc::new(e)
    }

    fn chunks() -> Vec<Chunk> {
        let names = ["file10.txt", "File2.txt", "a", "b.png", "file1.txt", "sub", "B.PNG", "x7.md", "x007.md", "readme.md"];
        (0..4)
            .map(|c| Arc::new(names.iter().enumerate().map(|(i0, n)| entry(&format!("C:/d{c}/{n}"), n.find('.').is_none(), (i0 * 7 % 5) as u64)).collect()))
            .collect()
    }

    fn request(gen: u64, chunks: Vec<Chunk>, query: &str, order: Order) -> Request {
        Request { gen, data_gen: 1, chunks, query: query.to_string(), order, show: Show::default(), tree: None, find: vec![Some(PathBuf::from("C:/d2/readme.md"))] }
    }

    fn paths(b: &Built) -> Vec<PathBuf> {
        b.rows.iter().map(|r| r.e.path.clone()).collect()
    }

    #[test]
    fn items_found_later_are_merged_in_order() {
        for key in [SortKey::Name, SortKey::Size, SortKey::Type] {
            for folders in [FolderOrder::FoldersFirst, FolderOrder::Mixed] {
                for ascending in [true, false] {
                    let order = Order { key, ascending, folders };
                    let all = chunks();
                    let whole = Builder::default().build(&request(1, all.clone(), "", order), &|| false).unwrap();
                    let mut b = Builder::default();
                    b.build(&request(1, all[..1].to_vec(), "", order), &|| false).unwrap();
                    b.build(&request(2, all[..3].to_vec(), "", order), &|| false).unwrap();
                    let step = b.build(&request(3, all.clone(), "", order), &|| false).unwrap();
                    assert_eq!(paths(&step), paths(&whole), "{order:?}");
                    assert_eq!(whole.rows.len(), 40);
                    assert_eq!(whole.found, vec![whole.rows.iter().position(|r| r.e.path == std::path::Path::new("C:/d2/readme.md"))]);
                }
            }
        }
        let order = Order { key: SortKey::Name, ascending: true, folders: FolderOrder::FoldersFirst };
        let names: Vec<String> = Builder::default().build(&request(1, chunks()[..1].to_vec(), "", order), &|| false).unwrap().rows.iter().map(|r| r.e.name.clone()).collect();
        assert_eq!(names, ["a", "sub", "B.PNG", "b.png", "file1.txt", "File2.txt", "file10.txt", "readme.md", "x007.md", "x7.md"]);
    }

    #[test]
    fn the_stoppable_sort_is_stable_and_gives_up_without_panicking() {
        let mut seed = 7u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 33
        };
        for len in [0, 1, 5, RUN - 1, RUN, RUN * 3 + 17] {
            let items: Vec<(u64, usize)> = (0..len).map(|i0| (next() % 1000, i0)).collect();
            let by_key = |x: &(u64, usize), y: &(u64, usize)| x.0.cmp(&y.0);
            let mut expected = items.clone();
            expected.sort_by(by_key);
            assert_eq!(sort_stoppable(items.clone(), &by_key, &|| false), Some(expected), "{len}");
            for after in [1, 2, 3, 5, 8] {
                let asked = std::cell::Cell::new(0);
                let stale = || {
                    asked.set(asked.get() + 1);
                    asked.get() >= after
                };
                let r = sort_stoppable(items.clone(), &by_key, &stale);
                assert!(r.is_none() || asked.get() < after, "{len} {after}");
            }
        }
    }

    #[test]
    fn rows_no_longer_wanted_are_given_up_and_built_again_later() {
        let order = Order { key: SortKey::Name, ascending: true, folders: FolderOrder::Mixed };
        let mut b = Builder::default();
        let many: Vec<Chunk> = (0..20).map(|_| chunks()).flatten().collect();
        assert!(b.build(&request(1, many.clone(), "", order), &|| true).is_none());
        let again = b.build(&request(2, many.clone(), "", order), &|| false).unwrap();
        let whole = Builder::default().build(&request(3, many, "", order), &|| false).unwrap();
        assert_eq!(paths(&again), paths(&whole));
    }

    #[test]
    fn the_filter_keeps_matching_names_and_counts_them() {
        let order = Order { key: SortKey::Name, ascending: true, folders: FolderOrder::FoldersFirst };
        let b = Builder::default().build(&request(1, chunks()[..1].to_vec(), "fl", order), &|| false).unwrap();
        let names: Vec<&str> = b.rows.iter().map(|r| r.e.name.as_str()).collect();
        assert_eq!(names, ["file1.txt", "File2.txt", "file10.txt"]);
        assert_eq!(b.rows[0].hl, vec![(0, 1), (2, 3)]);
        assert_eq!((b.counts.dirs, b.counts.files, b.counts.dirs_total, b.counts.files_total), (0, 3, 2, 8));
        let b = Builder::default().build(&request(1, chunks()[..1].to_vec(), "*.MD", order), &|| false).unwrap();
        assert_eq!(b.rows.len(), 3);
        let b = Builder::default().build(&request(1, chunks()[..1].to_vec(), "zz", order), &|| false).unwrap();
        assert!(b.rows.is_empty());
    }

    #[test]
    fn children_that_match_in_a_folder_that_does_not_are_counted() {
        let order = Order { key: SortKey::Name, ascending: true, folders: FolderOrder::FoldersFirst };
        let mut req = request(1, chunks()[..1].to_vec(), "fl", order);
        let sub = PathBuf::from("C:/d0/sub");
        let kids = vec![entry("C:/d0/sub/file3.txt", false, 1), entry("C:/d0/sub/other.md", false, 1)];
        req.tree = Some(Tree { expanded: HashSet::from([sub.clone()]), children: HashMap::from([(sub, kids)]) });
        let b = Builder::default().build(&req, &|| false).unwrap();
        let names: Vec<&str> = b.rows.iter().map(|r| r.e.name.as_str()).collect();
        assert_eq!(names, ["sub", "file3.txt", "file1.txt", "File2.txt", "file10.txt"]);
        assert_eq!((b.counts.dirs, b.counts.files), (0, 4), "the folder kept for its child is not counted, the child is");
    }
}
