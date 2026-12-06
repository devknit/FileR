//! Images in Markdown previews (`file://` URIs): read and decoded off the UI
//! thread, made no larger than a texture can be (a larger one would stop the
//! app when uploaded) nor than `PIXEL_BUDGET`, and forgotten, textures and
//! all, when no document shown refers to them any more.

use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, Context};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// The most pixels an image is kept at (64 MB as RGBA): enough for the
/// width a preview shows it at.
const PIXEL_BUDGET: u64 = 16 * 1024 * 1024;

const SCHEME: &str = "file://";

enum Entry {
    /// Waiting to be read and decoded.
    Queued,
    /// Decoded, until taken (as a texture).
    Ready(Arc<ColorImage>),
    Failed(String),
}

fn entries() -> MutexGuard<'static, HashMap<String, Entry>> {
    static ENTRIES: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
    ENTRIES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// How many documents shown refer to each image (by the URI they use).
fn users() -> MutexGuard<'static, HashMap<String, usize>> {
    static USERS: OnceLock<Mutex<HashMap<String, usize>>> = OnceLock::new();
    USERS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The URI without the frame egui adds to GIF and WebP ones (`#0`): the
/// image is the same.
fn without_frame(uri: &str) -> &str {
    egui::decode_animated_image_uri(uri).map_or(uri, |(uri, _)| uri)
}

/// The file a `file://` URI names.
fn file_path(uri: &str) -> Option<PathBuf> {
    uri.strip_prefix(SCHEME).map(|p| PathBuf::from(p.trim_start_matches('/')))
}

/// A file whose extension says it is not an image `image` reads (an SVG).
fn unsupported_file(path: &std::path::Path) -> bool {
    let Some(ext) = path.extension() else { return false };
    let ext = ext.to_string_lossy().to_lowercase();
    !image::ImageFormat::all().filter(image::ImageFormat::reading_enabled).flat_map(image::ImageFormat::extensions_str).any(|e| *e == ext)
}

/// The size an image `w`×`h` is kept at: within `max_side` each way and
/// `PIXEL_BUDGET` in all, in its proportions.
pub fn fit(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    let (wf, hf, side) = (f64::from(w.max(1)), f64::from(h.max(1)), f64::from(max_side.max(1)));
    let scale = (side / wf).min(side / hf).min((PIXEL_BUDGET as f64 / (wf * hf)).sqrt());
    if scale >= 1.0 {
        return (w, h);
    }
    let side = |n: f64| ((n * scale).round() as u32).clamp(1, max_side.max(1));
    (side(wf), side(hf))
}

/// `bytes` decoded, at the size `fit` gives.
pub fn decode(bytes: &[u8], max_side: u32) -> Result<ColorImage, String> {
    let img = image::load_from_memory(bytes).map_err(|e| e.to_string())?;
    let (w, h) = fit(img.width(), img.height(), max_side);
    let img = if (w, h) == (img.width(), img.height()) { img } else { img.resize_exact(w, h, image::imageops::FilterType::Triangle) };
    let rgba = img.to_rgba8();
    Ok(ColorImage::from_rgba_unmultiplied([rgba.width() as usize, rgba.height() as usize], rgba.as_raw()))
}

/// Whether `uri` is still wanted (asked for and not forgotten since).
fn queued(uri: &str) -> bool {
    matches!(entries().get(uri), Some(Entry::Queued))
}

/// Holds the worker before each job while a test has it.
#[cfg(test)]
pub(super) static GATE: Mutex<()> = Mutex::new(());

struct Job {
    uri: String,
    path: PathBuf,
    max_side: u32,
    ctx: Context,
}

fn work(job: Job) {
    #[cfg(test)]
    drop(GATE.lock());
    if !queued(&job.uri) {
        return;
    }
    let read = std::fs::read(&job.path).map_err(|e| e.to_string());
    if !queued(&job.uri) {
        return;
    }
    let decoded = read.and_then(|bytes| match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(&bytes, job.max_side))) {
        Ok(r) => r,
        Err(_) => Err("the image could not be decoded".into()),
    });
    let mut map = entries();
    // Forgotten meanwhile: dropped here, not kept for no one.
    if matches!(map.get(&job.uri), Some(Entry::Queued)) {
        map.insert(job.uri, decoded.map_or_else(Entry::Failed, |img| Entry::Ready(Arc::new(img))));
    }
    drop(map);
    job.ctx.request_repaint();
}

/// Reads and decodes the images asked for, one at a time, in turn; those
/// forgotten while waiting are not.
fn worker() -> &'static Mutex<Sender<Job>> {
    static WORKER: OnceLock<Mutex<Sender<Job>>> = OnceLock::new();
    WORKER.get_or_init(|| {
        let (tx, rx) = channel::<Job>();
        std::thread::Builder::new()
            .name("markdown images".into())
            .spawn(move || {
                for job in rx {
                    work(job);
                }
            })
            .expect("markdown image thread");
        Mutex::new(tx)
    })
}

/// The image loader of Markdown previews.
#[derive(Default)]
pub struct Loader;

impl Loader {
    pub const ID: &'static str = egui::generate_loader_id!(Loader);
}

impl ImageLoader for Loader {
    fn id(&self) -> &str {
        Self::ID
    }

    fn load(&self, ctx: &Context, uri: &str, _: SizeHint) -> ImageLoadResult {
        let uri = without_frame(uri);
        let Some(path) = file_path(uri) else { return Err(LoadError::NotSupported) };
        if unsupported_file(&path) {
            return Err(LoadError::NotSupported);
        }
        let mut map = entries();
        match map.get(uri) {
            Some(Entry::Ready(_)) => {
                // Taken once: the texture made from it is kept instead.
                let Some(Entry::Ready(image)) = map.remove(uri) else { unreachable!() };
                Ok(ImagePoll::Ready { image })
            }
            Some(Entry::Failed(e)) => Err(LoadError::Loading(e.clone())),
            Some(Entry::Queued) => Ok(ImagePoll::Pending { size: None }),
            None => {
                map.insert(uri.to_string(), Entry::Queued);
                drop(map);
                let max_side = ctx.input(|i| i.max_texture_side).max(1) as u32;
                let job = Job { uri: uri.to_string(), path, max_side, ctx: ctx.clone() };
                let _ = worker().lock().unwrap_or_else(|e| e.into_inner()).send(job);
                Ok(ImagePoll::Pending { size: None })
            }
        }
    }

    fn forget(&self, uri: &str) {
        entries().remove(without_frame(uri));
    }

    fn forget_all(&self) {
        entries().clear();
    }

    fn byte_size(&self) -> usize {
        entries()
            .values()
            .map(|e| match e {
                Entry::Ready(img) => img.pixels.len() * std::mem::size_of::<egui::Color32>(),
                _ => 0,
            })
            .sum()
    }
}

/// The images a document shown refers to, held while it is shown: the last
/// document to let go of one forgets it (its image and texture).
pub struct Held {
    ctx: Context,
    uris: Vec<String>,
}

impl Held {
    pub fn new(ctx: &Context, mut uris: Vec<String>) -> Self {
        uris.sort();
        uris.dedup();
        let mut users = users();
        for u in &uris {
            *users.entry(u.clone()).or_insert(0) += 1;
        }
        Self { ctx: ctx.clone(), uris }
    }
}

/// Whether some of `uris` are still being read or decoded (and what follows
/// them is not where it will be yet).
pub fn loading<'a>(uris: impl IntoIterator<Item = &'a str>) -> bool {
    let map = entries();
    uris.into_iter().any(|u| matches!(map.get(without_frame(u)), Some(Entry::Queued | Entry::Ready(_))))
}

impl Drop for Held {
    fn drop(&mut self) {
        let mut gone = Vec::new();
        let mut users = users();
        for u in &self.uris {
            if let Some(n) = users.get_mut(u) {
                *n -= 1;
                if *n == 0 {
                    users.remove(u);
                    gone.push(u.clone());
                }
            }
        }
        drop(users);
        for u in gone {
            self.ctx.forget_image(&u);
            // The texture of a GIF or WebP goes by its first frame.
            self.ctx.forget_image(&format!("{u}#0"));
        }
    }
}

/// `Loader`, tried before egui_extras' loaders (which decode on the UI
/// thread at full size): those first, as egui_commonmark would add them
/// when it first draws (after `Loader`, so tried before it).
pub fn install(ctx: &Context) {
    egui_extras::install_image_loaders(ctx);
    if !ctx.is_loader_installed(Loader::ID) {
        ctx.add_image_loader(Arc::new(Loader));
    }
}

#[cfg(test)]
mod tests {
    use super::{decode, entries, fit, install, Held, GATE, PIXEL_BUDGET};
    use egui::load::{ImagePoll, SizeHint};
    use std::time::{Duration, Instant};

    #[test]
    fn images_fit_a_texture_and_the_budget() {
        assert_eq!(fit(800, 600, 16384), (800, 600), "small ones stay as they are");
        let (w, h) = fit(1920, 20000, 16384);
        assert!(h <= 16384 && w <= 16384 && u64::from(w) * u64::from(h) <= PIXEL_BUDGET, "{w}x{h}");
        assert!((f64::from(w) / f64::from(h) - 1920.0 / 20000.0).abs() < 0.001, "in proportion: {w}x{h}");
        assert_eq!(fit(1920, 20000, 2048).1, 2048);
        assert_eq!(fit(100_000, 1, 2048), (2048, 1), "never 0 wide or high");
        assert_eq!(fit(0, 0, 2048), (0, 0));
    }

    #[test]
    fn decoded_images_are_scaled_down() {
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(40, 900, image::Rgba([10, 20, 30, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let img = decode(&png, 300).unwrap();
        assert_eq!(img.size, [13, 300]);
        assert!(decode(b"not an image", 300).is_err());
    }

    /// Waits for the worker to finish what it was given before (one thread,
    /// in turn): until an image asked for after is ready.
    fn wait_for_worker(ctx: &egui::Context, dir: &std::path::Path, n: usize) {
        let path = dir.join(format!("after_{n}.png"));
        image::RgbaImage::new(2, 2).save(&path).unwrap();
        let uri = format!("file://{}", path.to_string_lossy().replace('\\', "/"));
        let start = Instant::now();
        while !matches!(ctx.try_load_image(&uri, SizeHint::default()), Ok(ImagePoll::Ready { .. })) {
            assert!(start.elapsed() < Duration::from_secs(10), "the worker never got to it");
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    #[test]
    fn images_let_go_of_while_read_are_not_kept() {
        let dir = std::env::temp_dir().join(format!("filer_md_held_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.png");
        image::RgbaImage::new(8, 8).save(&path).unwrap();
        let uri = format!("file://{}", path.to_string_lossy().replace('\\', "/"));
        let ctx = egui::Context::default();
        install(&ctx);
        let ask = || ctx.try_load_image(&uri, SizeHint::default());

        // Left (another file shown) while the worker has it: not kept.
        let gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let held = Held::new(&ctx, vec![uri.clone()]);
        assert!(matches!(ask(), Ok(ImagePoll::Pending { .. })));
        drop(held);
        drop(gate);
        wait_for_worker(&ctx, &dir, 0);
        assert!(!entries().contains_key(&uri), "kept for no one");
        // Not through egui_extras' FileLoader: it would keep the bytes of a
        // file forgotten while read (and its thread would panic).
        let bytes: usize = ctx.loaders().bytes.lock().iter().map(|l| egui::load::BytesLoader::byte_size(l.as_ref())).sum();
        assert_eq!(bytes, 0);

        // Left and back at once: shown.
        let gate = GATE.lock().unwrap_or_else(|e| e.into_inner());
        let held = Held::new(&ctx, vec![uri.clone()]);
        assert!(matches!(ask(), Ok(ImagePoll::Pending { .. })));
        drop(held);
        let held = Held::new(&ctx, vec![uri.clone()]);
        assert!(matches!(ask(), Ok(ImagePoll::Pending { .. })));
        drop(gate);
        let start = Instant::now();
        while !matches!(ask(), Ok(ImagePoll::Ready { .. })) {
            assert!(start.elapsed() < Duration::from_secs(10), "never shown");
            std::thread::sleep(Duration::from_millis(16));
        }
        wait_for_worker(&ctx, &dir, 1);
        assert!(!entries().contains_key(&uri), "taken, and not decoded again for no one");
        drop(held);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
