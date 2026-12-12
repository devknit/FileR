//! Asynchronous shell icon / thumbnail / overlay cache. Worker threads talk
//! to COM and hand pixels back; textures are created on the UI thread.

use crate::fsutil::Entry;
use crate::settings::{Thumbnails, CACHE_MB_MAX, CACHE_MB_MIN};
use crate::shell;
use egui::{ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum IconKey {
    /// Icon shared by every file with this (lower-case) extension.
    Ext(String),
    /// Generic folder icon.
    Dir,
    /// Icon specific to one item (executables, shortcuts, custom folders,
    /// drives), with the item's `stamp` so that another file taking the
    /// name (two names swapped) is not shown with the old picture.
    Item(String, u64),
    /// Thumbnail (falls back to the icon when no thumbnail handler exists),
    /// with the item's `stamp` as for `Item`.
    Thumb(String, u64),
    /// Overlay image of the system image list (1-based overlay index).
    Overlay(u8),
    /// Icon of a kind made by the kind's name alone, for items the shell
    /// would take for another (`x` for `x.`, #596): files with this
    /// extension, or folders (`None`). Kept apart from `Ext` and `Dir`,
    /// which are the shell's images of items (not to be one of these).
    Kind(Option<String>),
}

type Key = (IconKey, u32);

enum Job {
    /// `let_go`: the image may be let go of once not drawn (see `trim`).
    Image { key: Key, source: String, thumb: bool, let_go: bool },
    OverlayIndex(PathBuf),
}

enum Done {
    Image(Key, Option<shell::Image>, bool),
}

/// The overlay state of each path drawn: the overlay (0 for none), when it
/// was asked, whether it is being asked, and the frame it was last drawn in
/// (see `trim_overlays`). Shared with the overlay worker, which asks again
/// those on screen once `OVERLAY_TTL` has passed, drawn or not, and asks
/// for a frame only when an overlay changed (#533).
struct OverlayBook {
    states: HashMap<PathBuf, (u8, Instant, bool, u64)>,
    /// The frame drawn last (`IconCache::frame`): those drawn in it are on
    /// screen until another is drawn.
    frame: u64,
    /// `OVERLAY_TTL`, shorter in tests.
    ttl: Duration,
}

impl OverlayBook {
    /// Takes the overlay of `path` asked; whether it changed (one let go
    /// of meanwhile is not kept: asked again once drawn).
    fn answer(&mut self, path: &Path, i: u8) -> bool {
        match self.states.get_mut(path) {
            Some(s) => {
                let changed = s.0 != i;
                *s = (i, Instant::now(), false, s.3);
                changed
            }
            None => false,
        }
    }

    /// A path on screen (drawn in the last frame) whose overlay is
    /// `OVERLAY_TTL` old, taken for asked; or how long until one is (at
    /// most `OVERLAY_TTL`: one drawn again later is then seen).
    fn take_due(&mut self) -> Result<PathBuf, Duration> {
        let now = Instant::now();
        let mut wait = self.ttl;
        let frame = self.frame;
        for (p, s) in self.states.iter_mut() {
            if s.2 || s.3 + 1 < frame {
                continue;
            }
            let due = s.1 + self.ttl;
            if due <= now {
                s.2 = true;
                return Ok(p.clone());
            }
            wait = wait.min(due - now);
        }
        Err(wait)
    }
}

/// LIFO queue: the most recently requested (= currently visible) items first.
#[derive(Default)]
struct Queue {
    /// Used on once a panic poisoned the lock: the jobs are whole (#570).
    items: Mutex<Vec<Job>>,
    /// Wakes the workers taking from the queue.
    wake: shell::Wake,
    /// Workers taking from the queue.
    workers: std::sync::atomic::AtomicUsize,
    closed: std::sync::atomic::AtomicBool,
}

impl Queue {
    /// Queues `r`; returns the jobs let go of to keep the queue short (the
    /// oldest), which are asked for again when wanted.
    #[must_use]
    fn push(&self, r: Job) -> Vec<Job> {
        let mut q = self.items.lock().unwrap_or_else(|e| e.into_inner());
        q.push(r);
        let dropped = if q.len() > 4000 { q.drain(..2000).collect() } else { Vec::new() };
        // Workers take jobs until the queue is empty: one woken for each
        // job up to their number is enough.
        if q.len() <= self.workers.load(std::sync::atomic::Ordering::SeqCst) {
            self.wake.wake();
        }
        dropped
    }

    /// Next job, if any; `None` too once the cache is gone.
    fn pop(&self) -> Option<Job> {
        if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        self.items.lock().unwrap_or_else(|e| e.into_inner()).pop()
    }

    fn close(&self) {
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        for _ in 0..self.workers.load(std::sync::atomic::Ordering::SeqCst) {
            self.wake.wake();
        }
    }
}

/// How long an overlay state is trusted before it is asked again (version
/// control caches such as TGitCache fill in folder states asynchronously).
const OVERLAY_TTL: Duration = Duration::from_secs(8);

/// How many overlay states are kept (one per path shown): beyond it, those
/// not drawn longest go (asked again once drawn).
const OVERLAYS_KEPT: usize = 4096;

/// How long after the workers give no image it is asked again (a file
/// locked, gone or being written meanwhile, a shell extension that failed,
/// the shell still making it), doubled after each time it is none again
/// (#514): the one icon worker is not kept busy with it.
const RETRY_WAIT: Duration = Duration::from_secs(8);

/// How many times in all an image is asked for before none is taken for
/// its image (until `clear`): one the shell has none for (a path gone for
/// good) is asked for 5 times more in about 4 minutes, then no longer.
const RETRY_TRIES: u32 = 6;

/// How much later than the time an image is to be asked again its frame is
/// asked for: egui draws a frame asked for in a while a frame's time
/// (`predicted_dt`) early, when it is not time yet, and so again and again
/// until it is.
const RETRY_FRAME_LATE: Duration = Duration::from_millis(50);

pub struct IconCache {
    textures: HashMap<Key, Option<TextureHandle>>,
    icons: Arc<Queue>,
    thumbs: Arc<Queue>,
    overlays: Arc<Queue>,
    rx: Receiver<Done>,
    /// Size and the frame each thumbnail (or icon of the icon views) was
    /// last drawn in; the least recently drawn go first once they take more
    /// than `limit` bytes.
    thumb_use: HashMap<Key, (usize, u64)>,
    thumb_bytes: usize,
    frame: u64,
    limit: usize,
    mode: Thumbnails,
    local: HashMap<String, bool>,
    /// Overlay state of each path drawn, shared with the overlay worker
    /// (used on once a panic poisoned the lock, #570).
    overlay_index: Arc<Mutex<OverlayBook>>,
    /// Pixels of the icons asked for with `item_pixels` (`None` until made,
    /// or when there is none).
    pixels: HashMap<Key, Option<Arc<shell::Image>>>,
    /// The images the workers gave none for: how many times in a row, when
    /// to ask again (`None` while asked again, or once given up), and the
    /// frame it was last drawn in (a frame is asked for one on screen to be
    /// asked again, #533).
    failed: HashMap<Key, (u32, Option<Instant>, u64)>,
    /// `RETRY_WAIT`, shorter in tests.
    retry_wait: Duration,
    /// Frames are asked for the images given none to be asked again (not in
    /// the UI tests that see what frames are asked for).
    #[cfg(test)]
    retry_frames: bool,
    /// The images asked to be made since `clear`, in order.
    #[cfg(test)]
    asked: Vec<Key>,
    /// Hands in work as the workers do.
    #[cfg(test)]
    answers: Sender<Done>,
}

/// How many icons `item_pixels` keeps the pixels of (one per drag).
const PIXELS_KEPT: usize = 8;

const PER_ITEM_EXT: &[&str] = &[
    "exe", "ico", "lnk", "url", "cur", "ani", "msc", "scr", "cpl", "appref-ms", "website",
];

impl IconCache {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let icons = Arc::new(Queue::default());
        let thumbs = Arc::new(Queue::default());
        let overlays = Arc::new(Queue::default());
        let overlay_index = Arc::new(Mutex::new(OverlayBook { states: HashMap::new(), frame: 0, ttl: OVERLAY_TTL }));
        spawn_worker(icons.clone(), tx.clone(), ctx.clone(), None);
        spawn_worker(overlays.clone(), tx.clone(), ctx.clone(), Some(overlay_index.clone()));
        for _ in 0..2 {
            spawn_worker(thumbs.clone(), tx.clone(), ctx.clone(), None);
        }
        Self {
            textures: HashMap::new(),
            icons,
            thumbs,
            overlays,
            rx,
            thumb_use: HashMap::new(),
            thumb_bytes: 0,
            frame: 0,
            limit: 1024 << 20,
            mode: Thumbnails::LocalDisk,
            local: HashMap::new(),
            overlay_index,
            pixels: HashMap::new(),
            failed: HashMap::new(),
            retry_wait: RETRY_WAIT,
            #[cfg(test)]
            retry_frames: true,
            #[cfg(test)]
            asked: Vec::new(),
            #[cfg(test)]
            answers: tx,
        }
    }

    /// Where thumbnails are made and how much memory they may take.
    pub fn configure(&mut self, mode: Thumbnails, cache_mb: u32) {
        self.mode = mode;
        self.limit = (cache_mb.clamp(CACHE_MB_MIN, CACHE_MB_MAX) as usize) << 20;
    }

    /// Moves finished work into the caches. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        self.frame += 1;
        self.overlay_index.lock().unwrap_or_else(|e| e.into_inner()).frame = self.frame;
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Image(key, img, let_go) => {
                    if img.is_some() {
                        self.failed.remove(&key);
                    } else {
                        let f = self.failed.entry(key.clone()).or_insert((0, None, self.frame));
                        f.0 += 1;
                        f.1 = (f.0 < RETRY_TRIES).then(|| Instant::now() + self.retry_wait * (1 << (f.0 - 1).min(16)));
                    }
                    let img = img.map(Arc::new);
                    if let Some(kept) = self.pixels.get_mut(&key) {
                        *kept = img.clone();
                    }
                    if img.is_none() && self.textures.get(&key).is_some_and(|t| t.is_some()) {
                        // Made again for its pixels and none this time: the
                        // icon drawn is kept.
                        continue;
                    }
                    let tex = img.map(|img| texture(ctx, &format!("icon-{key:?}"), &img));
                    let for_good = self.textures.get(&key).is_some_and(|t| t.is_some()) && !self.thumb_use.contains_key(&key);
                    if let_go && !for_good {
                        let bytes = tex.as_ref().map_or(0, |t| t.size()[0] * t.size()[1] * 4);
                        self.thumb_bytes += bytes;
                        if let Some((old, _)) = self.thumb_use.insert(key.clone(), (bytes, self.frame)) {
                            self.thumb_bytes -= old;
                        }
                    }
                    self.textures.insert(key, tex);
                }
            }
        }
        self.trim();
        self.trim_overlays();
        // One given none is asked again as it is drawn once it is time: a
        // frame then for one on screen (drawn in the last frame), as the app
        // draws nothing while nothing changes (#533).
        #[cfg(test)]
        if !self.retry_frames {
            return;
        }
        let now = Instant::now();
        let frame = self.frame;
        if let Some(at) = self.failed.values().filter(|f| f.2 + 1 >= frame).filter_map(|f| f.1).filter(|&at| at > now).min() {
            ctx.request_repaint_after(at - now + RETRY_FRAME_LATE);
        }
    }

    /// Asks no frame for the images given none to be asked again: for the
    /// UI tests that see what frames are asked for, as an icon the machine
    /// has none for (a drive with no medium in it) asks for one now and then.
    #[cfg(test)]
    pub(crate) fn ask_no_frame_to_retry(&mut self) {
        self.retry_frames = false;
    }

    /// Lets go of the overlay states of the paths drawn longest ago once
    /// there are more than `OVERLAYS_KEPT` (with some room, so this does not
    /// run every frame). Those on screen now are kept.
    fn trim_overlays(&mut self) {
        let mut book = self.overlay_index.lock().unwrap_or_else(|e| e.into_inner());
        if book.states.len() <= OVERLAYS_KEPT {
            return;
        }
        let mut by_age: Vec<(u64, PathBuf)> = book.states.iter().filter(|(_, s)| s.3 + 1 < self.frame).map(|(p, s)| (s.3, p.clone())).collect();
        by_age.sort_by_key(|(f, _)| *f);
        let over = book.states.len() - OVERLAYS_KEPT / 10 * 9;
        for (_, p) in by_age.into_iter().take(over) {
            book.states.remove(&p);
        }
    }

    /// Lets go of the thumbnails (and icons of the icon views) drawn longest
    /// ago until they fit in the limit (with some room, so this does not run
    /// every frame). Those on screen now are kept.
    fn trim(&mut self) {
        if self.thumb_bytes <= self.limit {
            return;
        }
        let mut by_age: Vec<(u64, Key, usize)> = self.thumb_use.iter().map(|(k, (b, f))| (*f, k.clone(), *b)).collect();
        by_age.sort_by_key(|(f, _, _)| *f);
        let target = self.limit / 10 * 9;
        for (f, k, b) in by_age {
            if self.thumb_bytes <= target || f + 1 >= self.frame {
                break;
            }
            self.thumb_use.remove(&k);
            self.textures.remove(&k);
            self.failed.remove(&k);
            self.thumb_bytes -= b;
        }
    }

    /// The image of `key` in `px`, asked to be made if it is not; one
    /// asked for with `let_go` may be let go of once not drawn, unless also
    /// asked for without it (then kept for good). Thumbnails and the icons
    /// of one item (one for each item ever shown) are always let go of so,
    /// whatever `let_go` says; only the icons shared by a kind are kept.
    fn get(&mut self, key: IconKey, px: u32, source: &str, let_go: bool) -> Option<TextureId> {
        let k = (key, px);
        let thumb = matches!(k.0, IconKey::Thumb(..));
        let let_go = let_go || matches!(k.0, IconKey::Item(..));
        // One the workers gave none for is asked again once it is time,
        // from the item drawn now (for a kind's icon, maybe another file).
        let unmade = self.textures.get(&k).is_some_and(|t| t.is_none());
        if unmade {
            if let Some(f) = self.failed.get_mut(&k) {
                f.2 = self.frame;
            }
        }
        let retry = unmade && self.retry_due(&k, source);
        if let Some(t) = self.textures.get(&k).filter(|_| !retry) {
            if let_go || thumb {
                if let Some(u) = self.thumb_use.get_mut(&k) {
                    u.1 = self.frame;
                }
            } else if let Some((bytes, _)) = self.thumb_use.remove(&k) {
                // Also asked for to be kept: kept for good.
                self.thumb_bytes -= bytes;
            }
            return t.as_ref().map(|t| t.id());
        }
        let overlay = matches!(k.0, IconKey::Overlay(_));
        self.textures.insert(k.clone(), None);
        #[cfg(test)]
        self.asked.push(k.clone());
        let job = Job::Image { key: k, source: source.to_string(), thumb, let_go: let_go || thumb };
        let dropped = if thumb {
            self.thumbs.push(job)
        } else if overlay {
            self.overlays.push(job)
        } else {
            self.icons.push(job)
        };
        self.forget(dropped);
        None
    }

    /// Whether the image of `k`, which the workers gave none for, is to be
    /// asked for again now; then taken for asked.
    fn retry_due(&mut self, k: &Key, source: &str) -> bool {
        match self.failed.get_mut(k) {
            Some((tries, at, _)) if at.is_some_and(|at| Instant::now() >= at) => {
                *at = None;
                // An item's own on the network is not asked again: a share
                // that does not answer would hold the one icon worker up
                // each time (a kind's icon is, from another file maybe).
                if matches!(k.0, IconKey::Item(..) | IconKey::Thumb(..)) && crate::fsutil::on_network(Path::new(source)) {
                    *tries = RETRY_TRIES;
                    return false;
                }
                true
            }
            _ => false,
        }
    }

    /// Jobs let go of unfinished: no longer taken for asked, so that they
    /// are asked for again (they would stay blank otherwise).
    fn forget(&mut self, dropped: Vec<Job>) {
        for job in dropped {
            match job {
                Job::Image { key, .. } => {
                    if self.textures.get(&key).is_some_and(|t| t.is_none()) {
                        self.textures.remove(&key);
                    }
                    if self.pixels.get(&key).is_some_and(|p| p.is_none()) {
                        self.pixels.remove(&key);
                    }
                }
                Job::OverlayIndex(path) => {
                    let mut book = self.overlay_index.lock().unwrap_or_else(|e| e.into_inner());
                    match book.states.get(&path) {
                        Some((0, _, true, _)) => {
                            book.states.remove(&path);
                        }
                        Some(_) => {
                            if let Some(e) = book.states.get_mut(&path) {
                                e.2 = false;
                            }
                        }
                        None => {}
                    }
                }
            }
        }
    }

    /// Small icon for a list entry.
    pub fn entry_icon(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        self.entry_icon_in(e, px, false)
    }

    /// Icon of an entry in the icon views, which zooming asks for in many
    /// sizes: let go of as thumbnails are once not drawn (one stood in for
    /// a thumbnail being made, or was of another zoom).
    pub fn entry_large_icon(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        self.entry_icon_in(e, px, true)
    }

    fn entry_icon_in(&mut self, e: &Entry, px: u32, let_go: bool) -> Option<TextureId> {
        let source = e.path.to_string_lossy();
        // The shell would make it of another item (`x` for `x.`, #592): the
        // icon of its kind, made by the name alone (see `make_image`, #596).
        if crate::fsutil::win32_alters(&e.path) {
            let shared = (if e.is_dir { IconKey::Dir } else { IconKey::Ext(e.ext.clone()) }, px);
            if self.textures.get(&shared).is_some_and(Option::is_some) {
                return self.get(shared.0, px, &source, let_go);
            }
            return self.get(IconKey::Kind(if e.is_dir { None } else { Some(e.ext.clone()) }), px, &source, let_go);
        }
        let key = if e.drive.is_some() || e.custom_icon {
            IconKey::Item(source.to_string(), stamp(e))
        } else if e.is_dir {
            IconKey::Dir
        } else if PER_ITEM_EXT.contains(&e.ext.as_str()) {
            IconKey::Item(source.to_string(), stamp(e))
        } else {
            IconKey::Ext(e.ext.clone())
        };
        self.get(key, px, &source, let_go)
    }

    /// Thumbnail for icon views (images, videos, documents, folders).
    pub fn entry_thumb(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        let allowed = match self.mode {
            Thumbnails::Always => true,
            Thumbnails::Never => false,
            Thumbnails::LocalDisk => {
                let s = e.path.to_string_lossy();
                let root: String = if s.starts_with("\\\\") { s.split('\\').take(4).collect::<Vec<_>>().join("\\") } else { s.chars().take(2).collect() };
                *self.local.entry(root).or_insert_with(|| crate::platform::on_local_disk(&e.path))
            }
        };
        if !allowed || crate::fsutil::win32_alters(&e.path) {
            return None;
        }
        let source = e.path.to_string_lossy();
        self.get(IconKey::Thumb(source.to_string(), stamp(e)), thumb_bucket(px), &source, true)
    }

    /// Icon of any shell item (path or `::{CLSID}` parsing name): one for
    /// each item ever shown, so let go of as thumbnails are once not drawn.
    pub fn item_icon(&mut self, parsing_name: &str, px: u32) -> Option<TextureId> {
        if crate::fsutil::win32_alters(Path::new(parsing_name)) {
            return None;
        }
        self.get(IconKey::Item(parsing_name.to_string(), 0), px, parsing_name, false)
    }

    /// Icon of a dragged item, on the card under the pointer: one for each
    /// item ever dragged, so let go of as thumbnails are once not drawn.
    pub fn drag_icon(&mut self, parsing_name: &str, px: u32) -> Option<TextureId> {
        if crate::fsutil::win32_alters(Path::new(parsing_name)) {
            return None;
        }
        self.get(IconKey::Item(parsing_name.to_string(), 0), px, parsing_name, true)
    }

    /// Pixels of the icon `drag_icon` gives, for handing to Windows (the
    /// image of files dragged out of the window). Made by the workers as
    /// the texture is, never on this thread: `None` until then.
    pub fn item_pixels(&mut self, parsing_name: &str, px: u32) -> Option<Arc<shell::Image>> {
        if crate::fsutil::win32_alters(Path::new(parsing_name)) {
            return None;
        }
        let k = (IconKey::Item(parsing_name.to_string(), 0), px);
        if let Some(kept) = self.pixels.get(&k).cloned() {
            if kept.is_some() || !self.retry_due(&k, parsing_name) {
                return kept;
            }
        } else if self.pixels.len() >= PIXELS_KEPT {
            self.pixels.clear();
        }
        self.pixels.insert(k.clone(), None);
        if self.textures.contains_key(&k) {
            // The texture was made without keeping its pixels: made again.
            let dropped = self.icons.push(Job::Image { key: k, source: parsing_name.to_string(), thumb: false, let_go: true });
            self.forget(dropped);
        } else {
            self.get(k.0, px, parsing_name, true);
        }
        None
    }

    /// Overlay (e.g. TortoiseGit state) to draw on top of an entry's icon.
    pub fn overlay(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        if e.drive.is_some() || crate::fsutil::win32_alters(&e.path) {
            return None;
        }
        let mut book = self.overlay_index.lock().unwrap_or_else(|e| e.into_inner());
        let ttl = book.ttl;
        let (index, ask) = match book.states.get_mut(&e.path) {
            Some((i, at, pending, drawn)) => {
                *drawn = self.frame;
                let ask = !*pending && at.elapsed() > ttl;
                *pending |= ask;
                (*i, ask)
            }
            None => {
                book.states.insert(e.path.clone(), (0, Instant::now(), true, self.frame));
                (0, true)
            }
        };
        drop(book);
        if ask {
            let dropped = self.overlays.push(Job::OverlayIndex(e.path.clone()));
            self.forget(dropped);
        }
        if index == 0 {
            return None;
        }
        let bucket = px.next_power_of_two().clamp(16, 256);
        self.get(IconKey::Overlay(index), bucket, "", false)
    }

    /// The images asked to be made since `clear` (not those made before,
    /// nor those still being made then), with their sizes.
    #[cfg(test)]
    pub(crate) fn asked(&self) -> Vec<(IconKey, u32)> {
        self.asked.clone()
    }

    /// The sizes of the icons made that are never let go of (until `clear`).
    #[cfg(test)]
    pub(crate) fn icons_kept_for_good(&self) -> Vec<u32> {
        let mut v: Vec<u32> = self.textures.iter().filter(|(k, t)| t.is_some() && !matches!(k.0, IconKey::Overlay(_)) && !self.thumb_use.contains_key(*k)).map(|(k, _)| k.1).collect();
        v.sort();
        v
    }

    /// The overlay state kept for `path`: its overlay, and whether it is
    /// being asked.
    #[cfg(test)]
    pub(crate) fn overlay_state(&self, path: &std::path::Path) -> Option<(u8, bool)> {
        self.overlay_index.lock().unwrap_or_else(|e| e.into_inner()).states.get(path).map(|s| (s.0, s.2))
    }

    /// How many images are asked for and not made yet.
    #[cfg(test)]
    pub(crate) fn being_made(&self) -> usize {
        self.textures.values().filter(|t| t.is_none()).count()
    }

    /// How many images asked for the workers have not answered yet (those
    /// given none left out): each asks for a frame once it is answered.
    #[cfg(test)]
    pub(crate) fn unanswered(&self) -> usize {
        self.textures.iter().filter(|(k, t)| t.is_none() && !self.failed.contains_key(*k)).count()
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.overlay_index.lock().unwrap_or_else(|e| e.into_inner()).states.clear();
        self.thumb_use.clear();
        self.thumb_bytes = 0;
        self.local.clear();
        self.pixels.clear();
        self.failed.clear();
        #[cfg(test)]
        self.asked.clear();
    }
}

impl Drop for IconCache {
    fn drop(&mut self) {
        // Let the workers release their COM objects and leave.
        self.icons.close();
        self.thumbs.close();
        self.overlays.close();
    }
}

/// Pixels a thumbnail asked for in `px` is made in: powers of two up to
/// 256 (zooming makes few sizes), then steps of 128 up to 1024 (one drawn
/// in 260 px, as at 125 % or more, is not made in 512).
pub(crate) fn thumb_bucket(px: u32) -> u32 {
    if px <= 256 {
        px.next_power_of_two().clamp(32, 256)
    } else {
        (px.div_ceil(128) * 128).min(1024)
    }
}

/// What tells one file under a name from another that takes the name later:
/// renaming keeps the times and size, so after two names are swapped these
/// differ though the path is the same (and they change when the file does).
fn stamp(e: &Entry) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (e.modified, e.created, e.size).hash(&mut h);
    h.finish()
}

/// The image of `key` (not an overlay's), asked of the item at `source`.
/// The icon of a kind asked of an item the shell would take for another
/// (`x` for `x.`, see `fsutil::win32_alters`) is made by the kind's name
/// alone (#596): the shell is handed no such item.
fn make_image(key: &Key, source: &str, thumb: bool) -> Option<shell::Image> {
    match &key.0 {
        IconKey::Kind(ext) => shell::kind_image(ext.as_deref(), key.1),
        IconKey::Ext(ext) if crate::fsutil::win32_alters(Path::new(source)) => shell::kind_image(Some(ext), key.1),
        IconKey::Dir if crate::fsutil::win32_alters(Path::new(source)) => shell::kind_image(None, key.1),
        _ => shell::item_image(source, key.1, thumb),
    }
}

pub fn texture(ctx: &egui::Context, name: &str, img: &shell::Image) -> TextureHandle {
    let color = ColorImage::from_rgba_premultiplied([img.width, img.height], &img.rgba);
    ctx.load_texture(name, color, TextureOptions::LINEAR)
}

/// The overlays the tests give paths in place of the overlay handlers, and
/// how many times each was asked.
#[cfg(test)]
static TOLD_OVERLAYS: Mutex<Vec<(PathBuf, u8, usize)>> = Mutex::new(Vec::new());

/// The overlay a test gives `path` (`TOLD_OVERLAYS`), counted as asked.
#[cfg(test)]
fn told_overlay(path: &Path) -> Option<u8> {
    TOLD_OVERLAYS.lock().unwrap().iter_mut().find(|t| t.0 == path).map(|t| {
        t.2 += 1;
        t.1
    })
}

#[cfg(not(test))]
fn told_overlay(_: &Path) -> Option<u8> {
    None
}

/// A worker taking from `queue`, on a thread of `shell::on_sta` (it never
/// ends; once the cache is gone, it takes other work). The overlay worker
/// (given `book`) takes the overlays it asks into it, asking for a frame
/// only for one that changed, and with no job waiting asks again those on
/// screen once they are `OVERLAY_TTL` old (#533).
fn spawn_worker(queue: Arc<Queue>, tx: Sender<Done>, ctx: egui::Context, book: Option<Arc<Mutex<OverlayBook>>>) {
    queue.workers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    shell::on_sta(Some(queue.wake.clone()), move || {
        // Overlay handlers are COM objects bound to this thread; load lazily.
        let mut overlays: Option<shell::Overlays> = None;
        move || {
            let mut gone = false;
            let mut wait = None;
            loop {
                let job = match queue.pop() {
                    Some(job) => job,
                    None if queue.closed.load(std::sync::atomic::Ordering::SeqCst) => break,
                    None => match book.as_ref().map(|b| b.lock().unwrap_or_else(|e| e.into_inner()).take_due()) {
                        Some(Ok(path)) => Job::OverlayIndex(path),
                        Some(Err(w)) => {
                            wait = Some(w);
                            break;
                        }
                        None => break,
                    },
                };
                // Asked with the end of the process held off (#548); not
                // once it is ending.
                let asked = match &job {
                    Job::Image { source, .. } => Path::new(source),
                    Job::OverlayIndex(path) => path,
                };
                let Some(ask) = crate::platform::path_ask(asked) else { break };
                match job {
                    Job::Image { key, source, thumb, let_go } => {
                        // A job that panics (a thumbnail handler falling over
                        // a broken file) gives nothing, and the worker goes on.
                        let img = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match key.0 {
                            IconKey::Overlay(i) => overlays.get_or_insert_with(shell::Overlays::load).image(i, key.1),
                            _ => make_image(&key, &source, thumb),
                        }))
                        .unwrap_or(None);
                        if tx.send(Done::Image(key, img, let_go)).is_err() {
                            gone = true;
                            break;
                        }
                        ctx.request_repaint();
                    }
                    Job::OverlayIndex(path) => {
                        let i = match told_overlay(&path) {
                            Some(i) => i,
                            None => std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| overlays.get_or_insert_with(shell::Overlays::load).index_for(&path.to_string_lossy()))).unwrap_or(0),
                        };
                        if book.as_ref().is_some_and(|b| b.lock().unwrap_or_else(|e| e.into_inner()).answer(&path, i)) {
                            ctx.request_repaint();
                        }
                    }
                }
                drop(ask);
                shell::pump_messages();
            }
            if gone || queue.closed.load(std::sync::atomic::Ordering::SeqCst) {
                // Some overlay handlers (e.g. the PS4 SDK's OrbisNeighborhood)
                // crash on their own thread once released, so they live until
                // exit.
                std::mem::forget(overlays.take());
                return shell::Next::Done;
            }
            shell::Next::Wait(wait)
        }
    });
}

pub fn this_pc_parsing_name() -> &'static str {
    "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
}

pub fn recycle_bin_parsing_name() -> &'static str {
    "::{645FF040-5081-101B-9F08-00AA002F954E}"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_queue_hands_back_what_it_lets_go_of() {
        let q = Queue::default();
        let job = |i: usize| Job::OverlayIndex(PathBuf::from(format!("C:/nowhere/{i}")));
        for i in 0..4000 {
            assert!(q.push(job(i)).is_empty());
        }
        let dropped = q.push(job(4000));
        assert_eq!(dropped.len(), 2000);
        assert!(matches!(&dropped[0], Job::OverlayIndex(p) if *p == PathBuf::from("C:/nowhere/0")), "the oldest first");
        assert_eq!(q.items.lock().unwrap().len(), 2001);
    }

    #[test]
    fn a_thumbnail_is_made_as_large_as_it_is_drawn_in_few_sizes() {
        // As before up to 256: powers of two.
        assert_eq!([16, 33, 100, 205, 256].map(thumb_bucket), [32, 64, 128, 256, 256]);
        // Larger (the inspector's at 150 %, 250 %, 300 %; the largest icons
        // at 125 % and 400 %): not smaller than drawn, and at most 1024.
        for (px, bucket) in [(308, 384), (512, 512), (615, 640), (320, 384), (1024, 1024), (1300, 1024)] {
            assert_eq!(thumb_bucket(px), bucket, "{px}");
        }
    }

    #[test]
    fn pixels_come_for_an_icon_already_drawn() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let exe = std::env::current_exe().unwrap().to_string_lossy().into_owned();
        let wait = |cache: &mut IconCache, done: &mut dyn FnMut(&mut IconCache) -> bool| {
            let start = Instant::now();
            while !done(cache) {
                assert!(start.elapsed() < Duration::from_secs(20), "never made");
                std::thread::sleep(Duration::from_millis(20));
                cache.poll(&ctx);
            }
        };
        wait(&mut cache, &mut |c| c.item_icon(&exe, 48).is_some());
        assert!(cache.item_pixels(&exe, 48).is_none(), "made on this thread");
        wait(&mut cache, &mut |c| c.item_pixels(&exe, 48).is_some());
        let img = cache.item_pixels(&exe, 48).unwrap();
        assert!(img.width > 0 && img.rgba.len() == img.width * img.height * 4);
        assert!(cache.item_icon(&exe, 48).is_some(), "the icon stays drawn");
    }

    /// A thread that panics holding a queue or the overlays known leaves
    /// the lock poisoned: icons and overlays are still asked for and made,
    /// and let go of (#570).
    #[test]
    fn icons_and_overlays_are_still_made_once_a_panic_poisoned_their_locks() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        crate::background::poison(&cache.icons.items);
        crate::background::poison(&cache.overlays.items);
        crate::background::poison(&cache.overlay_index);
        let file = std::env::temp_dir().join(format!("filer_icon_poisoned_{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        TOLD_OVERLAYS.lock().unwrap().push((file.clone(), 0, 0));
        let row = Entry::from_metadata(file.clone(), &std::fs::metadata(&file).unwrap());
        let name = file.to_string_lossy().into_owned();
        let start = Instant::now();
        loop {
            cache.poll(&ctx);
            let icon = cache.item_icon(&name, 32).is_some();
            let _ = cache.overlay(&row, 32);
            if icon && cache.overlay_state(&row.path) == Some((0, false)) {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(20), "never made");
            std::thread::sleep(Duration::from_millis(20));
        }
        TOLD_OVERLAYS.lock().unwrap().retain(|t| t.0 != file);
        cache.clear();
        assert_eq!(cache.overlay_state(&row.path), None, "let go of");
        std::fs::remove_file(&file).unwrap();
    }

    /// The icon and the overlay of a file are asked with the end of the
    /// process held off: one on Google Drive's drive asked as the process
    /// ends would leave it behind for good (#548).
    #[test]
    fn icons_and_overlays_are_asked_with_the_end_of_the_process_held_off() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let file = std::env::temp_dir().join(format!("filer_icon_held_off_{}.txt", std::process::id()));
        std::fs::write(&file, "x").unwrap();
        // Asks with a cache of its own (on the thread of `held_off`) until
        // `until` holds (or 10 seconds); whether it did.
        fn asked(until: impl Fn(&mut IconCache) -> bool + Send + 'static) -> bool {
            shell::com_init();
            let ctx = egui::Context::default();
            let mut cache = IconCache::new(&ctx);
            let start = Instant::now();
            while start.elapsed() < Duration::from_secs(10) {
                cache.poll(&ctx);
                if until(&mut cache) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            false
        }
        let name = file.to_string_lossy().into_owned();
        let (held, made) = crate::platform::held_off(&file, move || asked(move |c| c.item_icon(&name, 32).is_some()));
        assert!(held, "the icon not held off");
        assert!(made, "the icon never made");
        TOLD_OVERLAYS.lock().unwrap().push((file.clone(), 0, 0));
        let row = Entry::from_metadata(file.clone(), &std::fs::metadata(&file).unwrap());
        let (held, answered) = crate::platform::held_off(&file, move || {
            asked(move |c| {
                let _ = c.overlay(&row, 32);
                c.overlay_state(&row.path) == Some((0, false))
            })
        });
        TOLD_OVERLAYS.lock().unwrap().retain(|t| t.0 != file);
        assert!(held, "the overlay not held off");
        assert!(answered, "the overlay never answered");
        std::fs::remove_file(&file).unwrap();
    }

    #[test]
    fn a_kind_whose_first_file_gave_no_icon_is_asked_again_from_another_later() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        cache.retry_wait = Duration::from_millis(600);
        let dir = std::env::temp_dir().join(format!("filer_icons_retry_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // The first file of the kind drawn is gone (deleted meanwhile): the
        // shell gives nothing for it.
        let mut gone = Entry::share(dir.join("gone.zq514"));
        gone.is_dir = false;
        gone.ext = "zq514".into();
        let real = {
            let p = dir.join("real.zq514");
            std::fs::write(&p, "x").unwrap();
            Entry::from_metadata(p.clone(), &std::fs::metadata(&p).unwrap())
        };
        let kind = (IconKey::Ext("zq514".into()), 32);
        assert!(cache.entry_icon(&gone, 32).is_none());
        let start = Instant::now();
        while cache.failed.get(&kind).is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "never answered");
            std::thread::sleep(Duration::from_millis(20));
            cache.poll(&ctx);
        }
        let failed_at = Instant::now();
        let asks = |c: &IconCache| c.asked().iter().filter(|k| **k == kind).count();
        assert_eq!(asks(&cache), 1);
        // Not asked again before the wait, though another file is drawn.
        while failed_at.elapsed() < Duration::from_millis(300) {
            cache.poll(&ctx);
            assert!(cache.entry_icon(&real, 32).is_none());
            assert_eq!(asks(&cache), 1, "asked again at once");
            std::thread::sleep(Duration::from_millis(16));
        }
        // Then asked again from the file drawn now, and made.
        let start = Instant::now();
        while {
            cache.poll(&ctx);
            cache.entry_icon(&real, 32).is_none()
        } {
            assert!(start.elapsed() < Duration::from_secs(20), "never asked again from another file");
            std::thread::sleep(Duration::from_millis(16));
        }
        assert_eq!(asks(&cache), 2);
        assert!(cache.failed.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The shell would make the images of an item whose name (or a
    /// folder's above it) ends in a dot or a space of another (`x` for
    /// `x.`, #592): none of its own is asked of it, no thumbnail nor
    /// overlay. The icon of its kind is, made by the kind's name alone
    /// (`make_image`, #596); one another item gave is shown as it is.
    #[test]
    fn no_image_is_asked_of_a_name_the_shell_takes_for_another() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let mut dot = Entry::share(PathBuf::from(r"C:\nowhere\x."));
        dot.is_dir = false;
        let mut inside = Entry::share(PathBuf::from(r"C:\nowhere\d.\a.zq592"));
        inside.is_dir = false;
        inside.ext = "zq592".into();
        let folder = Entry::share(PathBuf::from(r"C:\nowhere\y "));
        assert!(cache.entry_icon(&dot, 32).is_none());
        assert!(cache.entry_icon(&inside, 32).is_none());
        assert!(cache.entry_large_icon(&folder, 96).is_none());
        assert!(cache.entry_thumb(&dot, 96).is_none());
        assert!(cache.overlay(&inside, 32).is_none());
        assert!(cache.item_icon(r"C:\nowhere\x.", 32).is_none());
        assert!(cache.item_pixels(r"C:\nowhere\x.", 32).is_none());
        let kinds = [(IconKey::Kind(Some(String::new())), 32), (IconKey::Kind(Some("zq592".into())), 32), (IconKey::Kind(None), 96)];
        assert_eq!(cache.asked(), kinds, "asked of the shell");
        assert!(cache.overlay_index.lock().unwrap().states.is_empty(), "overlays asked");
        // The kind's icon another item gave.
        let made = texture(&ctx, "zq592", &shell::Image { width: 1, height: 1, rgba: vec![0; 4] });
        cache.textures.insert((IconKey::Ext("zq592".into()), 32), Some(made.clone()));
        assert_eq!(cache.entry_icon(&inside, 32), Some(made.id()));
        assert_eq!(cache.asked(), kinds);
    }

    /// An item the shell would take for another (a file in `d.`, a folder
    /// `y.`) shows the icon of its kind, made by the kind's name alone
    /// (#596): before, none until another item of its kind gave it. Neither
    /// is there: nothing is looked at.
    #[test]
    fn an_item_the_shell_takes_for_another_shows_the_icon_of_its_kind() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let mut inside = Entry::share(PathBuf::from(r"C:\nowhere\d.\a.txt"));
        inside.is_dir = false;
        inside.ext = "txt".into();
        let folder = Entry::share(PathBuf::from(r"C:\nowhere\y."));
        let start = Instant::now();
        while cache.entry_icon(&inside, 32).is_none() || cache.entry_large_icon(&folder, 96).is_none() {
            assert!(start.elapsed() < Duration::from_secs(20), "no icon of its kind");
            std::thread::sleep(Duration::from_millis(20));
            cache.poll(&ctx);
        }
        assert!(cache.asked().iter().all(|(k, _)| matches!(k, IconKey::Kind(_))), "{:?}", cache.asked());
        for (ext, px) in [(Some("txt"), 32), (None, 96), (Some(""), 20)] {
            let img = shell::kind_image(ext, px).expect("the icon of a kind");
            assert!(img.width > 0 && img.width <= px as usize && img.height <= px as usize, "{ext:?} at {px}: {}x{}", img.width, img.height);
            assert!(img.rgba.chunks_exact(4).any(|p| p[3] > 0), "{ext:?} at {px}: blank");
        }
        // A kind with no picture of the largest size (7-Zip's .zip) has the
        // smaller one in that list's corner: the picture fills the image.
        for ext in ["zip", "chm", "vbs", "txt"] {
            let img = shell::kind_image(Some(ext), 96).expect("the icon of a kind");
            let (mut right, mut bottom) = (0, 0);
            for (i, p) in img.rgba.chunks_exact(4).enumerate() {
                if p[3] > 0 {
                    right = right.max(i % img.width + 1);
                    bottom = bottom.max(i / img.width + 1);
                }
            }
            assert!(right * 2 > img.width && bottom * 2 > img.height, "{ext}: {right}x{bottom} of {}x{}", img.width, img.height);
        }
    }

    /// Nor of an item named as a device alone (`CON`, `nul`) or one inside
    /// a folder so named: the shell takes no item by such a name (#608),
    /// and before none showed an icon, and a kind's one asked of it was not
    /// made. It shows that of its kind, made by the kind's name alone. One
    /// with an extension (`CON.txt`) is asked of as any other.
    #[test]
    fn an_item_named_as_a_device_shows_the_icon_of_its_kind() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let folder = Entry::share(PathBuf::from(r"C:\nowhere\CON"));
        let mut file = Entry::share(PathBuf::from(r"C:\nowhere\nul"));
        file.is_dir = false;
        file.ext = String::new();
        let mut inside = Entry::share(PathBuf::from(r"C:\nowhere\CON\a.zq608"));
        inside.is_dir = false;
        inside.ext = "zq608".into();
        let start = Instant::now();
        while [cache.entry_large_icon(&folder, 96), cache.entry_icon(&file, 32), cache.entry_icon(&inside, 32)].iter().any(Option::is_none) {
            assert!(start.elapsed() < Duration::from_secs(20), "no icon of its kind: asked {:?}", cache.asked());
            std::thread::sleep(Duration::from_millis(20));
            cache.poll(&ctx);
        }
        assert!(cache.asked().iter().all(|(k, _)| matches!(k, IconKey::Kind(_))), "{:?}", cache.asked());
        assert!(cache.entry_thumb(&file, 96).is_none());
        assert!(cache.overlay(&inside, 32).is_none());
        assert!(cache.item_icon(r"C:\nowhere\nul", 32).is_none());
        assert!(cache.overlay_index.lock().unwrap().states.is_empty(), "overlays asked");
        let mut named = Entry::share(PathBuf::from(r"C:\nowhere\CON.txt"));
        named.is_dir = false;
        named.ext = "txt".into();
        assert!(cache.entry_icon(&named, 32).is_none());
        assert_eq!(cache.asked().last(), Some(&(IconKey::Ext("txt".into()), 32)), "CON.txt asked of as any other");
    }

    #[test]
    fn an_items_own_image_on_the_network_is_not_asked_again() {
        let _guard = crate::test_lock();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let share = r"\\server\slow\a.exe";
        let local = r"C:\a.exe";
        crate::fsutil::HELD_PATHS.lock().unwrap().push(PathBuf::from(share));
        let past = Some(Instant::now() - Duration::from_secs(1));
        let item = |p: &str| (IconKey::Item(p.to_string(), 0), 32);
        cache.failed.insert(item(share), (1, past, 0));
        cache.failed.insert(item(local), (1, past, 0));
        cache.failed.insert((IconKey::Ext("exe".into()), 32), (1, past, 0));
        let on_share = cache.retry_due(&item(share), share);
        let ext = cache.retry_due(&(IconKey::Ext("exe".into()), 32), share);
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| *p != PathBuf::from(share));
        assert!(!on_share, "an item's own on the network asked again");
        assert_eq!(cache.failed[&item(share)], (RETRY_TRIES, None, 0), "given up on");
        assert!(cache.retry_due(&item(local), local), "a local one not asked again");
        assert!(ext, "a kind's icon not asked again");
    }

    #[test]
    fn an_image_given_none_is_asked_again_ever_less_often_and_then_no_longer() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let wait = Duration::from_millis(40);
        cache.retry_wait = wait;
        // The test answers in place of the icon worker.
        cache.icons.close();
        let take = |cache: &IconCache| -> Vec<(Key, String)> {
            let jobs: Vec<Job> = cache.icons.items.lock().unwrap().drain(..).collect();
            jobs.into_iter().filter_map(|j| if let Job::Image { key, source, .. } = j { Some((key, source)) } else { None }).collect()
        };
        let answer = |cache: &IconCache, key: &Key, img: Option<shell::Image>, let_go: bool| cache.answers.send(Done::Image(key.clone(), img, let_go)).unwrap();
        let pixel = || Some(shell::Image { width: 2, height: 2, rgba: vec![255; 16] });
        let folder = |p: &str| Entry::share(PathBuf::from(p));
        let item = r"C:\nowhere\gone.exe".to_string();
        // One never made (a path gone for good), drawn every frame (as at
        // 60 fps): asked again after 1, 2, 4, 8, 16 waits, then no longer.
        let mut times = Vec::new();
        let start = Instant::now();
        while start.elapsed() < wait * 31 * 2 {
            cache.poll(&ctx);
            assert!(cache.item_icon(&item, 32).is_none());
            for (key, _) in take(&cache) {
                times.push(Instant::now());
                answer(&cache, &key, None, true);
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        assert_eq!(times.len(), RETRY_TRIES as usize, "asked {} times", times.len());
        for (n, t) in times.windows(2).enumerate() {
            assert!(t[1] - t[0] >= wait * (1 << n), "asked again after {:?}, before {:?}", t[1] - t[0], wait * (1 << n));
        }
        assert_eq!(cache.thumb_bytes, 0);
        // A folder's icon given none from one folder, then made from another
        // once it is time; kept, and asked no more.
        cache.poll(&ctx);
        assert!(cache.entry_icon(&folder(r"C:\nowhere\a"), 32).is_none());
        let asked = take(&cache);
        assert_eq!(asked.len(), 1);
        assert_eq!(asked[0].1, r"C:\nowhere\a");
        answer(&cache, &asked[0].0, None, false);
        cache.poll(&ctx);
        assert!(cache.entry_icon(&folder(r"C:\nowhere\b"), 32).is_none());
        assert!(take(&cache).is_empty(), "asked again at once");
        std::thread::sleep(wait);
        cache.poll(&ctx);
        assert!(cache.entry_icon(&folder(r"C:\nowhere\b"), 32).is_none());
        let asked = take(&cache);
        assert_eq!(asked.iter().map(|(k, s)| (k.0.clone(), s.as_str())).collect::<Vec<_>>(), vec![(IconKey::Dir, r"C:\nowhere\b")]);
        assert!(take(&cache).is_empty());
        answer(&cache, &asked[0].0, pixel(), false);
        cache.poll(&ctx);
        assert!(cache.entry_icon(&folder(r"C:\nowhere\b"), 32).is_some());
        std::thread::sleep(wait * 2);
        cache.poll(&ctx);
        assert!(cache.entry_icon(&folder(r"C:\nowhere\c"), 32).is_some());
        assert!(take(&cache).is_empty());
        assert_eq!(cache.icons_kept_for_good(), vec![32], "the folder's icon is not kept for good");
        // One let go of once not drawn: given none, then made, it counts
        // the bytes of the image made once.
        let other = r"C:\nowhere\later.exe".to_string();
        cache.poll(&ctx);
        assert!(cache.drag_icon(&other, 64).is_none());
        let asked = take(&cache);
        answer(&cache, &asked[0].0, None, true);
        cache.poll(&ctx);
        std::thread::sleep(wait);
        cache.poll(&ctx);
        assert!(cache.drag_icon(&other, 64).is_none());
        let asked = take(&cache);
        assert_eq!(asked.len(), 1, "not asked again from the card");
        answer(&cache, &asked[0].0, pixel(), true);
        cache.poll(&ctx);
        assert!(cache.drag_icon(&other, 64).is_some());
        assert_eq!(cache.thumb_bytes, 16);
        // Asked for anew after `clear` (Refresh).
        cache.clear();
        cache.poll(&ctx);
        assert!(cache.item_icon(&item, 32).is_none());
        assert_eq!(take(&cache).len(), 1, "not asked anew after clear");
    }

    #[test]
    fn icons_of_the_icon_views_are_let_go_of_once_not_drawn_beyond_the_limit() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        cache.limit = 1 << 20;
        let dir = std::env::temp_dir().join(format!("filer_icons_zoom_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Programs: each has an icon of its own.
        let entries: Vec<Entry> = (0..12)
            .map(|i| {
                let p = dir.join(format!("p{i:02}.exe"));
                std::fs::write(&p, "x").unwrap();
                let md = std::fs::metadata(&p).unwrap();
                Entry::from_metadata(p, &md)
            })
            .collect();
        // One frame drawing them in `px`, in the icon views (`large`) or as
        // the listing's 16 pt icons; whether all of them are there.
        let frame = |cache: &mut IconCache, px: u32, large: bool| {
            cache.poll(&ctx);
            entries.iter().filter(|e| if large { cache.entry_large_icon(e, px) } else { cache.entry_icon(e, px) }.is_some()).count() == entries.len()
        };
        let settle = |cache: &mut IconCache, px: u32, large: bool| {
            let start = Instant::now();
            while !frame(cache, px, large) {
                assert!(start.elapsed() < Duration::from_secs(20), "never made in {px}");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        settle(&mut cache, 32, false);
        // Zoomed in and out through the sizes Ctrl + wheel draws them in at
        // 125 % (12 of them in 256 px take 3 MB, more than the limit).
        let sizes = [48, 56, 68, 81, 95, 111, 128, 146, 168, 189, 213, 236, 256];
        for &px in sizes.iter().chain(sizes.iter().rev()) {
            settle(&mut cache, px, true);
            for _ in 0..3 {
                assert!(frame(&mut cache, px, true), "let go of in {px} while drawn");
            }
            let held: usize = cache.textures.iter().filter(|(k, _)| k.1 != px && k.1 != 32).filter_map(|(_, t)| t.as_ref()).map(|t| t.size()[0] * t.size()[1] * 4).sum();
            assert!(held <= cache.limit, "in {px}: {held} bytes of icons not drawn are kept");
        }
        // The 16 pt icons (each program's own) not drawn meanwhile are let
        // go of too, and made again once drawn.
        settle(&mut cache, 32, false);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icons_of_the_items_dragged_are_let_go_of_once_not_drawn_beyond_the_limit() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        cache.limit = 1 << 20;
        let dir = std::env::temp_dir().join(format!("filer_icons_drag_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let names: Vec<String> = (0..12)
            .map(|i| {
                let p = dir.join(format!("p{i:02}.exe"));
                std::fs::write(&p, "x").unwrap();
                p.to_string_lossy().into_owned()
            })
            .collect();
        // The sidebar's icon of the first, drawn all along, in the size the
        // cards are drawn in (as at a scale below 100 %).
        let px = 256;
        let start = Instant::now();
        while {
            cache.poll(&ctx);
            cache.item_icon(&names[0], px).is_none()
        } {
            assert!(start.elapsed() < Duration::from_secs(20), "the sidebar's icon is never made");
            std::thread::sleep(Duration::from_millis(20));
        }
        // Each dragged in turn (12 cards of 256 px take 3 MB, more than the
        // limit), as `draw_drag` asks for the card and the image handed to
        // Windows every frame; the sidebar's icon is drawn too.
        for name in &names {
            let start = Instant::now();
            let mut shown = 0;
            while shown < 30 {
                cache.poll(&ctx);
                let _ = cache.item_pixels(name, px);
                let card = cache.drag_icon(name, px);
                assert!(shown == 0 || card.is_some(), "the card of {name} flickers");
                assert!(cache.item_icon(&names[0], px).is_some(), "the sidebar's icon is let go of");
                if card.is_some() {
                    shown += 1;
                } else {
                    assert!(start.elapsed() < Duration::from_secs(20), "the card of {name} is never made");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let held: usize = cache.textures.iter().filter(|(k, _)| k.0 != IconKey::Item(name.clone(), 0) && k.0 != IconKey::Item(names[0].clone(), 0)).filter_map(|(_, t)| t.as_ref()).map(|t| t.size()[0] * t.size()[1] * 4).sum();
            assert!(held <= cache.limit, "after {name}: {held} bytes of cards not drawn are kept");
        }
        assert_eq!(cache.icons_kept_for_good(), Vec::<u32>::new(), "none is kept for good");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn icons_of_each_item_are_let_go_of_once_not_drawn_beyond_the_limit() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        // Room for 16 icons of 32 px (16 pt at 125 %).
        let px = 32;
        cache.limit = 16 * px as usize * px as usize * 4;
        let dir = std::env::temp_dir().join(format!("filer_icons_items_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let entry = |name: &str| {
            let p = dir.join(name);
            if name.ends_with('d') {
                std::fs::create_dir_all(&p).unwrap();
            } else {
                std::fs::write(&p, "x").unwrap();
            }
            let md = std::fs::metadata(&p).unwrap();
            Entry::from_metadata(p, &md)
        };
        // Programs, each with an icon of its own: the paths a palette, a
        // menu or a listing shows one after another.
        let items: Vec<Entry> = (0..48).map(|i| entry(&format!("p{i:02}.exe"))).collect();
        // Icons shared by many items: a file type's and a folder's.
        let shared = [entry("a.txt"), entry("sub.d")];
        let sidebar = items[0].path.to_string_lossy().into_owned();
        let start = Instant::now();
        while {
            cache.poll(&ctx);
            let s = shared.iter().filter(|e| cache.entry_icon(e, px).is_some()).count();
            cache.item_icon(&sidebar, px).is_none() || s < shared.len()
        } {
            assert!(start.elapsed() < Duration::from_secs(20), "the first icons are never made");
            std::thread::sleep(Duration::from_millis(20));
        }
        let shared_asked = cache.asked().iter().filter(|(k, _)| matches!(k, IconKey::Ext(_) | IconKey::Dir)).count();
        // Each shown in turn for a while (as the listing's 16 pt icon, or
        // in a menu), the sidebar's drawn all along.
        for (i, e) in items.iter().enumerate().skip(1) {
            let name = e.path.to_string_lossy().into_owned();
            let start = Instant::now();
            let mut shown = 0;
            while shown < 5 {
                cache.poll(&ctx);
                assert!(cache.item_icon(&sidebar, px).is_some(), "the sidebar's icon is let go of while drawn");
                let tex = if i % 2 == 0 { cache.item_icon(&name, px) } else { cache.entry_icon(e, px) };
                assert!(shown == 0 || tex.is_some(), "the icon of {name} flickers");
                if tex.is_some() {
                    shown += 1;
                } else {
                    assert!(start.elapsed() < Duration::from_secs(20), "the icon of {name} is never made");
                    std::thread::sleep(Duration::from_millis(20));
                }
            }
            let held: usize = cache
                .textures
                .iter()
                .filter(|(k, _)| matches!(&k.0, IconKey::Item(s, _) if *s != name && *s != sidebar))
                .filter_map(|(_, t)| t.as_ref())
                .map(|t| t.size()[0] * t.size()[1] * 4)
                .sum();
            assert!(held <= cache.limit, "after {name}: {held} bytes of icons not drawn are kept");
        }
        // The shared icons are kept: not made again.
        cache.poll(&ctx);
        assert!(shared.iter().all(|e| cache.entry_icon(e, px).is_some()), "a shared icon is let go of");
        assert_eq!(cache.asked().iter().filter(|(k, _)| matches!(k, IconKey::Ext(_) | IconKey::Dir)).count(), shared_asked);
        // One let go of comes back once drawn again, and stays.
        let first = items[2].path.to_string_lossy().into_owned();
        assert!(!cache.textures.contains_key(&(IconKey::Item(first.clone(), 0), px)), "the first shown is kept");
        let start = Instant::now();
        let mut shown = 0;
        while shown < 30 {
            cache.poll(&ctx);
            let tex = cache.item_icon(&first, px);
            assert!(shown == 0 || tex.is_some(), "the icon of {first} flickers once made again");
            if tex.is_some() {
                shown += 1;
            } else {
                assert!(start.elapsed() < Duration::from_secs(20), "the icon of {first} is never made again");
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlay_states_of_paths_not_drawn_are_let_go_of_beyond_the_limit() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        // The test answers in place of the overlay handlers.
        cache.overlays.close();
        let answer = |cache: &IconCache, path: &std::path::Path, i: u8| {
            cache.overlay_index.lock().unwrap().answer(path, i);
        };
        // The paths asked since last taken, as a worker takes them.
        let take = |cache: &IconCache| -> Vec<PathBuf> {
            let jobs: Vec<Job> = cache.overlays.items.lock().unwrap().drain(..).collect();
            jobs.into_iter().filter_map(|j| if let Job::OverlayIndex(p) = j { Some(p) } else { None }).collect()
        };
        let entry = |i: usize| Entry::share(PathBuf::from(format!(r"C:\nowhere\{i:05}")));
        // One drawn all along (the sidebar's, or a row kept on screen).
        let kept = Entry::share(PathBuf::from(r"C:\nowhere\kept"));
        cache.poll(&ctx);
        assert!(cache.overlay(&kept, 32).is_none());
        assert_eq!(take(&cache), vec![kept.path.clone()]);
        answer(&cache, &kept.path, 2);
        // Folders of 100 rows shown one after another, each for a frame;
        // every other row answered, the others still being asked.
        let rows = 100;
        for page in 0..3 * OVERLAYS_KEPT / rows {
            cache.poll(&ctx);
            let _ = cache.overlay(&kept, 32);
            for i in page * rows..(page + 1) * rows {
                let _ = cache.overlay(&entry(i), 32);
            }
            let asked = take(&cache);
            assert_eq!(asked.len(), rows, "the one drawn is asked again, or a row is not asked");
            for (n, path) in asked.iter().enumerate() {
                if n % 2 == 0 {
                    answer(&cache, path, 3);
                }
            }
            let kept_states = cache.overlay_index.lock().unwrap().states.len();
            assert!(kept_states <= OVERLAYS_KEPT + 2 * rows, "after {} paths: {} overlay states are kept", (page + 1) * rows, kept_states);
            assert_eq!(cache.overlay_state(&kept.path), Some((2, false)), "the state of the one drawn is let go of");
        }
        // One let go of is asked again once drawn, and its overlay drawn.
        let first = entry(0);
        assert_eq!(cache.overlay_state(&first.path), None, "the first shown is kept");
        cache.poll(&ctx);
        assert!(cache.overlay(&first, 32).is_none());
        assert_eq!(take(&cache), vec![first.path.clone()], "not asked again");
        answer(&cache, &first.path, 3);
        cache.poll(&ctx);
        let _ = cache.overlay(&first, 32);
        assert_eq!(cache.overlay_state(&first.path), Some((3, false)));
        assert!(cache.asked().contains(&(IconKey::Overlay(3), 32)), "its overlay is not drawn");
        // An answer for one let go of while asked is not kept.
        let late = entry(1);
        assert_eq!(cache.overlay_state(&late.path), None);
        answer(&cache, &late.path, 3);
        cache.poll(&ctx);
        assert_eq!(cache.overlay_state(&late.path), None, "an answer for one let go of is kept");
    }

    #[test]
    fn overlays_on_screen_are_asked_again_undrawn_and_a_frame_asked_for_only_as_one_changes() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let ttl = Duration::from_millis(200);
        cache.overlay_index.lock().unwrap().ttl = ttl;
        let row = Entry::share(PathBuf::from(format!(r"C:\nowhere\overlay_{}", std::process::id())));
        // The overlay the handlers give the row, and how many times they
        // were asked.
        let tell = |i: u8| {
            let mut told = TOLD_OVERLAYS.lock().unwrap();
            match told.iter_mut().find(|t| t.0 == row.path) {
                Some(t) => t.1 = i,
                None => told.push((row.path.clone(), i, 0)),
            }
        };
        let asked = || TOLD_OVERLAYS.lock().unwrap().iter().find(|t| t.0 == row.path).map_or(0, |t| t.2);
        let draw_asked = || {
            for _ in 0..4 {
                if ctx.has_requested_repaint() {
                    let _ = ctx.run(egui::RawInput::default(), |_| {});
                }
            }
        };
        // The first frames of the window (a new one asks for two).
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        draw_asked();
        tell(0);
        // Drawn by the listing, and answered.
        cache.poll(&ctx);
        assert!(cache.overlay(&row, 32).is_none());
        let start = Instant::now();
        while cache.overlay_state(&row.path) != Some((0, false)) {
            assert!(start.elapsed() < Duration::from_secs(5), "never answered");
            std::thread::sleep(Duration::from_millis(10));
        }
        draw_asked();
        // Left alone (nothing drawn): asked again all the while, the same
        // overlay asking for no frame.
        let before = asked();
        std::thread::sleep(ttl * 5);
        let alone = asked() - before;
        assert!(alone >= 2, "asked {alone} times in {:?} undrawn", ttl * 5);
        assert!(!ctx.has_requested_repaint(), "the same overlay asks for a frame");
        // Another overlay (the file changed in the repository): a frame is
        // asked for undrawn, and the overlay taken.
        tell(3);
        let start = Instant::now();
        while !ctx.has_requested_repaint() {
            assert!(start.elapsed() < ttl * 10, "no frame asked for the overlay changed");
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(cache.overlay_state(&row.path), Some((3, false)));
        draw_asked();
        // No longer drawn (two frames without it): no longer asked.
        cache.poll(&ctx);
        cache.poll(&ctx);
        std::thread::sleep(ttl * 2);
        let before = asked();
        std::thread::sleep(ttl * 5);
        assert_eq!(asked(), before, "asked though no longer drawn");
        TOLD_OVERLAYS.lock().unwrap().retain(|t| t.0 != row.path);
    }

    #[test]
    fn an_image_given_none_asks_for_a_frame_as_it_is_to_be_asked_again() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        shell::com_init();
        let ctx = egui::Context::default();
        let mut cache = IconCache::new(&ctx);
        let wait = Duration::from_millis(400);
        cache.retry_wait = wait;
        // The test answers in place of the icon worker.
        cache.icons.close();
        let item = r"C:\nowhere\gone_again.exe";
        let answer_none = |cache: &IconCache| {
            let jobs: Vec<Job> = cache.icons.items.lock().unwrap().drain(..).collect();
            assert_eq!(jobs.len(), 1, "asked {} times", jobs.len());
            if let Some(Job::Image { key, let_go, .. }) = jobs.into_iter().next() {
                cache.answers.send(Done::Image(key, None, let_go)).unwrap();
            }
        };
        // A frame of the window, drawing the icon or not: the delay it asks
        // for the next.
        let frame = |cache: &mut IconCache, drawn: bool| {
            ctx.run(egui::RawInput::default(), |ctx| {
                cache.poll(ctx);
                if drawn {
                    let _ = cache.item_icon(item, 32);
                }
            })
            .viewport_output[&egui::ViewportId::ROOT]
                .repaint_delay
        };
        frame(&mut cache, true);
        answer_none(&cache);
        // Given none: a frame asked for as it is to be asked again (nothing
        // else draws meanwhile), not before, and asked again in it.
        let delay = frame(&mut cache, true);
        assert!(delay > wait / 2 && delay <= wait + RETRY_FRAME_LATE, "the next frame is asked for in {delay:?}");
        std::thread::sleep(delay);
        frame(&mut cache, true);
        answer_none(&cache);
        // Given none again and no longer drawn (two frames without it): no
        // frame asked for it.
        frame(&mut cache, false);
        assert_eq!(frame(&mut cache, false), Duration::MAX, "a frame asked for one no longer drawn");
        // Drawn again once it is time: asked again.
        std::thread::sleep(wait * 2 + RETRY_FRAME_LATE);
        assert_eq!(cache.asked().len(), 2);
        frame(&mut cache, true);
        answer_none(&cache);
        assert_eq!(cache.asked().len(), 3);
    }

    #[test]
    fn another_file_under_the_same_name_gets_another_stamp() {
        let path = std::path::PathBuf::from(r"C:\x\a.png");
        let mut a = Entry::share(path.clone());
        a.size = 1700;
        a.modified = Some(std::time::UNIX_EPOCH + Duration::from_secs(1_000));
        let mut b = a.clone();
        b.modified = Some(std::time::UNIX_EPOCH + Duration::from_secs(2_000));
        assert_eq!(stamp(&a), stamp(&a.clone()));
        assert_ne!(stamp(&a), stamp(&b));
    }
}
