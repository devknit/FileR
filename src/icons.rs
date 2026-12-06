//! Asynchronous shell icon / thumbnail / overlay cache. Worker threads talk
//! to COM and hand pixels back; textures are created on the UI thread.

use crate::fsutil::Entry;
use crate::settings::{Thumbnails, CACHE_MB_MAX, CACHE_MB_MIN};
use crate::shell;
use egui::{ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::HashMap;
use std::path::PathBuf;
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
}

type Key = (IconKey, u32);

enum Job {
    /// `let_go`: the image may be let go of once not drawn (see `trim`).
    Image { key: Key, source: String, thumb: bool, let_go: bool },
    OverlayIndex(PathBuf),
}

enum Done {
    Image(Key, Option<shell::Image>, bool),
    OverlayIndex(PathBuf, u8),
}

/// LIFO queue: the most recently requested (= currently visible) items first.
#[derive(Default)]
struct Queue {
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
        let mut q = self.items.lock().unwrap();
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
        self.items.lock().unwrap().pop()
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
    /// Overlay state of each path drawn: the overlay (0 for none), when it
    /// was asked, whether it is being asked, and the frame it was last drawn
    /// in (see `trim_overlays`).
    overlay_index: HashMap<PathBuf, (u8, Instant, bool, u64)>,
    /// Pixels of the icons asked for with `item_pixels` (`None` until made,
    /// or when there is none).
    pixels: HashMap<Key, Option<Arc<shell::Image>>>,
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
        spawn_worker(icons.clone(), tx.clone(), ctx.clone());
        spawn_worker(overlays.clone(), tx.clone(), ctx.clone());
        for _ in 0..2 {
            spawn_worker(thumbs.clone(), tx.clone(), ctx.clone());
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
            overlay_index: HashMap::new(),
            pixels: HashMap::new(),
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
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Image(key, img, let_go) => {
                    let img = img.map(Arc::new);
                    if let Some(kept) = self.pixels.get_mut(&key) {
                        *kept = img.clone();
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
                Done::OverlayIndex(path, i) => {
                    // Not for one let go of meanwhile: asked again once drawn.
                    if let Some(s) = self.overlay_index.get_mut(&path) {
                        *s = (i, Instant::now(), false, s.3);
                    }
                }
            }
        }
        self.trim();
        self.trim_overlays();
    }

    /// Lets go of the overlay states of the paths drawn longest ago once
    /// there are more than `OVERLAYS_KEPT` (with some room, so this does not
    /// run every frame). Those on screen now are kept.
    fn trim_overlays(&mut self) {
        if self.overlay_index.len() <= OVERLAYS_KEPT {
            return;
        }
        let mut by_age: Vec<(u64, PathBuf)> = self.overlay_index.iter().filter(|(_, s)| s.3 + 1 < self.frame).map(|(p, s)| (s.3, p.clone())).collect();
        by_age.sort_by_key(|(f, _)| *f);
        let over = self.overlay_index.len() - OVERLAYS_KEPT / 10 * 9;
        for (_, p) in by_age.into_iter().take(over) {
            self.overlay_index.remove(&p);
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
        if let Some(t) = self.textures.get(&k) {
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
                Job::OverlayIndex(path) => match self.overlay_index.get(&path) {
                    Some((0, _, true, _)) => {
                        self.overlay_index.remove(&path);
                    }
                    Some(_) => {
                        if let Some(e) = self.overlay_index.get_mut(&path) {
                            e.2 = false;
                        }
                    }
                    None => {}
                },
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
        if !allowed {
            return None;
        }
        let source = e.path.to_string_lossy();
        self.get(IconKey::Thumb(source.to_string(), stamp(e)), thumb_bucket(px), &source, true)
    }

    /// Icon of any shell item (path or `::{CLSID}` parsing name): one for
    /// each item ever shown, so let go of as thumbnails are once not drawn.
    pub fn item_icon(&mut self, parsing_name: &str, px: u32) -> Option<TextureId> {
        self.get(IconKey::Item(parsing_name.to_string(), 0), px, parsing_name, false)
    }

    /// Icon of a dragged item, on the card under the pointer: one for each
    /// item ever dragged, so let go of as thumbnails are once not drawn.
    pub fn drag_icon(&mut self, parsing_name: &str, px: u32) -> Option<TextureId> {
        self.get(IconKey::Item(parsing_name.to_string(), 0), px, parsing_name, true)
    }

    /// Pixels of the icon `drag_icon` gives, for handing to Windows (the
    /// image of files dragged out of the window). Made by the workers as
    /// the texture is, never on this thread: `None` until then.
    pub fn item_pixels(&mut self, parsing_name: &str, px: u32) -> Option<Arc<shell::Image>> {
        let k = (IconKey::Item(parsing_name.to_string(), 0), px);
        if let Some(kept) = self.pixels.get(&k) {
            return kept.clone();
        }
        if self.pixels.len() >= PIXELS_KEPT {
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
        if e.drive.is_some() {
            return None;
        }
        let index = match self.overlay_index.get_mut(&e.path) {
            Some((i, at, pending, drawn)) => {
                let i = *i;
                *drawn = self.frame;
                if !*pending && at.elapsed() > OVERLAY_TTL {
                    *pending = true;
                    let dropped = self.overlays.push(Job::OverlayIndex(e.path.clone()));
                    self.forget(dropped);
                }
                i
            }
            None => {
                self.overlay_index.insert(e.path.clone(), (0, Instant::now(), true, self.frame));
                let dropped = self.overlays.push(Job::OverlayIndex(e.path.clone()));
                self.forget(dropped);
                0
            }
        };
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
        self.overlay_index.get(path).map(|s| (s.0, s.2))
    }

    /// How many images are asked for and not made yet.
    #[cfg(test)]
    pub(crate) fn being_made(&self) -> usize {
        self.textures.values().filter(|t| t.is_none()).count()
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.overlay_index.clear();
        self.thumb_use.clear();
        self.thumb_bytes = 0;
        self.local.clear();
        self.pixels.clear();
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

pub fn texture(ctx: &egui::Context, name: &str, img: &shell::Image) -> TextureHandle {
    let color = ColorImage::from_rgba_premultiplied([img.width, img.height], &img.rgba);
    ctx.load_texture(name, color, TextureOptions::LINEAR)
}

/// A worker taking from `queue`, on a thread of `shell::on_sta` (it never
/// ends; once the cache is gone, it takes other work).
fn spawn_worker(queue: Arc<Queue>, tx: Sender<Done>, ctx: egui::Context) {
    queue.workers.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    shell::on_sta(Some(queue.wake.clone()), move || {
        // Overlay handlers are COM objects bound to this thread; load lazily.
        let mut overlays: Option<shell::Overlays> = None;
        move || {
            let mut gone = false;
            while let Some(job) = queue.pop() {
                // A job that panics (a thumbnail handler falling over a
                // broken file) gives nothing, and the worker goes on.
                let failed = match &job {
                    Job::Image { key, let_go, .. } => Done::Image(key.clone(), None, *let_go),
                    Job::OverlayIndex(path) => Done::OverlayIndex(path.clone(), 0),
                };
                let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| match job {
                    Job::Image { key, source, thumb, let_go } => {
                        let img = match key.0 {
                            IconKey::Overlay(i) => overlays.get_or_insert_with(shell::Overlays::load).image(i, key.1),
                            _ => shell::item_image(&source, key.1, thumb),
                        };
                        Done::Image(key, img, let_go)
                    }
                    Job::OverlayIndex(path) => {
                        let i = overlays.get_or_insert_with(shell::Overlays::load).index_for(&path.to_string_lossy());
                        Done::OverlayIndex(path, i)
                    }
                }))
                .unwrap_or(failed);
                if tx.send(done).is_err() {
                    gone = true;
                    break;
                }
                ctx.request_repaint();
                shell::pump_messages();
            }
            if gone || queue.closed.load(std::sync::atomic::Ordering::SeqCst) {
                // Some overlay handlers (e.g. the PS4 SDK's OrbisNeighborhood)
                // crash on their own thread once released, so they live until
                // exit.
                std::mem::forget(overlays.take());
                return shell::Next::Done;
            }
            shell::Next::Wait(None)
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
        let answer = |cache: &IconCache, path: &std::path::Path, i: u8| cache.answers.send(Done::OverlayIndex(path.to_path_buf(), i)).unwrap();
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
            assert!(cache.overlay_index.len() <= OVERLAYS_KEPT + 2 * rows, "after {} paths: {} overlay states are kept", (page + 1) * rows, cache.overlay_index.len());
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
