//! Asynchronous shell icon / thumbnail cache. Worker threads talk to COM and
//! hand pixels back; textures are created on the UI thread.

use crate::fsutil::Entry;
use crate::shell;
use egui::{ColorImage, TextureHandle, TextureId, TextureOptions};
use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Condvar, Mutex};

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
}

type Key = (IconKey, u32);

struct Req {
    key: Key,
    source: String,
    thumb: bool,
    need_alpha: bool,
}

/// LIFO queue: the most recently requested (= currently visible) items first.
#[derive(Default)]
struct Queue {
    items: Mutex<Vec<Req>>,
    cv: Condvar,
}

impl Queue {
    fn push(&self, r: Req) {
        let mut q = self.items.lock().unwrap();
        q.push(r);
        if q.len() > 4000 {
            q.drain(..2000);
        }
        self.cv.notify_one();
    }

    fn pop(&self) -> Req {
        let mut q = self.items.lock().unwrap();
        loop {
            if let Some(r) = q.pop() {
                return r;
            }
            q = self.cv.wait(q).unwrap();
        }
    }
}

pub struct IconCache {
    textures: HashMap<Key, Option<TextureHandle>>,
    icons: Arc<Queue>,
    thumbs: Arc<Queue>,
    rx: Receiver<(Key, Option<shell::Image>)>,
    thumb_count: usize,
}

const PER_ITEM_EXT: &[&str] = &[
    "exe", "ico", "lnk", "url", "cur", "ani", "msc", "scr", "cpl", "appref-ms", "website",
];

impl IconCache {
    pub fn new(ctx: &egui::Context) -> Self {
        let (tx, rx) = channel();
        let icons = Arc::new(Queue::default());
        let thumbs = Arc::new(Queue::default());
        spawn_worker(icons.clone(), tx.clone(), ctx.clone());
        for _ in 0..2 {
            spawn_worker(thumbs.clone(), tx.clone(), ctx.clone());
        }
        Self {
            textures: HashMap::new(),
            icons,
            thumbs,
            rx,
            thumb_count: 0,
        }
    }

    /// Moves finished images into textures. Call once per frame.
    pub fn poll(&mut self, ctx: &egui::Context) {
        while let Ok((key, img)) = self.rx.try_recv() {
            let tex = img.map(|img| {
                let color = ColorImage::from_rgba_premultiplied([img.width, img.height], &img.rgba);
                ctx.load_texture(format!("icon-{key:?}"), color, TextureOptions::LINEAR)
            });
            if matches!(key.0, IconKey::Thumb(_)) {
                self.thumb_count += 1;
            }
            self.textures.insert(key, tex);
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
        self.textures.insert(k.clone(), None);
        let req = Req {
            key: k,
            source: source.to_string(),
            thumb,
            need_alpha,
        };
        if thumb {
            self.thumbs.push(req);
        } else {
            self.icons.push(req);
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

    pub fn clear(&mut self) {
        self.textures.clear();
        self.thumb_count = 0;
    }
}

fn spawn_worker(queue: Arc<Queue>, tx: Sender<(Key, Option<shell::Image>)>, ctx: egui::Context) {
    std::thread::spawn(move || {
        shell::com_init();
        loop {
            let req = queue.pop();
            let img = shell::item_image(&req.source, req.key.1, req.thumb, req.need_alpha);
            if tx.send((req.key, img)).is_err() {
                return;
            }
            ctx.request_repaint();
        }
    });
}

pub fn this_pc_parsing_name() -> &'static str {
    "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}"
}

pub fn recycle_bin_parsing_name() -> &'static str {
    "::{645FF040-5081-101B-9F08-00AA002F954E}"
}
