//! Images in Markdown previews (`file://` URIs): read and decoded off the UI
//! thread, made no larger than a texture can be (a larger one would stop the
//! app when uploaded) nor than `PIXEL_BUDGET`, and forgotten, textures and
//! all, when no document shown refers to them any more.

use egui::load::{ImageLoadResult, ImageLoader, ImagePoll, LoadError, SizeHint};
use egui::{ColorImage, Context};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::time::Duration;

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

/// Where a document shown refers to an image from.
#[derive(Clone, PartialEq)]
struct Origin {
    /// The folder of the document.
    dir: PathBuf,
    /// The destination of the image, as written in it.
    dest: String,
}

/// The documents shown that refer to each image (by the URI they use), one
/// `Origin` each.
fn users() -> MutexGuard<'static, HashMap<String, Vec<Origin>>> {
    static USERS: OnceLock<Mutex<HashMap<String, Vec<Origin>>>> = OnceLock::new();
    USERS.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// The files the image at `uri` is read from, in turn, for the documents
/// `origins` referring to it. A relative destination goes from the folder
/// as it is, only the destination's escapes decoded (then not, for a file
/// with a `%` in its name). Only files on a drive of this computer or on the
/// share of one of `origins` are: a document opened may name an image on
/// another computer, which would be connected to (and given the user's
/// credentials) only to show it.
fn paths_for(uri: &str, origins: &[Origin]) -> Vec<PathBuf> {
    let candidates = match origins.iter().find(|o| !o.dest.contains("://")) {
        Some(o) => {
            let mut paths = Vec::new();
            for d in [super::percent_decode(&o.dest), o.dest.clone()] {
                let p = o.dir.join(d.replace('/', "\\"));
                if !paths.contains(&p) {
                    paths.push(p);
                }
            }
            paths
        }
        None => file_paths(uri),
    };
    let allowed = |p: &Path| on_a_drive(p) || origins.iter().any(|o| readable_from(&o.dir, p));
    candidates.into_iter().filter(|p| allowed(p)).collect()
}

/// Whether a document in `dir` reads (or looks up) `path`: one on a drive of
/// this computer, or on the share the document is on. Not one on another
/// computer, which would be connected to (and given the user's credentials)
/// only for what the document names.
pub(crate) fn readable_from(dir: &Path, path: &Path) -> bool {
    let v = volume(path);
    on_a_drive(path) || (!v.is_empty() && volume(dir) == v)
}

/// Whether `path` is on a drive (`C:`), not a share.
fn on_a_drive(path: &Path) -> bool {
    use std::path::{Component, Prefix};
    matches!(path.components().next(), Some(Component::Prefix(p)) if matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)))
}

/// The URI without the frame egui adds to GIF and WebP ones (`#0`): the
/// image is the same.
fn without_frame(uri: &str) -> &str {
    egui::decode_animated_image_uri(uri).map_or(uri, |(uri, _)| uri)
}

/// The file a `file://` URI names, its %-escapes decoded: a drive's
/// (`file:///C:/a`, or `file://C:/a` as `default_implicit_uri_scheme` makes
/// it from `C:\`) or a share's (`file:////server/share/a` from
/// `\\server\share`, or `file://server/share/a`).
fn file_path(uri: &str) -> Option<PathBuf> {
    uri.strip_prefix(SCHEME).map(|p| local_path(&super::percent_decode(p)))
}

/// The files `uri` may name, in turn: escapes decoded, then (a file named
/// with a `%` in it) not.
fn file_paths(uri: &str) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = file_path(uri).into_iter().collect();
    if let Some(raw) = uri.strip_prefix(SCHEME).map(local_path) {
        if !paths.contains(&raw) {
            paths.push(raw);
        }
    }
    paths
}

/// The path of what follows `file://`.
fn local_path(rest: &str) -> PathBuf {
    let trimmed = rest.trim_start_matches('/');
    let b = trimmed.as_bytes();
    let path = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        trimmed.to_string()
    } else if let Some(after) = rest.strip_prefix("localhost/").filter(|a| a.trim_start_matches('/').as_bytes().get(1) == Some(&b':')) {
        return local_path(after);
    } else if rest.starts_with('/') && !rest.starts_with("//") {
        rest.to_string()
    } else {
        format!("//{trimmed}")
    };
    PathBuf::from(path.replace('/', "\\"))
}

/// The volume `path` is on (`C:`, `\\server\share`): each is read from in
/// a lane of its own, so one that does not answer holds up no other.
fn volume(path: &Path) -> String {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(p)) = path.components().next() else { return String::new() };
    match p.kind() {
        Prefix::Disk(d) | Prefix::VerbatimDisk(d) => format!("{}:", char::from(d).to_ascii_uppercase()),
        Prefix::UNC(server, share) | Prefix::VerbatimUNC(server, share) => format!("\\\\{}\\{}", server.to_string_lossy(), share.to_string_lossy()).to_lowercase(),
        _ => p.as_os_str().to_string_lossy().to_lowercase(),
    }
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

/// Holds the lanes before each job while a test has it.
#[cfg(test)]
pub(super) static GATE: Mutex<()> = Mutex::new(());

/// The volumes (as `volume` names them) whose lanes a test holds before
/// reading, as a share that does not answer would (then failed, not read).
#[cfg(test)]
static STALLED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The files opened to be read, for tests.
#[cfg(test)]
static OPENED: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

/// How long a lane with nothing to read is kept.
const IDLE: Duration = Duration::from_secs(30);

struct Job {
    uri: String,
    paths: Vec<PathBuf>,
    max_side: u32,
    ctx: Context,
}

/// Bytes read, to be decoded.
struct Read {
    job: Job,
    bytes: Vec<u8>,
}

/// Puts what became of `uri` in its entry, if still wanted (forgotten
/// meanwhile: dropped here, not kept for no one).
fn finish(job: Job, result: Result<ColorImage, String>) {
    let mut map = entries();
    if matches!(map.get(&job.uri), Some(Entry::Queued)) {
        map.insert(job.uri, result.map_or_else(Entry::Failed, |img| Entry::Ready(Arc::new(img))));
    }
    drop(map);
    job.ctx.request_repaint();
}

/// The bytes of the first of `paths` there is (the error of the first if
/// none is).
fn read_any(paths: &[PathBuf]) -> Result<Vec<u8>, String> {
    let mut first = None;
    for p in paths {
        #[cfg(test)]
        OPENED.lock().unwrap_or_else(|e| e.into_inner()).push(p.clone());
        match crate::fsutil::asked(p, || std::fs::read(crate::fsutil::exact(p))) {
            Ok(bytes) => return Ok(bytes),
            Err(e) => {
                first.get_or_insert(e);
            }
        }
    }
    Err(first.map_or_else(|| "no file".to_string(), |e| e.to_string()))
}

/// Reads the file of `job` (in the lane of its volume) and hands it to the
/// decoder.
fn read(job: Job, volume: &str) {
    #[cfg(test)]
    {
        drop(GATE.lock());
        let stalled = || STALLED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|v| v == volume);
        if stalled() {
            while stalled() {
                std::thread::sleep(Duration::from_millis(5));
            }
            finish(job, Err("stalled".into()));
            return;
        }
    }
    #[cfg(not(test))]
    let _ = volume;
    if !queued(&job.uri) {
        return;
    }
    match read_any(&job.paths) {
        Ok(bytes) if queued(&job.uri) => {
            let _ = decoder().send(Read { job, bytes });
        }
        Ok(_) => {}
        Err(e) => finish(job, Err(e)),
    }
}

/// Decodes the images read, one at a time, in turn (the decoded images of
/// several at once could take too much memory); those forgotten while
/// waiting are not. Holds one read ahead: a lane with another waits.
fn decoder() -> SyncSender<Read> {
    static DECODER: OnceLock<SyncSender<Read>> = OnceLock::new();
    DECODER
        .get_or_init(|| {
            let (tx, rx) = sync_channel::<Read>(1);
            std::thread::Builder::new()
                .name("markdown images".into())
                .spawn(move || {
                    for Read { job, bytes } in rx {
                        if !queued(&job.uri) {
                            continue;
                        }
                        let decoded = match std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| decode(&bytes, job.max_side))) {
                            Ok(r) => r,
                            Err(_) => Err("the image could not be decoded".into()),
                        };
                        drop(bytes);
                        finish(job, decoded);
                    }
                })
                .expect("markdown image thread");
            tx
        })
        .clone()
}

/// The lanes reading the images asked for, one per volume, each one file at
/// a time, in turn (those forgotten while waiting are not read): a share
/// that does not answer holds up only its own. Sent to with this locked.
fn lanes() -> MutexGuard<'static, HashMap<String, Sender<Job>>> {
    static LANES: OnceLock<Mutex<HashMap<String, Sender<Job>>>> = OnceLock::new();
    LANES.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Hands `job` to the lane of the volume of its file, started if none is.
fn send(job: Job) {
    let volume = job.paths.first().map(|p| volume(p)).unwrap_or_default();
    let mut lanes = lanes();
    let job = match lanes.get(&volume) {
        Some(tx) => match tx.send(job) {
            Ok(()) => return,
            Err(e) => e.0,
        },
        None => job,
    };
    let (tx, rx) = channel::<Job>();
    let _ = tx.send(job);
    let name = volume.clone();
    std::thread::Builder::new().name(format!("markdown images {volume}")).spawn(move || lane(&name, rx)).expect("markdown image thread");
    lanes.insert(volume, tx);
}

/// A lane: reads what it is given, and ends (taken out of `lanes`) when
/// given nothing for `IDLE`.
fn lane(volume: &str, rx: Receiver<Job>) {
    loop {
        match rx.recv_timeout(IDLE) {
            Ok(job) => read(job, volume),
            Err(RecvTimeoutError::Timeout) => {
                let mut lanes = lanes();
                // Sent to with `lanes` locked: nothing comes once out of it.
                match rx.try_recv() {
                    Ok(job) => {
                        drop(lanes);
                        read(job, volume);
                    }
                    Err(_) => {
                        lanes.remove(volume);
                        return;
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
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
        let origins = users().get(uri).cloned().unwrap_or_default();
        let paths = paths_for(uri, &origins);
        if paths.is_empty() {
            return Err(LoadError::Loading("not on this computer nor the share of the document".into()));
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
                send(Job { uri: uri.to_string(), paths, max_side, ctx: ctx.clone() });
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
    /// The URIs of the images, with where the document refers to each from.
    uris: Vec<(String, Origin)>,
}

impl Held {
    /// The images `dests` of a document in `dir`, whose relative paths
    /// start at `scheme` (as `default_implicit_uri_scheme`).
    pub fn new(ctx: &Context, dir: &Path, scheme: &str, dests: &[String]) -> Self {
        let mut uris: Vec<(String, Origin)> = Vec::new();
        let mut users = users();
        for d in dests {
            let uri = super::image_uri(scheme, d);
            if uris.iter().any(|(u, _)| *u == uri) {
                continue;
            }
            let origin = Origin { dir: dir.to_path_buf(), dest: d.clone() };
            users.entry(uri.clone()).or_default().push(origin.clone());
            uris.push((uri, origin));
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
        for (u, origin) in &self.uris {
            if let Some(origins) = users.get_mut(u) {
                if let Some(at) = origins.iter().position(|o| o == origin) {
                    origins.remove(at);
                }
                if origins.is_empty() {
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
    use super::{decode, entries, file_path, file_paths, fit, install, lanes, paths_for, volume, Held, Origin, GATE, OPENED, PIXEL_BUDGET, STALLED};
    use egui::load::{ImagePoll, SizeHint};
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    #[test]
    fn file_uris_name_drives_and_shares() {
        let path = |uri: &str| file_path(uri).unwrap();
        assert_eq!(path("file://C:/docs/a.png"), PathBuf::from(r"C:\docs\a.png"));
        assert_eq!(path("file:///C:/docs/a.png"), PathBuf::from(r"C:\docs\a.png"));
        assert_eq!(path("file:////server/share/docs/a.png"), PathBuf::from(r"\\server\share\docs\a.png"), "a .md on a share");
        assert_eq!(path("file://server/share/a.png"), PathBuf::from(r"\\server\share\a.png"));
        assert_eq!(path("file://localhost/C:/a.png"), PathBuf::from(r"C:\a.png"));
        assert_eq!(path("file:////?/C:/docs/a.png"), PathBuf::from(r"\\?\C:\docs\a.png"));
        assert_eq!(path("file://C:/docs/my%20shot%E7%94%BB.png"), PathBuf::from(r"C:\docs\my shot画.png"));
        assert_eq!(file_paths("file://C:/d/100%25.png"), [PathBuf::from(r"C:\d\100%.png"), PathBuf::from(r"C:\d\100%25.png")], "then as named");
        assert_eq!(file_paths("file://C:/d/a b.png"), [PathBuf::from(r"C:\d\a b.png")]);
        assert_eq!(file_path("https://example.com/a.png"), None);
        assert_eq!(volume(Path::new(r"c:\docs\a.png")), "C:");
        assert_eq!(volume(Path::new(r"\\Server\Share\docs\a.png")), r"\\server\share");
        assert_eq!(volume(Path::new(r"\\?\UNC\server\share\a.png")), r"\\server\share");
    }

    /// Asks for `uri` until it is ready (or fails, if `fails`).
    fn wait_until_loaded(ctx: &egui::Context, uri: &str, fails: bool) {
        let start = Instant::now();
        loop {
            match ctx.try_load_image(uri, SizeHint::default()) {
                Ok(ImagePoll::Ready { .. }) if !fails => return,
                Err(_) if fails => return,
                Ok(ImagePoll::Pending { .. }) => {}
                Ok(ImagePoll::Ready { .. }) => panic!("{uri}: read"),
                Err(e) => panic!("{uri}: {e}"),
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{uri} never loaded");
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    /// `file://` and `dir` as `markdown::show` makes it, for what a .md in
    /// `dir` refers to.
    fn scheme(dir: &Path) -> String {
        format!("file://{}/", dir.to_string_lossy().replace('\\', "/").trim_end_matches('/'))
    }

    /// The images `dests` of a .md in `dir`, held as `markdown::show` does.
    fn hold(ctx: &egui::Context, dir: &Path, dests: &[&str]) -> Held {
        Held::new(ctx, dir, &scheme(dir), &dests.iter().map(|d| d.to_string()).collect::<Vec<_>>())
    }

    /// The width the image `dest` of a .md in `dir` is shown at, once read.
    fn width_of(ctx: &egui::Context, dir: &Path, dest: &str) -> usize {
        let uri = super::super::image_uri(&scheme(dir), dest);
        let start = Instant::now();
        loop {
            match ctx.try_load_image(&uri, SizeHint::default()) {
                Ok(ImagePoll::Ready { image }) => return image.size[0],
                Ok(ImagePoll::Pending { .. }) => {}
                Err(e) => panic!("{uri}: {e}"),
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{uri} never loaded");
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    #[test]
    fn images_are_read_from_the_folder_as_it_is_with_escapes_in_their_paths() {
        let dir = std::env::temp_dir().join(format!("filer_md_paths_{}", std::process::id()));
        for (sub, name, w) in [("", "a b.png", 3), ("", "100%25.png", 4), ("a%41", "x.png", 6), ("aA", "x.png", 7), ("x%20y", "a b.png", 8), ("x y", "a b.png", 9)] {
            std::fs::create_dir_all(dir.join(sub)).unwrap();
            image::RgbaImage::new(w, 1).save(dir.join(sub).join(name)).unwrap();
        }
        let ctx = egui::Context::default();
        install(&ctx);
        let _a = hold(&ctx, &dir, &["a%20b.png", "a b.png", "100%25.png", "missing.png", "a%41/x.png"]);
        assert_eq!(width_of(&ctx, &dir, "a%20b.png"), 3);
        assert_eq!(width_of(&ctx, &dir, "a b.png"), 3);
        assert_eq!(width_of(&ctx, &dir, "100%25.png"), 4, "named with a %");
        assert_eq!(width_of(&ctx, &dir, "a%41/x.png"), 7, "the destination's escapes decoded");
        wait_until_loaded(&ctx, &format!("{}missing.png", scheme(&dir)), true);
        // (The URI of `a%41/x.png` is that of `x.png` below: one at a time.)
        drop(_a);
        // A folder with an escape in its name: kept as it is.
        let _b = hold(&ctx, &dir.join("a%41"), &["x.png"]);
        assert_eq!(width_of(&ctx, &dir.join("a%41"), "x.png"), 6, "not aA's");
        let _c = hold(&ctx, &dir.join("x%20y"), &["a%20b.png"]);
        assert_eq!(width_of(&ctx, &dir.join("x%20y"), "a%20b.png"), 8, "not x y's");
        // The same folder through a share (\\localhost\C$\...), where there
        // is one.
        let s = dir.to_string_lossy().to_string();
        let share = PathBuf::from(format!(r"\\localhost\{}${}", &s[..1], &s[2..]));
        if share.join("a b.png").exists() {
            let _d = hold(&ctx, &share, &["a%20b.png"]);
            assert_eq!(width_of(&ctx, &share, "a%20b.png"), 3);
        } else {
            eprintln!("no share {}: not tried", share.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_volume_not_answering_holds_up_no_other() {
        let dir = std::env::temp_dir().join(format!("filer_md_lanes_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::new(5, 5).save(dir.join("here.png")).unwrap();
        // A .md on a share that does not answer (stalled, then failed
        // without being read), and one here.
        let share = Path::new(r"\\stalled.invalid\s\docs");
        let stuck = format!("{}stuck.png", scheme(share));
        let here = format!("{}here.png", scheme(&dir));
        let ctx = egui::Context::default();
        install(&ctx);
        let _held = (hold(&ctx, share, &["stuck.png"]), hold(&ctx, &dir, &["here.png"]));
        let volume = r"\\stalled.invalid\s".to_string();
        let release = || STALLED.lock().unwrap_or_else(|e| e.into_inner()).retain(|v| *v != volume);
        STALLED.lock().unwrap_or_else(|e| e.into_inner()).push(volume.clone());
        assert!(matches!(ctx.try_load_image(&stuck, SizeHint::default()), Ok(ImagePoll::Pending { .. })));
        // Asked for after it, as a second document shown would.
        std::thread::sleep(Duration::from_millis(50));
        let start = Instant::now();
        while !matches!(ctx.try_load_image(&here, SizeHint::default()), Ok(ImagePoll::Ready { .. })) {
            if start.elapsed() > Duration::from_secs(5) {
                release();
                panic!("held up by {stuck}");
            }
            std::thread::sleep(Duration::from_millis(16));
        }
        assert!(matches!(ctx.try_load_image(&stuck, SizeHint::default()), Ok(ImagePoll::Pending { .. })), "still not answering");
        release();
        wait_until_loaded(&ctx, &stuck, true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn images_on_other_computers_are_not_connected_to() {
        let origin = |dir: &str, dest: &str| Origin { dir: PathBuf::from(dir), dest: dest.to_string() };
        let local = r"C:\docs";
        let shared = r"\\server\share\docs";
        // Written in the .md in `dir` as they are.
        let paths = |uri: &str, dir: &str| paths_for(uri, &[origin(dir, uri)]);
        assert!(paths("file://attacker.invalid/s/x.png", local).is_empty());
        assert!(paths("file:////attacker.invalid/s/x.png", local).is_empty());
        assert!(paths("file:////?/UNC/attacker.invalid/s/x.png", local).is_empty());
        assert!(paths("file:////attacker.invalid/s/x.png", shared).is_empty(), "another share");
        assert!(paths("file:////server/other/x.png", shared).is_empty(), "another share on the same server");
        assert_eq!(paths("file:////Server/Share/img/x.png", shared), [PathBuf::from(r"\\Server\Share\img\x.png")], "the share of the .md");
        assert_eq!(paths("file://server/share/x.png", shared), [PathBuf::from(r"\\server\share\x.png")]);
        assert_eq!(paths("file:///D:/img/x.png", shared), [PathBuf::from(r"D:\img\x.png")], "a drive here");
        assert_eq!(paths("file:///D:/img/x.png", local), [PathBuf::from(r"D:\img\x.png")]);
        // Relative ones stay on the share (or come to a drive here).
        let rel = |dir: &str, dest: &str| paths_for("file://unused", &[origin(dir, dest)]);
        assert_eq!(rel(r"\\server\share\docs", "../img/x.png"), [PathBuf::from(r"\\server\share\docs\..\img\x.png")]);
        assert!(rel(r"C:\docs", "//attacker.invalid/s/x.png").is_empty());
        assert_eq!(rel(r"C:\docs", "%2F%2Fattacker.invalid/s/x.png"), [PathBuf::from(r"C:\docs\%2F%2Fattacker.invalid\s\x.png")], "only as named, here");
        assert!(rel(r"\\server\share\docs", "//attacker.invalid/s/x.png").is_empty());
        assert!(paths_for("file:////server/share/x.png", &[]).is_empty(), "held by no document");

        // Through the loader: failed at once, with no lane and no file opened.
        let dir = std::env::temp_dir();
        let ctx = egui::Context::default();
        install(&ctx);
        let dests = ["file://attacker.invalid/s/x.png", "file:////attacker.invalid/s/y.png"];
        let _held = hold(&ctx, &dir, &dests);
        for d in dests {
            assert!(ctx.try_load_image(d, SizeHint::default()).is_err(), "{d}");
        }
        assert!(!lanes().keys().any(|v| v.contains("attacker")), "no lane");
        assert!(!OPENED.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p.to_string_lossy().contains("attacker")), "no file opened");
    }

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
        let held = hold(&ctx, &dir, &["a.png"]);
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
        let held = hold(&ctx, &dir, &["a.png"]);
        assert!(matches!(ask(), Ok(ImagePoll::Pending { .. })));
        drop(held);
        let held = hold(&ctx, &dir, &["a.png"]);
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
