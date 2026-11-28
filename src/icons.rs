//! Asynchronous shell icon / thumbnail / overlay cache. Worker threads talk
//! to COM and hand pixels back; textures are created on the UI thread.

use crate::fsutil::Entry;
use crate::shell;
use egui::{ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum IconKey {
    /// Icon shared by every file with this (lower-case) extension.
    Ext(String),
    /// Generic folder icon.
    Dir,
    /// Icon specific to one item (executables, shortcuts, custom folders, drives).
    Item(String),
    /// Thumbnail (falls back to the icon when no thumbnail handler exists).
    Thumb(String),
    /// Overlay image of the system image list (1-based overlay index).
    Overlay(u8),
}

type Key = (IconKey, u32);

enum Job {
    Image { key: Key, source: String, thumb: bool, need_alpha: bool },
    OverlayIndex(PathBuf),
}

enum Done {
    Image(Key, Option<shell::Image>),
    OverlayIndex(PathBuf, u8),
}

/// LIFO queue: the most recently requested (= currently visible) items first.
#[derive(Default)]
struct Queue {
    items: Mutex<Vec<Job>>,
    cv: Condvar,
    closed: std::sync::atomic::AtomicBool,
}

impl Queue {
    fn push(&self, r: Job) {
        let mut q = self.items.lock().unwrap();
        q.push(r);
        if q.len() > 4000 {
            q.drain(..2000);
        }
        self.cv.notify_one();
    }

    /// Next job; `None` once the cache is gone and the worker should end.
    fn pop(&self) -> Option<Job> {
        let mut q = self.items.lock().unwrap();
        loop {
            if self.closed.load(std::sync::atomic::Ordering::SeqCst) {
                return None;
            }
            if let Some(r) = q.pop() {
                return Some(r);
            }
            q = self.cv.wait(q).unwrap();
        }
    }

    fn close(&self) {
        let _q = self.items.lock().unwrap();
        self.closed.store(true, std::sync::atomic::Ordering::SeqCst);
        self.cv.notify_all();
    }
}

/// How long an overlay state is trusted before it is asked again (version
/// control caches such as TGitCache fill in folder states asynchronously).
const OVERLAY_TTL: Duration = Duration::from_secs(8);

pub struct IconCache {
    textures: HashMap<Key, Option<TextureHandle>>,
    icons: Arc<Queue>,
    thumbs: Arc<Queue>,
    overlays: Arc<Queue>,
    rx: Receiver<Done>,
    thumb_count: usize,
    overlay_index: HashMap<PathBuf, (u8, Instant, bool)>,
}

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
            thumb_count: 0,
            overlay_index: HashMap::new(),
        }
    }

    /// Moves finished work into the caches. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok(done) = self.rx.try_recv() {
            match done {
                Done::Image(key, img) => {
                    let tex = img.map(|img| texture(ctx, &format!("icon-{key:?}"), &img));
                    if matches!(key.0, IconKey::Thumb(_)) {
                        self.thumb_count += 1;
                    }
                    self.textures.insert(key, tex);
                }
                Done::OverlayIndex(path, i) => {
                    self.overlay_index.insert(path, (i, Instant::now(), false));
                }
            }
        }
        if self.thumb_count > 1500 {
            self.textures.retain(|k, _| !matches!(k.0, IconKey::Thumb(_)));
            self.thumb_count = 0;
        }
    }

    fn get(&mut self, key: IconKey, px: u32, source: &str) -> Option<TextureId> {
        self.get_ex(key, px, source, false)
    }

    fn get_ex(&mut self, key: IconKey, px: u32, source: &str, need_alpha: bool) -> Option<TextureId> {
        let k = (key, px);
        if let Some(t) = self.textures.get(&k) {
            return t.as_ref().map(|t| t.id());
        }
        let thumb = matches!(k.0, IconKey::Thumb(_));
        let overlay = matches!(k.0, IconKey::Overlay(_));
        self.textures.insert(k.clone(), None);
        let job = Job::Image { key: k, source: source.to_string(), thumb, need_alpha };
        if thumb {
            self.thumbs.push(job);
        } else if overlay {
            self.overlays.push(job);
        } else {
            self.icons.push(job);
        }
        None
    }

    /// Small icon for a list entry.
    pub fn entry_icon(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        let source = e.path.to_string_lossy();
        let key = if e.drive.is_some() || e.custom_icon {
            IconKey::Item(source.to_string())
        } else if e.is_dir {
            IconKey::Dir
        } else if PER_ITEM_EXT.contains(&e.ext.as_str()) {
            IconKey::Item(source.to_string())
        } else {
            IconKey::Ext(e.ext.clone())
        };
        self.get(key, px, &source)
    }

    /// Thumbnail for icon views (images, videos, documents, folders).
    pub fn entry_thumb(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        let source = e.path.to_string_lossy();
        let bucket = px.next_power_of_two().clamp(32, 256);
        self.get_ex(IconKey::Thumb(source.to_string()), bucket, &source, e.is_dir)
    }

    /// Icon of any shell item (path or `::{CLSID}` parsing name).
    pub fn item_icon(&mut self, parsing_name: &str, px: u32) -> Option<TextureId> {
        self.get(IconKey::Item(parsing_name.to_string()), px, parsing_name)
    }

    /// Overlay (e.g. TortoiseGit state) to draw on top of an entry's icon.
    pub fn overlay(&mut self, e: &Entry, px: u32) -> Option<TextureId> {
        if e.drive.is_some() {
            return None;
        }
        let index = match self.overlay_index.get_mut(&e.path) {
            Some((i, at, pending)) => {
                if !*pending && at.elapsed() > OVERLAY_TTL {
                    *pending = true;
                    self.overlays.push(Job::OverlayIndex(e.path.clone()));
                }
                *i
            }
            None => {
                self.overlay_index.insert(e.path.clone(), (0, Instant::now(), true));
                self.overlays.push(Job::OverlayIndex(e.path.clone()));
                0
            }
        };
        if index == 0 {
            return None;
        }
        let bucket = px.next_power_of_two().clamp(16, 256);
        self.get(IconKey::Overlay(index), bucket, "")
    }

    pub fn clear(&mut self) {
        self.textures.clear();
        self.overlay_index.clear();
        self.thumb_count = 0;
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

pub fn texture(ctx: &egui::Context, name: &str, img: &shell::Image) -> TextureHandle {
    let color = ColorImage::from_rgba_premultiplied([img.width, img.height], &img.rgba);
    ctx.load_texture(name, color, TextureOptions::LINEAR)
}

fn spawn_worker(queue: Arc<Queue>, tx: Sender<Done>, ctx: egui::Context) {
    std::thread::spawn(move || {
        shell::com_init();
        // Overlay handlers are COM objects bound to this thread; load lazily.
        let mut overlays: Option<shell::Overlays> = None;
        while let Some(job) = queue.pop() {
            let done = match job {
                Job::Image { key, source, thumb, need_alpha } => {
                    let img = match key.0 {
                        IconKey::Overlay(i) => overlays.get_or_insert_with(shell::Overlays::load).image(i, key.1),
                        _ => shell::item_image(&source, key.1, thumb, need_alpha),
                    };
                    Done::Image(key, img)
                }
                Job::OverlayIndex(path) => {
                    let i = overlays.get_or_insert_with(shell::Overlays::load).index_for(&path.to_string_lossy());
                    Done::OverlayIndex(path, i)
                }
            };
            if tx.send(done).is_err() {
                break;
            }
            ctx.request_repaint();
        }
        // Some overlay handlers (e.g. the PS4 SDK's OrbisNeighborhood) crash
        // on their own thread once released, so they live until exit.
        std::mem::forget(overlays);
    });
}

pub fn this_pc_parsing_name() -> &'static str {
    "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
}

pub fn recycle_bin_parsing_name() -> &'static str {
    "::{645FF040-5081-101B-9F08-00AA002F954E}"
}
