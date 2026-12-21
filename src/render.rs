//! Pictures drawn in a process of their own (#614).
//!
//! FileR starts itself again as a worker (`WORKER_ARG`, handled first thing
//! in `main`: no window, no session, no other instance asked), in a job
//! that ends it with FileR, even when FileR is ended from outside or falls
//! over, and bounds the memory it may take (`Ask::memory`). A picture made
//! to be heavy (overflowing the stack, taking all the memory, taking
//! forever) ends the worker, not FileR: FileR says why it is not shown and
//! starts another worker for the next one. One no longer wanted (the
//! cursor moved on) is not waited for either: its worker is ended.
//!
//! FileR reads the file (on the drive's lane, as images are) and sends its
//! bytes by a pipe, with the scale and the part to draw; the worker sends
//! back the pixels and the picture's own size. It keeps the last picture
//! parsed, to draw it again at another zoom without being sent it again.
//! A worker is started the first time a picture is to be drawn, kept while
//! it is well, and let go of once nothing was drawn for `IDLE`.
//!
//! A PDF (#615) may be of hundreds of megabytes, of which its first page
//! uses a part: it is not sent, but served (`Source::File`). The worker
//! asks FileR for the bytes it reads as it reads them (`fetch`), and FileR
//! reads them on a thread of the file's drive (`feed`), opened as the lanes
//! open it (`fsutil::exact`). Neither holds the whole file, and the worker
//! never waits on a drive: a drive that does not answer (Google Drive's)
//! holds up a thread of FileR's for that drive, as it holds up its lane,
//! and the worker waiting for it is ended as any other (a process waiting
//! on such a drive may not end, #548).
//!
//! The kinds of pictures (`Kind`) are drawn alike: a kind is added by
//! parsing and drawing it in `Picture`. Each kind has workers of its own,
//! each in a job of its own (of the memory the pictures it draws may take),
//! alone in it: it starts no process.

pub mod play;

use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, sync_channel, Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The argument FileR is started with to be a worker.
pub const WORKER_ARG: &str = "--render-worker";

/// The memory a worker may take (its private bytes) unless asked otherwise
/// (`Ask::memory`, the Preview Memory of the options, #623): past it, what
/// it asks for is refused. A worker drawing an SVG then ends (FileR's
/// allocator ends it); one drawing a PDF draws on, Windows' renderer
/// leaving out what it was refused memory for: what it draws so is not
/// shown (`Failure::OutOfMemory`).
///
/// The heaviest SVGs measured for #614 took about 120 MB at their peak
/// (drawn at 2048 × 2048, a blur over a turbulence over the whole of it).
/// Windows' PDF renderer takes what the images of a page are decoded to: of
/// the 29 PDFs (Illustrator's) tried for #615, all but the largest took 262
/// MB at most drawn 1000 pixels long, and the pixels drawn at most
/// (`MAX_CAP`) take 128 MB three times over (Direct2D's bitmap, its copy
/// read back, the pixels sent): about 650 MB. The largest (323 MB) took 2.4
/// GB. Not more by default: a picture is not to take the memory the rest of
/// the PC works with. The PDFs of each drive have a worker of their own
/// (see `inspector`'s `Painters`): those not drawing are ended as another
/// drive's PDF is drawn, no more of them kept than draw (as many as the
/// inspectors shown, at most).
pub const MEMORY: usize = 1 << 30;

/// The least memory a worker may be given (`Ask::memory`): four times the
/// most pixels drawn at once (`MAX_CAP`), the rest left for what is drawn
/// on the way.
pub const MEMORY_MIN: usize = 512 << 20;

/// The most memory a worker may be given (`Ask::memory`).
pub const MEMORY_MAX: usize = 16 << 30;

/// How long a picture may take to be drawn before it is given up on: three
/// times what the heaviest SVG measured for #614 took (50,000 curves, 5.9 s
/// at 1250 × 1250). The PDFs tried for #615 took about 2 s at most, the
/// largest (323 MB) 8.4 s within its memory limit.
pub const TIMEOUT: Duration = Duration::from_secs(20);

/// How long a worker is kept with nothing to draw (with the picture it
/// parsed last, to draw it again at another zoom).
pub const IDLE: Duration = Duration::from_secs(60);

/// The fewest pixels a picture may be drawn with at once (2048 × 2048, 16
/// MB): a larger picture, or one zoomed in, is drawn as the part of it
/// shown (and some around). An inspector larger than that may draw twice
/// what it shows (see `cap_for`).
pub const PIXEL_CAP: u64 = 2048 * 2048;

/// The most pixels a picture is drawn with at once, however large the
/// inspector (8192 × 4096, 128 MB): a quarter of `MEMORY_MIN`, the rest
/// left for what is drawn on the way (a layer for each group with opacity,
/// a mask, a filter's results). An inspector of a 4K screen shows a third
/// of it; one larger shows the picture drawn smaller, scaled up.
pub const MAX_CAP: u64 = 8192 * 4096;

/// The pixels drawn at once for an inspector whose body is `shows` pixels
/// across and down: twice those, for some around what is seen when zoomed
/// in, no fewer than `PIXEL_CAP` nor more than `MAX_CAP`.
pub fn cap_for(shows: [f32; 2]) -> u64 {
    let n = f64::from(shows[0].max(0.0)) * f64::from(shows[1].max(0.0)) * 2.0;
    (n.min(MAX_CAP as f64) as u64).clamp(PIXEL_CAP, MAX_CAP)
}

/// The stack the worker draws with (reserved, taken as it is used): usvg
/// and resvg go into the groups as deep as they nest (1,024 at most), and
/// so does dropping what usvg made of them. Deeper (masks of masks), the
/// worker ends.
const STACK: usize = 64 << 20;

/// What the worker says first: of this version, speaking this protocol.
const HELLO: &[u8] = concat!("FileR render worker ", env!("CARGO_PKG_VERSION"), " 4\n").as_bytes();

/// How long a worker may take to say hello (it is asked nothing until
/// then): a few hundred milliseconds the first time, a scanner looking at
/// the executable.
const HELLO_WAIT: Duration = Duration::from_secs(10);

/// How often a drawing under way is asked whether it is still wanted.
const POLL: Duration = Duration::from_millis(10);

/// The exit code of a worker that ran out of memory (it asked for more than
/// its job lets it have): ended at once by FileR's allocator, not by Rust's
/// abort, which calls Windows Error Reporting.
const OUT_OF_MEMORY: u32 = 0xF11E_0001;

/// What a picture is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// An SVG's text (an SVGZ unpacked by FileR).
    Svg,
    /// A PDF (an `.ai` saved as one), a page of it (served, not sent).
    Pdf,
    /// Photoshop's (PSD, PSB): the image it holds merged (served).
    Psd,
    /// A video: its first frame (served, see `video`).
    Video,
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::Svg => 1,
            Kind::Pdf => 2,
            Kind::Psd => 3,
            Kind::Video => 4,
        }
    }

    fn of(code: u8) -> Option<Kind> {
        match code {
            1 => Some(Kind::Svg),
            2 => Some(Kind::Pdf),
            3 => Some(Kind::Psd),
            4 => Some(Kind::Video),
            _ => None,
        }
    }

    fn index(self) -> usize {
        usize::from(self.code() - 1)
    }

    /// Its file served to the worker as it reads it (not sent).
    pub fn served(self) -> bool {
        self != Kind::Svg
    }

    /// The most pixels it is drawn with for each of its units: an image's
    /// (a PSD's, a video's frame) are not drawn larger than they are (they
    /// are shown so, scaled as images are).
    pub fn most_scale(self) -> Option<f32> {
        matches!(self, Kind::Psd | Kind::Video).then_some(1.0)
    }
}

/// A picture, given to a worker once (it keeps the picture parsed).
pub struct Doc {
    id: u64,
    kind: Kind,
    source: Source,
    /// The page drawn of it (a PDF's, from 0; #618): another is another
    /// picture, parsed again.
    page: u32,
}

/// Where a worker has a picture from.
enum Source {
    /// Its bytes, sent (an SVG's text).
    Bytes(Vec<u8>),
    /// The file, its bytes served as the worker reads them (a PDF's).
    File(Served),
}

/// A file served to a worker (see `feed`): opened as it is drawn, on its
/// drive's thread (taken as it was: the same size and time of change), and
/// closed once it is drawn, not held in between (by a drive to be
/// removed).
pub struct Served {
    path: std::path::PathBuf,
    len: u64,
    modified: Option<std::time::SystemTime>,
    /// The file while it is open, and the end of the process held off
    /// meanwhile (a drive's driver may keep a process with a file open from
    /// ending, #494).
    file: std::sync::Mutex<Option<Held>>,
    /// How many of its bytes were sent.
    #[cfg(test)]
    fed: std::sync::atomic::AtomicU64,
}

/// A file served, open, and the end of the process held off while it is.
/// Dropped in that order.
type Held = (Arc<std::fs::File>, crate::platform::DriveAsk<'static>);

impl Served {
    /// The file open, opening it if it is not: not holding the lock
    /// meanwhile (`close` does not wait on a drive slow to answer), and
    /// kept open only while `serving` is under way (closed at once if it
    /// ended meanwhile). None if it is no longer as it was, or the process
    /// is ending. In the feeding thread of its drive (`feed`).
    fn file(&self, serving: &Serving) -> io::Result<Arc<std::fs::File>> {
        if let Some((f, _)) = self.held().as_ref() {
            return Ok(f.clone());
        }
        let hold = crate::platform::path_ask(&self.path).ok_or_else(crate::fsutil::ending)?;
        #[cfg(test)]
        slowly(slow_opens(), &self.path);
        let file = std::fs::File::open(crate::fsutil::exact(&self.path))?;
        let meta = file.metadata()?;
        if meta.len() != self.len || meta.modified().ok() != self.modified {
            return Err(io::Error::other("changed since it was read"));
        }
        let file = Arc::new(file);
        let mut held = self.held();
        // Under the lock `close` takes: an exchange ended meanwhile let go
        // of what it had (nothing), and is not left holding this.
        if !serving.live.load(Ordering::SeqCst) {
            return Err(io::Error::other("no longer wanted"));
        }
        Ok(held.get_or_insert((file, hold)).0.clone())
    }

    fn held(&self) -> std::sync::MutexGuard<'_, Option<Held>> {
        self.file.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Lets go of the file: closed on its drive's thread (`feed`), not
    /// here (closing a file on a drive slow to answer may wait for it). A
    /// reading under way keeps it until it is done.
    fn close(&self) {
        let held = self.held().take();
        if let Some(held) = held {
            to_feeder(&self.path, Feeding::Close(held));
        }
    }
}

impl Doc {
    pub fn new(kind: Kind, bytes: Vec<u8>) -> Arc<Doc> {
        Doc::of(kind, Source::Bytes(bytes), 0)
    }

    /// The picture of the file `file` (opened at `path`, by its exact
    /// name), its page `page` (from 0), served to the worker as it reads
    /// it: taken as it is now (its size, its time of change). Not held
    /// open: it is opened again as it is drawn, on its drive's thread (see
    /// `feed`).
    pub fn of_file(kind: Kind, path: std::path::PathBuf, file: &std::fs::File, page: u32) -> io::Result<Arc<Doc>> {
        let meta = file.metadata()?;
        let served = Served {
            path,
            len: meta.len(),
            modified: meta.modified().ok(),
            file: std::sync::Mutex::new(None),
            #[cfg(test)]
            fed: Default::default(),
        };
        Ok(Doc::of(kind, Source::File(served), page))
    }

    fn of(kind: Kind, source: Source, page: u32) -> Arc<Doc> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Arc::new(Doc { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), kind, source, page })
    }

    pub fn kind(&self) -> Kind {
        self.kind
    }

    /// The file served, if it is (open or not).
    fn served(&self) -> Option<&Served> {
        match &self.source {
            Source::File(s) => Some(s),
            Source::Bytes(_) => None,
        }
    }

    /// Whether the file served is open (it is while it is drawn).
    #[cfg(test)]
    pub fn is_open(&self) -> bool {
        self.served().is_some_and(|s| s.held().is_some())
    }

    /// How many bytes of the file served were sent to the workers.
    #[cfg(test)]
    pub fn fed(&self) -> u64 {
        self.served().map_or(0, |s| s.fed.load(std::sync::atomic::Ordering::Relaxed))
    }
}

/// The files whose bytes are read this much later (as on a drive slow to
/// answer), and the readings of them under way.
#[cfg(test)]
pub(crate) fn slow_feeds() -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>> {
    static SLOW: std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>> = std::sync::Mutex::new(Vec::new());
    &SLOW
}

/// The files this much slower to open (as on a drive slow to answer).
#[cfg(test)]
pub(crate) fn slow_opens() -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>> {
    static SLOW: std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>> = std::sync::Mutex::new(Vec::new());
    &SLOW
}

/// The files made slow (`slow_feeds`, `slow_opens`), and when each started
/// to be read or opened so.
#[cfg(test)]
pub(crate) fn slowed() -> &'static std::sync::Mutex<Vec<(std::path::PathBuf, Instant)>> {
    static SLOWED: std::sync::Mutex<Vec<(std::path::PathBuf, Instant)>> = std::sync::Mutex::new(Vec::new());
    &SLOWED
}

/// Waits as `slow` says for `path`, if it says so, noting it in `slowed`:
/// for its time, or until it is taken off `slow` (the drive answers then).
#[cfg(test)]
fn slowly(slow: &std::sync::Mutex<Vec<(std::path::PathBuf, Duration)>>, path: &std::path::Path) {
    let listed = || slow.lock().unwrap().iter().find(|(p, _)| p == path).map(|(_, d)| *d);
    if let Some(d) = listed() {
        let start = Instant::now();
        slowed().lock().unwrap().push((path.to_path_buf(), start));
        while listed().is_some() && start.elapsed() < d {
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

/// Folders each taken for a drive of its own (see `drive_of`): one a test
/// makes slow to answer holds up no other test's files.
#[cfg(test)]
pub(crate) fn own_drives() -> &'static std::sync::Mutex<Vec<std::path::PathBuf>> {
    static OWN: std::sync::Mutex<Vec<std::path::PathBuf>> = std::sync::Mutex::new(Vec::new());
    &OWN
}

/// The drive (or server) of `path`: its files are fed by a thread of their
/// own (`to_feeder`), its PDFs drawn by a painter of their own (see
/// `inspector`). In tests, a folder may be taken for one (`own_drives`).
pub(crate) fn drive_of(path: &std::path::Path) -> String {
    #[cfg(test)]
    if let Some(dir) = own_drives().lock().unwrap().iter().find(|dir| path.starts_with(dir)) {
        return dir.display().to_string();
    }
    crate::background::root_of(path)
}

/// How a picture is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct View {
    /// Pixels for each of the picture's units (an SVG's CSS pixels): the
    /// zoom times the pixels per point. With `fit`, the most.
    pub scale: f32,
    /// Fitted into this many pixels across and down (as the inspector
    /// shows an image at first), no larger than `scale`.
    pub fit: Option<[f32; 2]>,
    /// The part drawn, in the picture's units (x, y, width, height); the
    /// whole picture if none.
    pub part: Option<[f32; 4]>,
    /// The most pixels drawn (see `cap_for`; taken between `PIXEL_CAP` and
    /// `MAX_CAP`): past them, drawn at a smaller scale.
    pub cap: u64,
}

/// A picture to draw.
pub struct Ask {
    pub doc: Arc<Doc>,
    pub view: View,
    /// No side drawn longer (a texture's).
    pub max_side: u32,
    /// The language FileR is shown in (an SVG's `systemLanguage`).
    pub lang: String,
    /// Given up on past it.
    pub timeout: Duration,
    /// How long the worker waits before drawing it (tests: a heavy one).
    pub pause: Duration,
    /// The memory its worker may take (`MEMORY`, or as the options say):
    /// taken between `MEMORY_MIN` and `MEMORY_MAX`. A worker started with
    /// another is ended, and one started with it.
    pub memory: usize,
}

impl Ask {
    pub fn new(doc: Arc<Doc>, view: View, max_side: u32) -> Ask {
        Ask { doc, view, max_side: max_side.max(1), lang: crate::i18n::current(), timeout: TIMEOUT, pause: Duration::ZERO, memory: MEMORY }
    }

    /// The memory its worker is given.
    fn memory(&self) -> usize {
        self.memory.clamp(MEMORY_MIN, MEMORY_MAX)
    }
}

/// A picture drawn.
pub struct Drawn {
    /// Its own size, in its units.
    pub full: [f32; 2],
    /// The scale asked for (fitted, as asked).
    pub asked: f32,
    /// The scale it is drawn at: smaller than asked where the part asked
    /// for would have more than `PIXEL_CAP` pixels or a side longer than
    /// `Ask::max_side`.
    pub scale: f32,
    /// Where its pixels are in the whole picture drawn at `scale`.
    pub at: [u32; 2],
    pub size: [usize; 2],
    /// RGBA, not multiplied by alpha.
    pub rgba: Vec<u8>,
    /// How many pages it has (a PDF's; 1 for others).
    pub pages: u32,
    /// What is told of it as a video (a video's; none of others).
    pub media: Media,
}

/// What is told of a video drawn, besides its picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Media {
    /// How long it plays, in 100 ns (0 if it is not told).
    pub duration: u64,
    /// Its codec's FourCC (see `video::codec_name`): 0 if it is not told.
    pub codec: u32,
}

/// Without its pixels.
impl std::fmt::Debug for Drawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drawn")
            .field("full", &self.full)
            .field("asked", &self.asked)
            .field("scale", &self.scale)
            .field("at", &self.at)
            .field("size", &self.size)
            .field("pages", &self.pages)
            .field("media", &self.media)
            .finish_non_exhaustive()
    }
}

impl Drawn {
    /// The part of the picture its pixels show, in its units (x, y, width,
    /// height).
    pub fn part(&self) -> [f32; 4] {
        let s = self.scale;
        [self.at[0] as f32 / s, self.at[1] as f32 / s, self.size[0] as f32 / s, self.size[1] as f32 / s]
    }
}

/// Why a picture is not drawn, though its worker is well.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flaw {
    /// Not a picture of its kind, or broken.
    Broken,
    /// Protected by a password (a PDF's, to open it).
    Encrypted,
    /// In a form Windows does not read (a video's: no codec for it).
    Unsupported,
    /// Its file could not be read as it was (changed or moved since, or
    /// failing): told by FileR, which could not serve it.
    Unread,
}

#[derive(Debug)]
pub enum Outcome {
    Drawn(Drawn),
    /// Not drawn: why.
    Broken(Flaw),
    /// No longer wanted: its worker was ended.
    Stopped,
    /// Its worker ended (or could not be started).
    Failed(Failure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Too large or complex: its worker ended drawing it (out of stack, or
    /// fallen over).
    TooHeavy,
    /// Its worker was refused memory past what it was given (`Ask::memory`)
    /// drawing it: it ended, or drew it lacking what it was refused (a
    /// PDF's), not shown.
    OutOfMemory,
    /// Not drawn within `Ask::timeout`: its worker was ended.
    TooSlow,
    /// No worker could be started, and why (or it answered what it was not
    /// asked).
    NoWorker(String),
    /// The worker started is of another version than FileR: FileR.exe was
    /// replaced by an update (FileR restarts with it).
    OtherVersion,
}

/// Where a picture of a size is drawn for a `View`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Placed {
    /// The scale asked for (fitted).
    pub asked: f32,
    /// The scale drawn at.
    pub scale: f32,
    /// The first pixel, in the whole picture drawn at `scale`.
    pub at: [u32; 2],
    pub size: [u32; 2],
}

/// Where a picture of `full` units is drawn for `view`: at the scale asked
/// (fitted), smaller until the part asked for has no more than the view's
/// cap of pixels and no side longer than `max_side`. None if it has no
/// size. The worker draws it there; FileR takes nothing else from it.
pub fn placed(full: [f32; 2], view: &View, max_side: u32) -> Option<Placed> {
    if !full.iter().all(|v| v.is_finite() && *v > 0.0) {
        return None;
    }
    let asked = match view.fit {
        Some([w, h]) => view.scale.min(w / full[0]).min(h / full[1]),
        None => view.scale,
    };
    if !(asked.is_finite() && asked > 0.0) {
        return None;
    }
    let (cap, max_side) = (view.cap.clamp(PIXEL_CAP, MAX_CAP) as f64, f64::from(max_side.max(1)));
    let mut scale = asked;
    for _ in 0..8 {
        let (at, size) = pixels(full, view.part, scale);
        let (n, side) = (size[0] * size[1], size[0].max(size[1]));
        if n <= cap && side <= max_side {
            return Some(Placed { asked, scale, at: at.map(|v| v as u32), size: size.map(|v| v as u32) });
        }
        scale = (f64::from(scale) * (cap / n).sqrt().min(max_side / side) * 0.999) as f32;
        if scale.is_nan() || scale <= 0.0 {
            return None;
        }
    }
    None
}

/// The pixels `part` of a picture of `full` units covers at `scale` (the
/// whole picture if none): the first, and how many across and down. A
/// hundredth of a pixel is not counted (a zoom of 1.15 ^ 15 / 1.15 ^ 15 is
/// not quite 1).
fn pixels(full: [f32; 2], part: Option<[f32; 4]>, scale: f32) -> ([f64; 2], [f64; 2]) {
    let s = f64::from(scale);
    let whole = full.map(|v| (f64::from(v) * s - 0.01).ceil().max(1.0));
    let part = part.filter(|p| p.iter().all(|v| v.is_finite())).unwrap_or([0.0, 0.0, full[0], full[1]]).map(f64::from);
    let span = |from: f64, len: f64, all: f64| {
        let a = (from * s + 0.01).floor().clamp(0.0, all - 1.0);
        let b = ((from + len) * s - 0.01).ceil().clamp(a + 1.0, all);
        (a, b - a)
    };
    let (x, w) = span(part[0], part[2], whole[0]);
    let (y, h) = span(part[1], part[3], whole[1]);
    ([x, y], [w, h])
}

/// Whether a picture of `full` units is drawn whole at `scale` with `cap`
/// pixels at most (else the part of it shown, see `part_around`).
pub fn whole_fits(full: [f32; 2], scale: f32, cap: u64, max_side: u32) -> bool {
    let (_, size) = pixels(full, None, scale);
    size[0] * size[1] <= cap.clamp(PIXEL_CAP, MAX_CAP) as f64 && size[0].max(size[1]) <= f64::from(max_side)
}

/// The part of a picture of `full` units to draw at `scale` for `seen`
/// (what is seen of it, x, y, width, height), to be scrolled about: with up
/// to half its larger side around it, as `cap` pixels leave room for.
pub fn part_around(full: [f32; 2], seen: [f32; 4], scale: f32, cap: u64, max_side: u32) -> [f32; 4] {
    let [x, y, w, h] = seen;
    let cap = cap.clamp(PIXEL_CAP, MAX_CAP) as f64;
    let fits = |m: f32| {
        let (_, size) = pixels(full, Some([x - m, y - m, w + 2.0 * m, h + 2.0 * m]), scale);
        size[0] * size[1] <= cap && size[0].max(size[1]) <= f64::from(max_side)
    };
    let mut m = w.max(h) / 2.0;
    for _ in 0..24 {
        if fits(m) {
            break;
        }
        m /= 2.0;
    }
    if !fits(m) {
        m = 0.0;
    }
    let (x0, y0) = ((x - m).max(0.0), (y - m).max(0.0));
    let (x1, y1) = ((x + w + m).min(full[0]), (y + h + m).min(full[1]));
    [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
}

/// Whether `part` of a picture (x, y, width, height, in its units) covers
/// `seen`: to a hundredth of a unit, or to the last bits of an `f32` where
/// it tells no better (500,000 units across, they are 0.03).
pub fn covers(part: [f32; 4], seen: [f32; 4]) -> bool {
    let near = |a: f32, b: f32| (a - b).abs() <= 0.01_f32.max(a.abs().max(b.abs()) * f32::EPSILON * 4.0);
    let (p, s) = ([part[0], part[1], part[0] + part[2], part[1] + part[3]], [seen[0], seen[1], seen[0] + seen[2], seen[1] + seen[3]]);
    (p[0] <= s[0] || near(p[0], s[0])) && (p[1] <= s[1] || near(p[1], s[1])) && (p[2] >= s[2] || near(p[2], s[2])) && (p[3] >= s[3] || near(p[3], s[3]))
}

// The pipe: little-endian numbers.

fn put_f32s(w: &mut impl Write, vs: &[f32]) -> io::Result<()> {
    vs.iter().try_for_each(|v| w.write_all(&v.to_le_bytes()))
}

fn put_u32s(w: &mut impl Write, vs: &[u32]) -> io::Result<()> {
    vs.iter().try_for_each(|v| w.write_all(&v.to_le_bytes()))
}

fn get<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn get_u32(r: &mut impl Read) -> io::Result<u32> {
    get(r).map(u32::from_le_bytes)
}

fn get_u64(r: &mut impl Read) -> io::Result<u64> {
    get(r).map(u64::from_le_bytes)
}

fn get_f32(r: &mut impl Read) -> io::Result<f32> {
    get(r).map(f32::from_le_bytes)
}

fn get_bytes(r: &mut impl Read, len: usize) -> io::Result<Vec<u8>> {
    let mut b = Vec::new();
    r.take(len as u64).read_to_end(&mut b)?;
    if b.len() != len {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    Ok(b)
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// What FileR asks a worker: to draw the picture `doc` (given with it, or
/// the one it keeps).
struct Request {
    kind: Kind,
    doc: u64,
    view: View,
    max_side: u32,
    pause: Duration,
    lang: String,
    given: Option<Given>,
}

/// A picture as the worker is given it.
enum Given {
    /// Its bytes.
    Bytes(Vec<u8>),
    /// Its length: its bytes are asked for as they are read (`fetch`);
    /// and the page drawn of it.
    Served(u64, u32),
}

/// The most bytes of a picture sent (an SVG's text, at most
/// `svg::TEXT_LIMIT`).
const BYTES_LIMIT: usize = 32 << 20;

/// A request for `ask` as it is sent, up to the picture's bytes (sent after
/// it if it is `given` and they are sent).
fn put_request(ask: &Ask, given: bool) -> Vec<u8> {
    let mut w = Vec::new();
    let v = &ask.view;
    w.extend([ask.doc.kind.code(), u8::from(v.fit.is_some()) | u8::from(v.part.is_some()) << 1]);
    w.extend(ask.doc.id.to_le_bytes());
    let fit = v.fit.unwrap_or_default();
    let part = v.part.unwrap_or_default();
    let cap = v.cap.clamp(PIXEL_CAP, MAX_CAP) as u32;
    let lang = &ask.lang.as_bytes()[..ask.lang.len().min(64)];
    let pause = ask.pause.as_millis().min(u128::from(u32::MAX)) as u32;
    // Into a vector: not failing.
    let _ = put_f32s(&mut w, &[v.scale, fit[0], fit[1], part[0], part[1], part[2], part[3]]);
    let _ = put_u32s(&mut w, &[ask.max_side, cap, pause, lang.len() as u32]);
    w.extend(lang);
    let _ = match (given, &ask.doc.source) {
        (false, _) => put_u32s(&mut w, &[0]),
        (true, Source::Bytes(bytes)) => put_u32s(&mut w, &[1, bytes.len() as u32]),
        (true, Source::File(s)) => put_u32s(&mut w, &[2, ask.doc.page]).and_then(|()| w.write_all(&s.len.to_le_bytes())),
    };
    w
}

/// The next request; none once FileR closed the pipe (it let go of the
/// worker, or ended).
fn get_request(r: &mut impl Read) -> io::Result<Option<Request>> {
    let mut first = [0u8; 1];
    if r.read(&mut first)? == 0 {
        return Ok(None);
    }
    let kind = Kind::of(first[0]).ok_or_else(|| invalid("kind"))?;
    let [flags] = get::<1>(r)?;
    let doc = u64::from_le_bytes(get(r)?);
    let mut f = [0.0f32; 7];
    for v in &mut f {
        *v = get_f32(r)?;
    }
    let (max_side, cap, pause, lang_len) = (get_u32(r)?, get_u32(r)?, get_u32(r)?, get_u32(r)? as usize);
    let view = View { scale: f[0], fit: (flags & 1 != 0).then_some([f[1], f[2]]), part: (flags & 2 != 0).then_some([f[3], f[4], f[5], f[6]]), cap: u64::from(cap) };
    if lang_len > 64 {
        return Err(invalid("language"));
    }
    let lang = String::from_utf8_lossy(&get_bytes(r, lang_len)?).into_owned();
    let given = match get_u32(r)? {
        0 => None,
        1 => {
            let len = get_u32(r)? as usize;
            if len > BYTES_LIMIT {
                return Err(invalid("too long"));
            }
            Some(Given::Bytes(get_bytes(r, len)?))
        }
        2 => {
            let page = get_u32(r)?;
            Some(Given::Served(get_u64(r)?, page))
        }
        _ => return Err(invalid("given")),
    };
    Ok(Some(Request { kind, doc, view, max_side: max_side.max(1), pause: Duration::from_millis(u64::from(pause)), lang, given }))
}

/// What a worker answers.
enum Reply {
    /// It said hello (it started, and is of this version).
    Ready,
    Drawn(Drawn),
    Broken(Flaw),
    /// It does not have the picture asked for (send it).
    Missing,
    /// It reads the picture served: `len` bytes from `offset` (see
    /// `fetch`). Not an answer: it answers once it read them.
    Read { offset: u64, len: u32 },
}

fn put_reply(w: &mut impl Write, reply: &Reply) -> io::Result<()> {
    match reply {
        Reply::Drawn(d) => {
            w.write_all(&[1])?;
            put_f32s(w, &[d.full[0], d.full[1], d.asked, d.scale])?;
            put_u32s(w, &[d.at[0], d.at[1], d.size[0] as u32, d.size[1] as u32, d.pages, d.media.codec])?;
            w.write_all(&d.media.duration.to_le_bytes())?;
            w.write_all(&d.rgba)?;
        }
        Reply::Broken(flaw) => {
            let code = match flaw {
                Flaw::Encrypted => 1,
                Flaw::Unsupported => 2,
                // Told by FileR (it could not serve it), not by the worker.
                Flaw::Broken | Flaw::Unread => 0,
            };
            w.write_all(&[2, code])?
        }
        Reply::Missing => w.write_all(&[3])?,
        Reply::Read { offset, len } => {
            w.write_all(&[4])?;
            w.write_all(&offset.to_le_bytes())?;
            put_u32s(w, &[*len])?;
        }
        Reply::Ready => w.write_all(HELLO)?,
    }
    w.flush()
}

fn get_reply(r: &mut impl Read) -> io::Result<Reply> {
    let [tag] = get::<1>(r)?;
    Ok(match tag {
        1 => {
            let f = [get_f32(r)?, get_f32(r)?, get_f32(r)?, get_f32(r)?];
            let n = [get_u32(r)?, get_u32(r)?, get_u32(r)?, get_u32(r)?, get_u32(r)?, get_u32(r)?];
            let media = Media { duration: get_u64(r)?, codec: n[5] };
            let size = [n[2] as usize, n[3] as usize];
            // Read only within what any request lets be drawn: whether it is
            // what was asked for is told by `Painter::draw`.
            if size.contains(&0) || size[0] as u64 * size[1] as u64 > MAX_CAP {
                return Err(invalid("pixels not drawn as asked"));
            }
            let rgba = get_bytes(r, size[0] * size[1] * 4)?;
            Reply::Drawn(Drawn { full: [f[0], f[1]], asked: f[2], scale: f[3], at: [n[0], n[1]], size, rgba, pages: n[4], media })
        }
        2 => match get::<1>(r)? {
            [0] => Reply::Broken(Flaw::Broken),
            [1] => Reply::Broken(Flaw::Encrypted),
            [2] => Reply::Broken(Flaw::Unsupported),
            _ => return Err(invalid("flaw")),
        },
        3 => Reply::Missing,
        4 => Reply::Read { offset: get_u64(r)?, len: get_u32(r)? },
        _ => return Err(invalid("reply")),
    })
}

/// The most bytes FileR sends at once of what a worker reads (`feed`): a
/// worker's reading of 60 MB (an image of a PDF's) is held by neither.
const CHUNK: usize = 1 << 20;

/// What ends the bytes FileR sends for a reading (`feed`) before they
/// all came: they could not be read.
const UNREAD: u32 = u32::MAX;

/// Reads up to the worker's hello: what comes before it is skipped (the
/// lines of the test harness the worker is started from in tests). A hello
/// of another version (FileR.exe replaced by an update meanwhile) is not
/// taken: `Ok(Err)`, with what it said.
fn get_hello(r: &mut impl BufRead, hello: &[u8]) -> io::Result<Result<(), String>> {
    let mut line = Vec::new();
    for _ in 0..64 {
        line.clear();
        if (&mut *r).take(4096).read_until(b'\n', &mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line.ends_with(hello) {
            return Ok(Ok(()));
        }
        let name = &hello[..hello.iter().position(|&b| b.is_ascii_digit()).unwrap_or(0)];
        if line.windows(name.len()).any(|w| w == name) {
            return Ok(Err(String::from_utf8_lossy(&line).trim().to_string()));
        }
    }
    Err(invalid("no hello"))
}

/// A picture parsed, kept by the worker to be drawn again.
enum Picture {
    Svg(resvg::usvg::Tree),
    Pdf(crate::pdf::Document),
    Psd(crate::psd::Picture),
    Video(crate::video::Video),
}

impl Picture {
    fn parse(kind: Kind, given: Given, lang: &str) -> Result<Picture, Flaw> {
        match (kind, given) {
            (Kind::Svg, Given::Bytes(bytes)) => crate::svg::parse(&bytes, lang).map(Picture::Svg).ok_or(Flaw::Broken),
            (Kind::Pdf, Given::Served(len, page)) => crate::pdf::open(len, page).map(Picture::Pdf),
            (Kind::Psd, Given::Served(len, _)) => crate::psd::open(len).map(Picture::Psd),
            (Kind::Video, Given::Served(len, _)) => crate::video::open(len).map(Picture::Video),
            _ => Err(Flaw::Broken),
        }
    }

    fn size(&self) -> [f32; 2] {
        match self {
            Picture::Svg(tree) => crate::svg::size(tree),
            Picture::Pdf(doc) => doc.size(),
            Picture::Psd(pic) => pic.size(),
            Picture::Video(video) => video.size(),
        }
    }

    fn pages(&self) -> u32 {
        match self {
            Picture::Svg(_) | Picture::Psd(_) | Picture::Video(_) => 1,
            Picture::Pdf(doc) => doc.pages(),
        }
    }

    fn draw(&self, at: &Placed) -> Option<Vec<u8>> {
        match self {
            Picture::Svg(tree) => crate::svg::draw(tree, at),
            Picture::Pdf(doc) => crate::pdf::draw(doc, at),
            Picture::Psd(pic) => crate::psd::draw(pic, at),
            Picture::Video(video) => crate::video::draw(video, at),
        }
    }

    fn media(&self) -> Media {
        match self {
            Picture::Video(video) => video.media(),
            _ => Media::default(),
        }
    }
}

/// A worker's standard input and output, shared by the thread drawing (the
/// requests, the answers) and the threads reading a picture served
/// (`fetch`): each locks one, then the other, in turn.
struct Pipes {
    input: std::sync::Mutex<BufReader<std::fs::File>>,
    output: std::sync::Mutex<BufWriter<std::fs::File>>,
}

static PIPES: OnceLock<Pipes> = OnceLock::new();

/// While a request is answered: a picture served may be read (`fetch`).
/// Held for each reading, so that the answer waits for those under way.
static FETCHING: std::sync::Mutex<bool> = std::sync::Mutex::new(false);

/// Reads `buf.len()` bytes from `offset` of the picture served, asking
/// FileR for them: how many it had (fewer past its end). Only while a
/// request is answered (FileR serves them only then). In the worker, from
/// the threads reading it (Windows').
pub fn fetch(offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    let serving = FETCHING.lock().unwrap_or_else(|e| e.into_inner());
    if !*serving {
        return Err(io::Error::other("read while no request is answered"));
    }
    let pipes = PIPES.get().ok_or_else(|| io::Error::other("no pipes"))?;
    put_reply(&mut *pipes.output.lock().unwrap_or_else(|e| e.into_inner()), &Reply::Read { offset, len: buf.len() as u32 })?;
    let mut input = pipes.input.lock().unwrap_or_else(|e| e.into_inner());
    let mut got = 0;
    loop {
        match get_u32(&mut *input)? {
            0 => return Ok(got),
            UNREAD => return Err(io::Error::other("FileR could not read it")),
            n if n as usize > (buf.len() - got).min(CHUNK) => {
                // What comes next on the pipe is not known: the worker ends
                // (FileR is told as it is of a worker falling over).
                std::process::exit(1)
            }
            n => {
                input.read_exact(&mut buf[got..got + n as usize])?;
                got += n as usize;
            }
        }
    }
}

/// Ends the worker as out of memory (see `Allocator`): FileR says the
/// picture is too heavy.
pub fn out_of_memory() -> ! {
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
    unsafe {
        TerminateProcess(GetCurrentProcess(), OUT_OF_MEMORY);
    }
    std::process::abort()
}

/// Serves FileR as a worker, by its standard input and output, until it
/// closes them: the exit code.
pub fn serve() -> i32 {
    use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX};
    // Ended by a picture (its stack overflowed), it shows no dialog and
    // Windows Error Reporting is not called: FileR is told by the pipe.
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    // Past its memory, ended at once (see `Allocator`).
    WORKER.store(true, std::sync::atomic::Ordering::Relaxed);
    let work = std::thread::Builder::new().name("render".into()).stack_size(STACK).spawn(work);
    match work.map(|t| t.join()) {
        Ok(Ok(Ok(()))) => 0,
        _ => 1,
    }
}

fn work() -> io::Result<()> {
    use std::os::windows::io::AsHandle;
    // Read and written as they are (not by lines, nor through the standard
    // streams' locks: `fetch` reads them from other threads).
    let input = std::fs::File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let output = std::fs::File::from(io::stdout().as_handle().try_clone_to_owned()?);
    let pipes = PIPES.get_or_init(|| Pipes { input: BufReader::with_capacity(1 << 16, input).into(), output: BufWriter::with_capacity(1 << 16, output).into() });
    let out = || pipes.output.lock().unwrap_or_else(|e| e.into_inner());
    put_reply(&mut *out(), &Reply::Ready)?;
    let mut kept: Option<(u64, Picture)> = None;
    loop {
        let request = get_request(&mut *pipes.input.lock().unwrap_or_else(|e| e.into_inner()))?;
        let Some(request) = request else { break };
        *FETCHING.lock().unwrap_or_else(|e| e.into_inner()) = true;
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| answer(request, &mut kept))).unwrap_or_else(|_| {
            kept = None;
            Reply::Broken(Flaw::Broken)
        });
        // Once the readings under way are done.
        *FETCHING.lock().unwrap_or_else(|e| e.into_inner()) = false;
        put_reply(&mut *out(), &reply)?;
    }
    Ok(())
}

fn answer(r: Request, kept: &mut Option<(u64, Picture)>) -> Reply {
    std::thread::sleep(r.pause);
    if let Some(given) = r.given {
        // The one kept is let go of first.
        *kept = None;
        match Picture::parse(r.kind, given, &r.lang) {
            Ok(p) => *kept = Some((r.doc, p)),
            Err(flaw) => return Reply::Broken(flaw),
        }
    }
    let Some((_, picture)) = kept.as_ref().filter(|(id, _)| *id == r.doc) else { return Reply::Missing };
    let full = picture.size();
    let Some(at) = placed(full, &r.view, r.max_side) else { return Reply::Broken(Flaw::Broken) };
    match picture.draw(&at) {
        Some(rgba) => Reply::Drawn(Drawn { full, asked: at.asked, scale: at.scale, at: at.at, size: at.size.map(|v| v as usize), rgba, pages: picture.pages(), media: picture.media() }),
        None => Reply::Broken(Flaw::Broken),
    }
}

/// Whether this process is a worker (see `Allocator`).
static WORKER: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// FileR's allocator: the system's. In a worker, memory refused (past what
/// its job lets it have) ends it at once, with `OUT_OF_MEMORY`: Rust would
/// abort, a fail-fast that calls Windows Error Reporting.
struct Allocator;

#[global_allocator]
static ALLOCATOR: Allocator = Allocator;

/// `p`, unless it is none in a worker: then the worker ends.
#[inline]
fn given(p: *mut u8) -> *mut u8 {
    if p.is_null() && WORKER.load(std::sync::atomic::Ordering::Relaxed) {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        unsafe {
            TerminateProcess(GetCurrentProcess(), OUT_OF_MEMORY);
        }
    }
    p
}

unsafe impl std::alloc::GlobalAlloc for Allocator {
    unsafe fn alloc(&self, layout: std::alloc::Layout) -> *mut u8 {
        given(std::alloc::System.alloc(layout))
    }

    unsafe fn alloc_zeroed(&self, layout: std::alloc::Layout) -> *mut u8 {
        given(std::alloc::System.alloc_zeroed(layout))
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: std::alloc::Layout, new_size: usize) -> *mut u8 {
        given(std::alloc::System.realloc(ptr, layout, new_size))
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: std::alloc::Layout) {
        std::alloc::System.dealloc(ptr, layout)
    }
}

/// The port the workers' jobs tell by which of them were refused memory
/// past their limits (see `refused`).
fn port() -> Result<usize, String> {
    static PORT: OnceLock<Result<usize, String>> = OnceLock::new();
    PORT.get_or_init(|| {
        use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
        let port = unsafe { windows_sys::Win32::System::IO::CreateIoCompletionPort(INVALID_HANDLE_VALUE, std::ptr::null_mut(), 0, 1) };
        match port.is_null() {
            true => Err(io::Error::last_os_error().to_string()),
            false => Ok(port as usize),
        }
    })
    .clone()
}

/// A worker's job: it ends the worker once FileR ends (its handle is
/// closed then, and never before) or lets go of it, and bounds the memory
/// it may take (`memory`, as asked: `Ask::memory`); it holds the worker
/// alone: it can start no process (one taken over by a picture would start
/// one out of these bounds). It tells by `port` if the worker was refused
/// memory (`refused`), by a number of its own (`key`): what the job of a worker
/// let go of tells late is not taken for another's, though the process id
/// is used again.
struct Job {
    handle: std::os::windows::io::OwnedHandle,
    /// What it tells its port by: a number of its own, never used again.
    key: usize,
    /// The memory its worker may take.
    memory: usize,
}

/// What a job's port says of a process refused memory past its limit (its
/// id in place of the overlapped structure).
const JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT: u32 = 9;

impl Job {
    fn new(memory: usize) -> Result<Job, String> {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::JobObjects::*;
        let port = port()?;
        unsafe {
            // Not inherited: the worker does not hold it (it would keep
            // itself from being ended with it).
            let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if handle.is_null() {
                return Err(io::Error::last_os_error().to_string());
            }
            static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(1);
            let job = Job { handle: OwnedHandle::from_raw_handle(handle), key: NEXT.fetch_add(1, Ordering::Relaxed), memory };
            let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION | JOB_OBJECT_LIMIT_ACTIVE_PROCESS;
            limits.BasicLimitInformation.ActiveProcessLimit = 1;
            limits.ProcessMemoryLimit = memory;
            let assoc = JOBOBJECT_ASSOCIATE_COMPLETION_PORT { CompletionKey: job.key as *mut std::ffi::c_void, CompletionPort: port as windows_sys::Win32::Foundation::HANDLE };
            let set = SetInformationJobObject(handle, JobObjectExtendedLimitInformation, &limits as *const _ as *const std::ffi::c_void, std::mem::size_of_val(&limits) as u32) != 0
                && SetInformationJobObject(handle, JobObjectAssociateCompletionPortInformation, &assoc as *const _ as *const std::ffi::c_void, std::mem::size_of_val(&assoc) as u32) != 0;
            match set {
                true => Ok(job),
                false => Err(io::Error::last_os_error().to_string()),
            }
        }
    }

    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.handle.as_raw_handle()
    }
}

/// The workers refused memory past their limit, as their jobs' port said,
/// not yet asked about (`refused`): the number each job tells by
/// (`Job::key`), and the process.
static REFUSED: std::sync::Mutex<Vec<(usize, u32)>> = std::sync::Mutex::new(Vec::new());

/// Whether the worker of the job telling by `key` was refused memory past
/// its limit since it was last asked: what the jobs' port says is taken
/// (of the others, kept for them).
fn refused(key: usize) -> bool {
    let mut refused = told();
    let was = refused.iter().any(|&(k, _)| k == key);
    refused.retain(|&(k, _)| k != key);
    was
}

/// The workers refused memory not yet asked about (`REFUSED`), with those
/// the jobs' port tells of now.
fn told() -> std::sync::MutexGuard<'static, Vec<(usize, u32)>> {
    let mut refused = REFUSED.lock().unwrap_or_else(|e| e.into_inner());
    let Ok(port) = port() else { return refused };
    loop {
        let (mut message, mut key, mut overlapped) = (0u32, 0usize, std::ptr::null_mut());
        if unsafe { windows_sys::Win32::System::IO::GetQueuedCompletionStatus(port as windows_sys::Win32::Foundation::HANDLE, &mut message, &mut key, &mut overlapped, 0) } == 0 {
            break;
        }
        let told = (key, overlapped as usize as u32);
        if message == JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT && !refused.contains(&told) {
            refused.push(told);
        }
    }
    refused
}

/// How long a worker that found a picture broken is waited on for its job
/// to tell it was refused memory (see `refused_within`).
const REFUSAL_WAIT: Duration = Duration::from_millis(500);

/// The worker of the job telling by `key` was refused memory (see
/// `refused`), its job waited on up to `wait` to tell so, while `wanted`:
/// a job tells by its port, at times a while after the worker was refused
/// (and answered).
fn refused_within(key: usize, wait: Duration, wanted: &dyn Fn() -> bool) -> bool {
    #[cfg(test)]
    REFUSAL_WAITS.with(|w| w.set(w.get() + 1));
    let until = Instant::now() + wait;
    loop {
        if refused(key) {
            return true;
        }
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() || !wanted() {
            return false;
        }
        std::thread::sleep(left.min(Duration::from_millis(10)));
    }
}

#[cfg(test)]
thread_local! {
    /// How many times a worker was waited on for its job to tell it was
    /// refused memory (`refused_within`), on this thread.
    static REFUSAL_WAITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The exchanges with a worker on this thread fall over (panic) once
    /// it answers, as a test would have them.
    static FALL_OVER: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The arguments a worker is started with: `WORKER_ARG`.
#[cfg(not(test))]
fn worker_args() -> &'static str {
    WORKER_ARG
}

/// In tests, the test executable runs `tests::worker_process` alone (as a
/// worker, `tests::WORKER_VAR` set, see `Worker::start`).
#[cfg(test)]
fn worker_args() -> &'static str {
    "--exact render::tests::worker_process --ignored --test-threads=1 -q"
}

/// The file FileR runs from, as it is named now. An update waiting for
/// FileR to restart renamed it (`<exe>.old`), the new version in its place:
/// `current_exe` (the name it was started by) is that new version, which
/// would not speak to this one.
fn running_exe() -> io::Result<std::path::PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, QueryFullProcessImageNameW};
    let mut name = vec![0u16; 32768];
    let mut len = name.len() as u32;
    if unsafe { QueryFullProcessImageNameW(GetCurrentProcess(), 0, name.as_mut_ptr(), &mut len) } == 0 {
        return std::env::current_exe();
    }
    Ok(std::ffi::OsString::from_wide(&name[..len as usize]).into())
}

/// A worker's process.
struct Process {
    handle: std::os::windows::io::OwnedHandle,
}

impl Process {
    fn raw(&self) -> windows_sys::Win32::Foundation::HANDLE {
        use std::os::windows::io::AsRawHandle;
        self.handle.as_raw_handle()
    }

    /// Another handle of it.
    fn try_clone(&self) -> io::Result<Process> {
        Ok(Process { handle: self.handle.try_clone()? })
    }

    fn ended(&self) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
    }

    #[cfg(test)]
    fn id(&self) -> u32 {
        unsafe { windows_sys::Win32::System::Threading::GetProcessId(self.raw()) }
    }

    /// Its integrity level (the last part of its label: `SECURITY_MANDATORY_*_RID`).
    #[cfg(test)]
    fn integrity(&self) -> Option<u32> {
        token_integrity(self.raw())
    }

    /// Ends it, at once (waiting a while for it to be gone), and how it
    /// ended.
    fn end(&self) -> Option<u32> {
        use windows_sys::Win32::System::Threading::{GetExitCodeProcess, TerminateProcess, WaitForSingleObject};
        let mut code = 0u32;
        unsafe {
            TerminateProcess(self.raw(), 1);
            WaitForSingleObject(self.raw(), 5000);
            (GetExitCodeProcess(self.raw(), &mut code) != 0).then_some(code)
        }
    }
}

/// The integrity level of the process `process` (the last part of its
/// token's label: `SECURITY_MANDATORY_*_RID`).
#[cfg(test)]
fn token_integrity(process: windows_sys::Win32::Foundation::HANDLE) -> Option<u32> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Security::{GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation, TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    let mut token = std::ptr::null_mut();
    if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
        return None;
    }
    let token = unsafe { OwnedHandle::from_raw_handle(token) };
    let mut label = [0usize; 16];
    let mut size = 0u32;
    if unsafe { GetTokenInformation(token.as_raw_handle(), TokenIntegrityLevel, label.as_mut_ptr().cast(), std::mem::size_of_val(&label) as u32, &mut size) } == 0 {
        return None;
    }
    let sid = unsafe { (*label.as_ptr().cast::<TOKEN_MANDATORY_LABEL>()).Label.Sid };
    unsafe { Some(*GetSidSubAuthority(sid, u32::from(*GetSidSubAuthorityCount(sid)) - 1)) }
}

/// FileR's token at the low integrity level, a worker's: whatever a picture
/// makes of it, it may write, open for writing or send messages only to what
/// a low process may, not to FileR's files, to FileR, nor to the user's
/// other programs (#617). It may read what FileR may (its own file, the
/// fonts the user installed).
fn low_token() -> io::Result<std::os::windows::io::OwnedHandle> {
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Security::*;
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    let mut own = std::ptr::null_mut();
    if unsafe { OpenProcessToken(GetCurrentProcess(), TOKEN_DUPLICATE | TOKEN_QUERY, &mut own) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let own = unsafe { OwnedHandle::from_raw_handle(own) };
    let mut low = std::ptr::null_mut();
    let access = TOKEN_QUERY | TOKEN_DUPLICATE | TOKEN_ASSIGN_PRIMARY | TOKEN_ADJUST_DEFAULT;
    if unsafe { DuplicateTokenEx(own.as_raw_handle(), access, std::ptr::null(), SecurityImpersonation, TokenPrimary, &mut low) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let low = unsafe { OwnedHandle::from_raw_handle(low) };
    // windows-sys has it under a feature FileR does not take.
    const SE_GROUP_INTEGRITY: u32 = 0x20;
    let mut sid = [0usize; SECURITY_MAX_SID_SIZE as usize / std::mem::size_of::<usize>() + 1];
    let mut size = std::mem::size_of_val(&sid) as u32;
    if unsafe { CreateWellKnownSid(WinLowLabelSid, std::ptr::null_mut(), sid.as_mut_ptr().cast(), &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let label = TOKEN_MANDATORY_LABEL { Label: SID_AND_ATTRIBUTES { Sid: sid.as_mut_ptr().cast(), Attributes: SE_GROUP_INTEGRITY } };
    let len = std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32 + size;
    if unsafe { SetTokenInformation(low.as_raw_handle(), TokenIntegrityLevel, (&label as *const TOKEN_MANDATORY_LABEL).cast(), len) } == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(low)
}

/// Starts `exe` with `args` (and `env` added to FileR's variables) as a
/// worker: at the low integrity level (`low_token`); with no window, and no
/// "working in background" pointer (it shows none, and never takes
/// messages: Windows would show the pointer for seconds); put in `job`
/// before it runs; given the two pipes as its standard input and output,
/// and no other handle (none FileR's shell extensions or the program that
/// started FileR left inheritable). Not started at all if it cannot be
/// started so. The process, and the pipes to its input and from its
/// output.
fn spawn(exe: &std::path::Path, args: &str, env: &[(String, String)], job: &Job) -> io::Result<(Process, std::fs::File, std::fs::File)> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
    use windows_sys::Win32::Foundation::{SetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};
    use windows_sys::Win32::System::JobObjects::AssignProcessToJobObject;
    use windows_sys::Win32::System::Pipes::CreatePipe;
    use windows_sys::Win32::System::Threading::*;
    let pipe = || -> io::Result<(OwnedHandle, OwnedHandle)> {
        let (mut r, mut w): (HANDLE, HANDLE) = (std::ptr::null_mut(), std::ptr::null_mut());
        if unsafe { CreatePipe(&mut r, &mut w, std::ptr::null(), 1 << 16) } == 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { (OwnedHandle::from_raw_handle(r), OwnedHandle::from_raw_handle(w)) })
    };
    let (its_input, to_it) = pipe()?;
    let (from_it, its_output) = pipe()?;
    // Inheritable only to be listed for it (and closed here once it has
    // them).
    for h in [&its_input, &its_output] {
        if unsafe { SetHandleInformation(h.as_raw_handle(), HANDLE_FLAG_INHERIT, HANDLE_FLAG_INHERIT) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    let handles: [HANDLE; 2] = [its_input.as_raw_handle(), its_output.as_raw_handle()];
    let mut size = 0usize;
    unsafe {
        InitializeProcThreadAttributeList(std::ptr::null_mut(), 1, 0, &mut size);
    }
    // Aligned as a pointer is.
    let mut list = vec![0usize; size.div_ceil(std::mem::size_of::<usize>()).max(1)];
    let attributes = list.as_mut_ptr() as LPPROC_THREAD_ATTRIBUTE_LIST;
    if unsafe { InitializeProcThreadAttributeList(attributes, 1, 0, &mut size) } == 0 {
        return Err(io::Error::last_os_error());
    }
    struct Attributes(LPPROC_THREAD_ATTRIBUTE_LIST);
    impl Drop for Attributes {
        fn drop(&mut self) {
            unsafe { DeleteProcThreadAttributeList(self.0) }
        }
    }
    let attributes = Attributes(attributes);
    if unsafe { UpdateProcThreadAttribute(attributes.0, 0, PROC_THREAD_ATTRIBUTE_HANDLE_LIST as usize, handles.as_ptr() as *const std::ffi::c_void, std::mem::size_of_val(&handles), std::ptr::null_mut(), std::ptr::null()) } == 0 {
        return Err(io::Error::last_os_error());
    }
    let mut startup: STARTUPINFOEXW = unsafe { std::mem::zeroed() };
    startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
    startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES | STARTF_FORCEOFFFEEDBACK;
    startup.StartupInfo.hStdInput = handles[0];
    startup.StartupInfo.hStdOutput = handles[1];
    startup.lpAttributeList = attributes.0;
    let wide = |s: &std::ffi::OsStr| s.encode_wide().collect::<Vec<u16>>();
    let application: Vec<u16> = wide(exe.as_os_str()).into_iter().chain([0]).collect();
    let mut line: Vec<u16> = "\"".encode_utf16().chain(wide(exe.as_os_str())).chain("\" ".encode_utf16()).chain(args.encode_utf16()).chain([0]).collect();
    // FileR's variables, and those added (none but in tests).
    let block: Option<Vec<u16>> = (!env.is_empty()).then(|| {
        let mut block = Vec::new();
        let added = |k: &std::ffi::OsStr| env.iter().any(|(n, _)| std::ffi::OsStr::new(n).eq_ignore_ascii_case(k));
        for (k, v) in std::env::vars_os().filter(|(k, _)| !added(k)) {
            block.extend(wide(&k).into_iter().chain([u16::from(b'=')]).chain(wide(&v)).chain([0]));
        }
        for (k, v) in env {
            block.extend(k.encode_utf16().chain([u16::from(b'=')]).chain(v.encode_utf16()).chain([0]));
        }
        block.push(0);
        block
    });
    let flags = CREATE_NO_WINDOW | CREATE_SUSPENDED | EXTENDED_STARTUPINFO_PRESENT | if block.is_some() { CREATE_UNICODE_ENVIRONMENT } else { 0 };
    let token = low_token()?;
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let made = unsafe {
        CreateProcessAsUserW(
            token.as_raw_handle(),
            application.as_ptr(),
            line.as_mut_ptr(),
            std::ptr::null(),
            std::ptr::null(),
            1,
            flags,
            block.as_ref().map_or(std::ptr::null(), |b| b.as_ptr() as *const std::ffi::c_void),
            std::ptr::null(),
            &startup.StartupInfo,
            &mut started,
        )
    } != 0;
    let why = io::Error::last_os_error();
    // Its ends of the pipes are its own now.
    drop(attributes);
    drop((its_input, its_output));
    if !made {
        return Err(why);
    }
    let process = Process { handle: unsafe { OwnedHandle::from_raw_handle(started.hProcess) } };
    let thread = unsafe { OwnedHandle::from_raw_handle(started.hThread) };
    if unsafe { AssignProcessToJobObject(job.raw(), process.raw()) } == 0 || unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
        let why = io::Error::last_os_error();
        process.end();
        return Err(why);
    }
    Ok((process, std::fs::File::from(to_it), std::fs::File::from(from_it)))
}

/// Why a worker gave no reply.
enum Gone {
    /// It said hello as another version.
    OtherVersion,
    /// It ended (why).
    Ended(String),
    /// It said what it should not have (what).
    Wrong(String),
}

/// A request as it is written: up to the picture's bytes, and the picture
/// if they are sent.
type Sent = (Vec<u8>, Option<Arc<Doc>>);

/// A worker process, and the threads writing what it is asked (which may
/// take a while: a worker reads its request only once it is done with the
/// one before) and reading what it answers.
struct Worker {
    process: Process,
    /// Its job (closed with it: it ends it, if it did not end).
    job: Job,
    requests: Sender<Sent>,
    /// Its input, for the bytes of a picture served (written by `feed`,
    /// only while it reads them: never as a request is written).
    input: Arc<Input>,
    replies: Receiver<Result<Reply, Gone>>,
    /// It said hello: it started, and is of this version.
    ready: bool,
    /// The picture it keeps.
    doc: Option<u64>,
    /// How many answers were read from it.
    #[cfg(test)]
    read: Arc<std::sync::atomic::AtomicUsize>,
}

/// A reading of a picture served (`Reply::Read`): `len` bytes from
/// `offset` of `doc`'s file, sent to the worker's input `to` for the
/// exchange `serving`.
struct Feed {
    doc: Arc<Doc>,
    offset: u64,
    len: u32,
    to: Arc<Input>,
    serving: Arc<Serving>,
}

/// A worker's input, what is written to it written whole: what a player is
/// told comes between the bytes of its file (see `play`).
struct Input(std::sync::Mutex<std::fs::File>);

impl Input {
    fn new(file: std::fs::File) -> Input {
        Input(std::sync::Mutex::new(file))
    }

    fn write_all(&self, bytes: &[u8]) -> io::Result<()> {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).write_all(bytes)
    }
}

/// What an exchange with a worker serves it of a picture's file.
#[derive(Default)]
struct Serving {
    /// The exchange is under way: what it asks is sent (and the file kept
    /// open once opened).
    live: AtomicBool,
    /// A reading is under way (asked for, not all sent): the worker asks
    /// for none other before it read all of it (see `fetch`).
    reading: AtomicBool,
    /// A reading could not be done (`UNREAD` was sent).
    unread: AtomicBool,
}

/// Reads what workers ask of the files served to them, one reading at a
/// time on each drive (or server), on a thread of its own, as the lanes
/// read the images (`background::Lanes`): a drive that does not answer
/// holds up its own thread only, not the worker (which waits on its pipe,
/// and is ended as any other), nor FileR. Each reading holds off the end of
/// the process while it is under way (`platform::path_ask`, #548).
fn feed(f: Feed) {
    let Some(served) = f.doc.served() else { return };
    let path = served.path.clone();
    to_feeder(&path, Feeding::Read(f));
}

/// What the thread feeding a drive's files does.
enum Feeding {
    Read(Feed),
    /// Closes a file served (see `Served::close`).
    Close(Held),
}

/// The threads feeding each drive (or server), by its root.
fn feeders() -> &'static std::sync::Mutex<std::collections::HashMap<String, Sender<Feeding>>> {
    static FEEDERS: OnceLock<std::sync::Mutex<std::collections::HashMap<String, Sender<Feeding>>>> = OnceLock::new();
    FEEDERS.get_or_init(Default::default)
}

/// Hands `what` to the thread feeding the drive (or server) of `path`. One
/// gone (it could not be started, or fell over) is started again, once;
/// should none be, what it was to do is done here: a reading is told it
/// could not be done, a file closed.
fn to_feeder(path: &std::path::Path, what: Feeding) {
    let root = drive_of(path);
    let mut feeders = feeders().lock().unwrap_or_else(|e| e.into_inner());
    let mut what = what;
    for _ in 0..2 {
        let feeder = feeders.entry(root.clone()).or_insert_with(start_feeder);
        match feeder.send(what) {
            Ok(()) => return,
            Err(std::sync::mpsc::SendError(back)) => {
                feeders.remove(&root);
                what = back;
            }
        }
    }
    drop(feeders);
    match what {
        Feeding::Read(f) => reading_done(&f.serving, &f.to, UNREAD),
        Feeding::Close(held) => drop(held),
    }
}

/// Starts a thread feeding a drive's files (see `feed`): what it is handed,
/// in turn.
fn start_feeder() -> Sender<Feeding> {
    let (tx, rx) = channel::<Feeding>();
    let _ = std::thread::Builder::new().name("render feed".into()).spawn(move || {
        for what in rx {
            match what {
                Feeding::Read(f) => fed(&f),
                Feeding::Close(held) => drop(held),
            }
        }
    });
    tx
}

/// A reading of `s` done, the length `last` sent to the worker's input
/// `to` (`UNREAD`: it could not be): so noted before the worker may ask for
/// another (once it read this).
fn reading_done(s: &Serving, to: &Input, last: u32) {
    if last == UNREAD {
        s.unread.store(true, Ordering::SeqCst);
    }
    s.reading.store(false, Ordering::SeqCst);
    let _ = to.write_all(&last.to_le_bytes());
}

/// Sends the worker what `f` asks for of its file, `CHUNK` by `CHUNK`,
/// then a length of none; `UNREAD` if it cannot be read (or is no longer
/// as it was). Not once it is no longer wanted: the worker is ended then
/// (and writing to it fails).
fn fed(f: &Feed) {
    use std::os::windows::fs::FileExt;
    let Some(served) = f.doc.served() else { return };
    let s = &*f.serving;
    if !s.live.load(Ordering::SeqCst) {
        return;
    }
    let to = &*f.to;
    let done = |to: &Input, last: u32| reading_done(s, to, last);
    let Some(_ask) = crate::platform::path_ask(&served.path) else { return done(to, UNREAD) };
    #[cfg(test)]
    slowly(slow_feeds(), &served.path);
    let file = match served.file(s) {
        Ok(file) => file,
        Err(_) if !s.live.load(Ordering::SeqCst) => return,
        Err(_) => return done(to, UNREAD),
    };
    let mut buf = vec![0u8; 4 + CHUNK.min(f.len as usize)];
    let (mut at, end) = (f.offset, f.offset.saturating_add(u64::from(f.len)));
    while at < end {
        let want = ((end - at) as usize).min(CHUNK);
        let n = match file.seek_read(&mut buf[4..4 + want], at) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return done(to, UNREAD),
        };
        buf[..4].copy_from_slice(&(n as u32).to_le_bytes());
        if !s.live.load(Ordering::SeqCst) || to.write_all(&buf[..4 + n]).is_err() {
            return;
        }
        at += n as u64;
        #[cfg(test)]
        served.fed.fetch_add(n as u64, Ordering::Relaxed);
    }
    done(to, 0);
}

/// How a request to a worker went.
enum Exchange {
    Reply(Reply),
    Stopped,
    TooSlow,
    /// The worker is of another version (it was asked nothing).
    OtherVersion,
    /// The worker ended (or could not be written to), and why, if known.
    Ended(Option<String>),
    /// The worker said what it should not have (what).
    Wrong(String),
}

impl Worker {
    fn start(memory: usize, env: &[(String, String)]) -> Result<Worker, String> {
        let job = Job::new(memory)?;
        let exe = running_exe().map_err(|e| e.to_string())?;
        #[cfg(test)]
        let env = &[env, &[(tests::WORKER_VAR.to_string(), "1".to_string())]].concat();
        let (process, mut to_it, from_it) = spawn(&exe, worker_args(), env, &job).map_err(|e| e.to_string())?;
        #[cfg(test)]
        tests::started().lock().unwrap().push((process.id(), job.key));
        let input = match to_it.try_clone() {
            Ok(input) => Arc::new(Input::new(input)),
            Err(e) => {
                process.end();
                return Err(e.to_string());
            }
        };
        let (requests, asked) = channel::<Sent>();
        let (tx, replies) = sync_channel(0);
        let threads = std::thread::Builder::new().name("render requests".into()).spawn(move || {
            // Until it is let go of (or no longer reads: it was ended).
            for (head, doc) in asked {
                let bytes: &[u8] = match doc.as_deref().map(|d| &d.source) {
                    Some(Source::Bytes(b)) => b,
                    _ => &[],
                };
                let sent = to_it.write_all(&head).and_then(|()| to_it.write_all(bytes)).and_then(|()| to_it.flush());
                if sent.is_err() {
                    return;
                }
            }
        });
        let read = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        #[cfg(test)]
        let counted = read.clone();
        let threads = threads.and_then(|_| std::thread::Builder::new().name("render replies".into()).spawn(move || read_replies(from_it, tx, &read)));
        if let Err(e) = threads {
            process.end();
            return Err(e.to_string());
        }
        Ok(Worker {
            process,
            job,
            requests,
            input,
            replies,
            ready: false,
            doc: None,
            #[cfg(test)]
            read: counted,
        })
    }

    /// Asks it to draw `ask` (giving it the picture with it if `given`),
    /// once it said hello, and waits for its answer while it is wanted, no
    /// longer than its timeout (nor `HELLO_WAIT` for its hello), serving it
    /// the bytes it reads of a picture served meanwhile (`feed`). Nothing
    /// waits on the worker: what it is asked is written by a thread of its
    /// own.
    fn exchange(&mut self, ask: &Ask, given: bool, wanted: &dyn Fn() -> bool) -> Exchange {
        // Once it is over, however (should it fall over too): what is
        // still to be read for it is not, and its file is let go of.
        struct Over<'a>(&'a Serving, &'a Doc);
        impl Drop for Over<'_> {
            fn drop(&mut self) {
                self.0.live.store(false, Ordering::SeqCst);
                if let Some(served) = self.1.served() {
                    served.close();
                }
            }
        }
        let serving = Arc::new(Serving { live: AtomicBool::new(true), ..Default::default() });
        let over = Over(&serving, &ask.doc);
        let done = self.exchange_feeding(ask, given, wanted, &serving);
        drop(over);
        match done {
            // Its file could not be read as it was (as FileR told it).
            Exchange::Reply(Reply::Broken(Flaw::Broken)) if serving.unread.load(Ordering::SeqCst) => Exchange::Reply(Reply::Broken(Flaw::Unread)),
            done => done,
        }
    }

    fn exchange_feeding(&mut self, ask: &Ask, given: bool, wanted: &dyn Fn() -> bool, serving: &Arc<Serving>) -> Exchange {
        let start = Instant::now();
        // Once the process is ending, a file served is let go of at once:
        // its drive may keep the process from ending while it is open
        // (#494).
        let ending = ask.doc.served().map(|s| crate::platform::PathAsks::new(&s.path));
        let mut sent = false;
        // When it was last asked whether the picture is still wanted (and
        // the times, and the process, looked at): every `POLL`, whatever
        // the worker says meanwhile (one reading on and on, faster, would
        // otherwise never be).
        let mut looked = start;
        loop {
            let got = if self.ready && !sent {
                // Nothing is to come before it is asked: what came is not
                // taken for the answer (nor was it read on, `read_replies`).
                match self.replies.try_recv() {
                    Err(TryRecvError::Empty) => {
                        // The bytes of a picture served are not written: it
                        // reads them.
                        let bytes = (given && matches!(ask.doc.source, Source::Bytes(_))).then(|| ask.doc.clone());
                        if self.requests.send((put_request(ask, given), bytes)).is_err() {
                            return Exchange::Ended(None);
                        }
                        sent = true;
                        continue;
                    }
                    Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
                    Ok(got) => Ok(got),
                }
            } else {
                self.replies.recv_timeout(POLL)
            };
            let waited = matches!(got, Err(RecvTimeoutError::Timeout));
            match got {
                Ok(Ok(Reply::Ready)) => self.ready = true,
                Ok(Ok(Reply::Read { offset, len })) if sent => match ask.doc.served() {
                    // A reading at a time: none is asked for before the one
                    // under way was read (the worker reads it as it asked).
                    Some(_) if serving.reading.swap(true, Ordering::SeqCst) => return Exchange::Wrong("read again before it was served".into()),
                    Some(_) => feed(Feed { doc: ask.doc.clone(), offset, len, to: self.input.clone(), serving: serving.clone() }),
                    None => return Exchange::Wrong("read a picture not served".into()),
                },
                Ok(Ok(reply)) if sent => {
                    #[cfg(test)]
                    if FALL_OVER.with(std::cell::Cell::get) {
                        panic!("the exchange falls over, as the test asks");
                    }
                    return Exchange::Reply(reply);
                }
                Ok(Ok(_)) => return Exchange::Wrong("answered what it was not asked".into()),
                Ok(Err(Gone::OtherVersion)) => return Exchange::OtherVersion,
                Ok(Err(Gone::Ended(why))) => return Exchange::Ended(Some(why)),
                Ok(Err(Gone::Wrong(what))) => return Exchange::Wrong(what),
                Err(RecvTimeoutError::Disconnected) => return Exchange::Ended(None),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if !waited && looked.elapsed() < POLL {
                continue;
            }
            looked = Instant::now();
            if !wanted() || ending.as_ref().is_some_and(|e| e.ending()) {
                return Exchange::Stopped;
            }
            if !self.ready && start.elapsed() >= HELLO_WAIT.min(ask.timeout) {
                return Exchange::Ended(Some(format!("no answer within {} seconds", HELLO_WAIT.min(ask.timeout).as_secs())));
            }
            if start.elapsed() >= ask.timeout {
                return Exchange::TooSlow;
            }
            // Ended, though its pipe is not closed (held by a process that
            // started meanwhile, inheriting it).
            if self.process.ended() {
                return Exchange::Ended(None);
            }
        }
    }

    /// Ends it, at once, and how it ended.
    fn end(self) -> Option<u32> {
        self.process.end()
    }
}

/// Reads what a worker answers, and hands it on as it is taken, until it
/// ends: one at a time (an answer may be of 128 MB), what it answers past
/// what it is asked not read on meanwhile. Counts in `read` the answers
/// read.
fn read_replies(out: std::fs::File, tx: SyncSender<Result<Reply, Gone>>, read: &std::sync::atomic::AtomicUsize) {
    let mut out = BufReader::with_capacity(1 << 16, out);
    let hello = match get_hello(&mut out, HELLO) {
        Ok(Ok(())) => Ok(Reply::Ready),
        Ok(Err(_)) => Err(Gone::OtherVersion),
        Err(e) => Err(Gone::Ended(e.to_string())),
    };
    let well = hello.is_ok();
    if tx.send(hello).is_err() || !well {
        return;
    }
    loop {
        match get_reply(&mut out) {
            Ok(reply) => {
                read.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                if tx.send(Ok(reply)).is_err() {
                    return;
                }
            }
            Err(e) => {
                let gone = match e.kind() {
                    io::ErrorKind::InvalidData => Gone::Wrong(e.to_string()),
                    _ => Gone::Ended(e.to_string()),
                };
                let _ = tx.send(Err(gone));
                return;
            }
        }
    }
}

/// Whether `d` is what a worker draws for `ask`: where `placed` puts it, of
/// as many pixels. Else the worker is not taken at its word (an `f32` not
/// one, or a side longer than a texture's, would stop FileR).
fn as_asked(d: &Drawn, ask: &Ask) -> bool {
    let size = [d.size[0] as u32, d.size[1] as u32];
    placed(d.full, &ask.view, ask.max_side).is_some_and(|p| p.asked == d.asked && p.scale == d.scale && p.at == d.at && p.size == size && d.size.iter().all(|&s| s as u32 as usize == s))
        && d.rgba.len() == d.size[0] * d.size[1] * 4
}

/// Draws pictures in worker processes, one at a time: a worker for each
/// kind of picture (each in a job of its own, see `Job`), started the first time
/// one of the kind is drawn, kept while it is well (a folder of SVGs and
/// PDFs does not start one for each), ended once a picture is no longer
/// wanted while it draws it, takes too long, or when let go of.
#[derive(Default)]
pub struct Painter {
    workers: [Option<Worker>; KINDS],
    /// The kind last drawn.
    #[cfg(test)]
    last: usize,
    /// Variables set for the workers (none but in tests: what they are to
    /// do).
    env: Vec<(String, String)>,
    /// How the last worker ended.
    #[cfg(test)]
    ended: Option<u32>,
}

/// How many kinds of pictures there are (`Kind`).
const KINDS: usize = 4;

impl Painter {
    /// Draws `ask`; `wanted` says whether it still is (asked every `POLL`).
    pub fn draw(&mut self, ask: &Ask, wanted: &dyn Fn() -> bool) -> Outcome {
        let kind = ask.doc.kind;
        let k = kind.index();
        #[cfg(test)]
        {
            self.last = k;
        }
        loop {
            // One that ended meanwhile (ended from outside) is not asked;
            // nor one its job told late (after it answered) it was refused
            // memory: what it draws would be said to lack what was refused
            // before. Nor one given other memory than this one may take
            // (the options changed, #623).
            let memory = ask.memory();
            if self.workers[k].as_ref().is_some_and(|w| w.process.ended() || w.job.memory != memory || refused(w.job.key)) {
                self.end(k);
            }
            let w = match &mut self.workers[k] {
                Some(w) => w,
                None => match Worker::start(memory, &self.env) {
                    Ok(w) => self.workers[k].insert(w),
                    Err(why) => return Outcome::Failed(Failure::NoWorker(why)),
                },
            };
            let given = w.doc != Some(ask.doc.id);
            let outcome = match w.exchange(ask, given, wanted) {
                Exchange::Reply(Reply::Drawn(d)) if as_asked(&d, ask) => {
                    w.doc = Some(ask.doc.id);
                    // Refused memory, what it drew lacks what it was
                    // refused (a PDF's renderer leaves it out): not shown
                    // (#623). It is let go of: what it keeps is not left
                    // so, nor is the next one drawn so unknown (its job
                    // tells of a process once).
                    match refused(w.job.key) {
                        true => {
                            self.end(k);
                            Outcome::Failed(Failure::OutOfMemory)
                        }
                        false => Outcome::Drawn(d),
                    }
                }
                Exchange::Reply(Reply::Drawn(d)) => {
                    self.end(k);
                    Outcome::Failed(Failure::NoWorker(format!("drew {} × {} pixels, not as asked", d.size[0], d.size[1])))
                }
                // Given again, with the picture.
                Exchange::Reply(Reply::Missing) if !given => {
                    w.doc = None;
                    continue;
                }
                // Refused memory meanwhile, it is let go of, as when it drew
                // (what it draws next would be said to lack what this one
                // was refused): what it found broken may have been short of
                // memory. Its job may tell so a while after it answered: a
                // PDF found broken waits for it (`REFUSAL_WAIT`, while
                // wanted), none other (an SVG's worker refused memory ends
                // itself, by its allocator: it does not answer).
                Exchange::Reply(Reply::Broken(flaw)) if refused(w.job.key) || (flaw == Flaw::Broken && kind == Kind::Pdf && refused_within(w.job.key, REFUSAL_WAIT, wanted)) => {
                    self.end(k);
                    match flaw {
                        Flaw::Broken => Outcome::Failed(Failure::OutOfMemory),
                        flaw => Outcome::Broken(flaw),
                    }
                }
                Exchange::Reply(Reply::Broken(flaw)) => {
                    w.doc = None;
                    Outcome::Broken(flaw)
                }
                Exchange::Reply(_) => {
                    w.doc = None;
                    if refused(w.job.key) {
                        self.end(k);
                    }
                    Outcome::Broken(Flaw::Broken)
                }
                Exchange::Stopped => {
                    self.end(k);
                    Outcome::Stopped
                }
                Exchange::TooSlow => {
                    self.end(k);
                    Outcome::Failed(Failure::TooSlow)
                }
                Exchange::OtherVersion => {
                    self.end(k);
                    Outcome::Failed(Failure::OtherVersion)
                }
                Exchange::Wrong(what) => {
                    self.end(k);
                    Outcome::Failed(Failure::NoWorker(what))
                }
                // Ended by its allocator, refused memory (an SVG's), or
                // refused memory as it ended: out of memory; else out of
                // stack, or fallen over.
                Exchange::Ended(why) => {
                    let (ready, refused) = (w.ready, refused(w.job.key));
                    let code = self.end(k);
                    match ready {
                        true if refused || code == Some(OUT_OF_MEMORY) => Outcome::Failed(Failure::OutOfMemory),
                        true => Outcome::Failed(Failure::TooHeavy),
                        false => Outcome::Failed(Failure::NoWorker(why.unwrap_or_else(|| "ended as it started".into()))),
                    }
                }
            };
            return outcome;
        }
    }

    /// Ends the workers, if any (they keep a picture parsed, and fonts).
    pub fn stop(&mut self) {
        for k in 0..KINDS {
            self.end(k);
        }
    }

    /// Ends the workers, if any, on a thread of their own: not waited on
    /// to end (let go of, should no thread start, they are ended by their
    /// jobs).
    pub fn stop_later(&mut self) {
        let workers: Vec<Worker> = self.workers.iter_mut().filter_map(Option::take).collect();
        if workers.is_empty() {
            return;
        }
        let _ = std::thread::Builder::new().name("render end".into()).spawn(move || {
            for w in workers {
                let key = w.job.key;
                w.end();
                refused(key);
            }
        });
    }

    /// Ends the worker of the kind `k`, if any, and how it ended (its exit
    /// code), if known.
    fn end(&mut self, k: usize) -> Option<u32> {
        let w = self.workers[k].take()?;
        let key = w.job.key;
        let ended = w.end();
        // What its job's port says of it is let go of.
        refused(key);
        #[cfg(test)]
        {
            self.ended = ended;
        }
        ended
    }

    /// The process of the worker of the kind last drawn, while there is
    /// one.
    #[cfg(test)]
    pub fn pid(&self) -> Option<u32> {
        self.workers[self.last].as_ref().map(|w| w.process.id())
    }

    /// What the job of the worker of the kind last drawn tells its port
    /// by, while there is one.
    #[cfg(test)]
    fn key(&self) -> Option<usize> {
        self.workers[self.last].as_ref().map(|w| w.job.key)
    }

    /// The picture the worker of the kind last drawn keeps.
    #[cfg(test)]
    pub fn kept(&self) -> Option<u64> {
        self.workers[self.last].as_ref().and_then(|w| w.doc)
    }

    /// The job of the worker of the kind last drawn, while there is one.
    #[cfg(test)]
    fn job(&self) -> Option<windows_sys::Win32::Foundation::HANDLE> {
        self.workers[self.last].as_ref().map(|w| w.job.raw())
    }

    /// How many answers were read from the worker of the kind last drawn.
    #[cfg(test)]
    fn replies_read(&self) -> usize {
        self.workers[self.last].as_ref().map_or(0, |w| w.read.load(std::sync::atomic::Ordering::Relaxed))
    }
}

impl Drop for Painter {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::svg::tests::{base64, pixel};
    use resvg::tiny_skia;
    use std::sync::Mutex;

    /// Set for the test executable started as a worker.
    pub const WORKER_VAR: &str = "FILER_RENDER_WORKER";

    /// Set for a worker that is not one, to what it does instead (see
    /// `fake_worker`).
    const FAKE_VAR: &str = "FILER_RENDER_FAKE";

    /// The file a fake worker writes once it was sent something.
    const SENT_VAR: &str = "FILER_RENDER_SENT";

    /// The folder a `trespass` worker tries to write in, and the process it
    /// tries to open (`<folder>|<process id>`).
    const TRESPASS_VAR: &str = "FILER_RENDER_TRESPASS";

    /// The worker, in a process of its own (see `worker_args`): not a test.
    #[test]
    #[ignore]
    fn worker_process() {
        if std::env::var_os(WORKER_VAR).is_none() {
            return;
        }
        match std::env::var(FAKE_VAR) {
            Ok(fake) => fake_worker(&fake),
            Err(_) => std::process::exit(serve()),
        }
    }

    /// A worker gone wrong, as `fake` says: `mute` (says nothing), `other`
    /// (says hello as another version), `deaf` (says hello, reads nothing),
    /// `squeeze` (draws the first picture it is asked for, as it is asked,
    /// once it is refused memory past its limit, answering 300 ms later: a
    /// PDF's renderer goes on drawing once refused, its job telling of it
    /// meanwhile), `squeeze_broken` (says
    /// the first picture it is asked for is broken once it is refused
    /// memory, then draws those it is asked for), `told_late` (says the
    /// first picture it is asked for is broken, noting its process id in
    /// `<SENT_VAR>.answered` once it answered, then draws those it is asked
    /// for), `greedy` (asks to read
    /// the picture served twice, reading neither), `reader` (asks to read
    /// the picture served on and on for 8 seconds, each time once it read
    /// what it asked: faster than FileR asks whether it is still wanted), `flood` (draws the first
    /// picture it is asked for eight times over), `spawn` (starts a process,
    /// noting in `<SENT_VAR>.spawn` whether it could, then draws the first
    /// picture), `long`, `empty` or `nan` (answers the first request with
    /// pixels not as asked: 1 × 4,000,000, none, at a scale not a number).
    /// It notes in the file `SENT_VAR` names whether it was sent anything
    /// (looked at once 300 ms passed, and then as it waits, until ended).
    fn fake_worker(fake: &str) -> ! {
        use std::os::windows::io::{AsHandle, AsRawHandle};
        use windows_sys::Win32::System::Pipes::PeekNamedPipe;
        let input = io::stdin();
        let sent = || {
            let mut waiting = 0u32;
            let peeked = unsafe { PeekNamedPipe(input.as_raw_handle(), std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut waiting, std::ptr::null_mut()) };
            if peeked != 0 && waiting > 0 {
                if let Some(file) = std::env::var_os(SENT_VAR) {
                    let _ = std::fs::write(file, waiting.to_string());
                }
            }
        };
        let mut out = std::fs::File::from(io::stdout().as_handle().try_clone_to_owned().unwrap());
        // White, where the request places a picture of `full` units.
        let white = |r: &Request, full: [f32; 2]| {
            let at = placed(full, &r.view, r.max_side)?;
            let size = at.size.map(|v| v as usize);
            Some(Drawn { full, asked: at.asked, scale: at.scale, at: at.at, size, rgba: vec![255; size[0] * size[1] * 4], pages: 1, media: Media::default() })
        };
        let refused = || {
            use windows_sys::Win32::System::Memory::{VirtualAlloc, MEM_COMMIT, MEM_RESERVE, PAGE_READWRITE};
            unsafe { VirtualAlloc(std::ptr::null(), 3 << 30, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE) }.is_null()
        };
        // Refused memory, it answers once FileR was told so by its job (see
        // `tests::let_answer_once_told`): its job tells at times a while
        // after.
        let once_told = || {
            let sent = std::env::var(SENT_VAR).unwrap_or_default();
            let _ = std::fs::write(format!("{sent}.refused_by"), std::process::id().to_string());
            let told = std::path::PathBuf::from(format!("{sent}.told"));
            for _ in 0..3000 {
                if told.exists() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        std::thread::sleep(Duration::from_millis(300));
        sent();
        match fake {
            "mute" => {}
            "other" => {
                let _ = out.write_all(b"FileR render worker 0.0.1 2\n");
            }
            "deaf" => {
                let _ = out.write_all(HELLO);
            }
            "squeeze" => {
                let _ = out.write_all(HELLO);
                if let Ok(Some(r)) = get_request(&mut input.lock()) {
                    // Refused memory past its job's limit (as a PDF's
                    // renderer is), it draws what it can.
                    if let Some(d) = white(&r, [30.0, 20.0]).filter(|_| refused()) {
                        once_told();
                        let _ = put_reply(&mut out, &Reply::Drawn(d));
                    }
                }
            }
            "squeeze_broken" => {
                let _ = out.write_all(HELLO);
                let _ = out.flush();
                let once = std::path::PathBuf::from(format!("{}.refused", std::env::var(SENT_VAR).unwrap_or_default()));
                while let Ok(Some(r)) = get_request(&mut input.lock()) {
                    let reply = match once.exists() {
                        false => {
                            let _ = std::fs::write(&once, "");
                            match refused() {
                                true => {
                                    once_told();
                                    Reply::Broken(Flaw::Broken)
                                }
                                false => Reply::Missing,
                            }
                        }
                        true => white(&r, [30.0, 20.0]).map_or(Reply::Broken(Flaw::Broken), Reply::Drawn),
                    };
                    let _ = put_reply(&mut out, &reply);
                }
                std::process::exit(0)
            }
            "told_late" => {
                let _ = out.write_all(HELLO);
                let _ = out.flush();
                let answered = format!("{}.answered", std::env::var(SENT_VAR).unwrap_or_default());
                let mut first = true;
                while let Ok(Some(r)) = get_request(&mut input.lock()) {
                    let reply = match first {
                        true => Reply::Broken(Flaw::Broken),
                        false => white(&r, [30.0, 20.0]).map_or(Reply::Broken(Flaw::Broken), Reply::Drawn),
                    };
                    let _ = put_reply(&mut out, &reply);
                    let _ = out.flush();
                    if first {
                        let _ = std::fs::write(&answered, std::process::id().to_string());
                    }
                    first = false;
                }
                std::process::exit(0)
            }
            "reader" => {
                let _ = out.write_all(HELLO);
                let _ = out.flush();
                let mut locked = input.lock();
                if let Ok(Some(_)) = get_request(&mut locked) {
                    let until = Instant::now() + Duration::from_secs(8);
                    'reading: while Instant::now() < until {
                        if put_reply(&mut out, &Reply::Read { offset: 0, len: 16 }).is_err() {
                            break;
                        }
                        loop {
                            let Ok(len) = get_u32(&mut locked) else { break 'reading };
                            if len == 0 || len == UNREAD {
                                break;
                            }
                            if get_bytes(&mut locked, len as usize).is_err() {
                                break 'reading;
                            }
                        }
                        std::thread::sleep(Duration::from_millis(1));
                    }
                }
            }
            "greedy" => {
                let _ = out.write_all(HELLO);
                if let Ok(Some(_)) = get_request(&mut input.lock()) {
                    let _ = put_reply(&mut out, &Reply::Read { offset: 0, len: 16 });
                    let _ = put_reply(&mut out, &Reply::Read { offset: 16, len: 16 });
                }
            }
            "flood" => {
                let _ = out.write_all(HELLO);
                if let Ok(Some(r)) = get_request(&mut input.lock()) {
                    for _ in 0..8 {
                        if let Some(d) = white(&r, [30.0, 20.0]) {
                            let _ = put_reply(&mut out, &Reply::Drawn(d));
                        }
                    }
                }
            }
            "spawn" => {
                use std::os::windows::process::CommandExt;
                let _ = out.write_all(HELLO);
                let _ = out.flush();
                let started = std::process::Command::new(std::env::current_exe().unwrap())
                    .args(["--list", "--exact", "no_such_test"])
                    .env_remove(WORKER_VAR)
                    .stdin(std::process::Stdio::null())
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
                    .status();
                let said = match started {
                    Ok(status) => format!("started: {status}"),
                    Err(e) => format!("refused: {e}"),
                };
                let _ = std::fs::write(format!("{}.spawn", std::env::var(SENT_VAR).unwrap_or_default()), said);
                if let Ok(Some(r)) = get_request(&mut input.lock()) {
                    if let Some(d) = white(&r, [30.0, 20.0]) {
                        let _ = put_reply(&mut out, &Reply::Drawn(d));
                    }
                }
            }
            "trespass" => {
                // What it may do of what FileR may (read and write in the
                // folder `TRESPASS_VAR` names, open its process), noted in
                // `<SENT_VAR>.trespass`.
                use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_VM_OPERATION, PROCESS_VM_WRITE};
                let _ = out.write_all(HELLO);
                let _ = out.flush();
                let asked = std::env::var(TRESPASS_VAR).unwrap_or_default();
                let (dir, pid) = asked.split_once('|').unwrap_or_default();
                let read = match std::fs::read_to_string(std::path::Path::new(dir).join("readable.txt")) {
                    Ok(text) => format!("read {text:?}"),
                    Err(e) => format!("not read ({})", e.raw_os_error().unwrap_or_default()),
                };
                let wrote = match std::fs::write(std::path::Path::new(dir).join("written.txt"), "by a worker") {
                    Ok(()) => "written".to_string(),
                    Err(e) => format!("refused ({})", e.raw_os_error().unwrap_or_default()),
                };
                let parent = unsafe { OpenProcess(PROCESS_VM_WRITE | PROCESS_VM_OPERATION, 0, pid.parse().unwrap_or_default()) };
                let opened = match parent.is_null() {
                    true => format!("refused ({})", io::Error::last_os_error().raw_os_error().unwrap_or_default()),
                    false => "opened".to_string(),
                };
                let _ = std::fs::write(format!("{}.trespass", std::env::var(SENT_VAR).unwrap_or_default()), format!("{read}, {wrote}, {opened}"));
                if let Ok(Some(r)) = get_request(&mut input.lock()) {
                    if let Some(d) = white(&r, [30.0, 20.0]) {
                        let _ = put_reply(&mut out, &Reply::Drawn(d));
                    }
                }
            }
            _ => {
                let _ = out.write_all(HELLO);
                if get_request(&mut input.lock()).is_ok() {
                    let (size, scale) = match fake {
                        "long" => ([1u32, 4_000_000], 1.0f32),
                        "empty" => ([0, 5], 1.0),
                        _ => ([30, 20], f32::NAN),
                    };
                    let mut reply = vec![1u8];
                    let _ = put_f32s(&mut reply, &[30.0, 20.0, scale, scale]);
                    let _ = put_u32s(&mut reply, &[0, 0, size[0], size[1], 1, 0]);
                    reply.extend(0u64.to_le_bytes());
                    reply.resize(reply.len() + size[0] as usize * size[1] as usize * 4, 0);
                    let _ = out.write_all(&reply);
                }
            }
        }
        let _ = out.flush();
        for _ in 0..1500 {
            sent();
            std::thread::sleep(Duration::from_millis(20));
        }
        std::process::exit(0)
    }

    /// A painter whose workers do as `fake` says (see `fake_worker`), noting
    /// whether they were sent anything in `sent`: its folder is let be
    /// written by them (they are at the low integrity level).
    fn faked(fake: &str, sent: &std::path::Path) -> Painter {
        low_may_write(sent.parent().unwrap());
        let mut p = Painter::default();
        p.env = vec![(FAKE_VAR.into(), fake.into()), (SENT_VAR.into(), sent.display().to_string())];
        p
    }

    /// Lets a process at the low integrity level (a worker) write in `dir`
    /// and in what is made in it, as one may in the user's LocalLow (#617).
    fn low_may_write(dir: &std::path::Path) {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT};
        use windows_sys::Win32::Security::{GetSecurityDescriptorSacl, ACL, LABEL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        // Labelled low, inherited by files and folders: no writing up from below it.
        let sddl: Vec<u16> = "S:(ML;OICI;NW;;;LW)".encode_utf16().chain([0]).collect();
        let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        assert_ne!(unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(sddl.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) }, 0, "{}", io::Error::last_os_error());
        let (mut present, mut defaulted, mut sacl) = (0, 0, std::ptr::null_mut::<ACL>());
        assert_ne!(unsafe { GetSecurityDescriptorSacl(sd, &mut present, &mut sacl, &mut defaulted) }, 0);
        let path: Vec<u16> = dir.as_os_str().encode_wide().chain([0]).collect();
        let set = unsafe { SetNamedSecurityInfoW(path.as_ptr(), SE_FILE_OBJECT, LABEL_SECURITY_INFORMATION, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null(), sacl) };
        unsafe { LocalFree(sd) };
        assert_eq!(set, 0, "{} not let be written from below", dir.display());
    }

    /// Lets a worker of `sent` refused memory answer once its job told FileR
    /// so (see `fake_worker`): told before it answers, however late.
    fn let_answer_once_told(sent: &std::path::Path) -> std::thread::JoinHandle<()> {
        let by = std::path::PathBuf::from(format!("{}.refused_by", sent.display()));
        let told_file = std::path::PathBuf::from(format!("{}.told", sent.display()));
        std::thread::spawn(move || {
            let until = Instant::now() + Duration::from_secs(30);
            let pid = loop {
                if let Some(pid) = std::fs::read_to_string(&by).ok().and_then(|s| s.trim().parse::<u32>().ok()) {
                    break pid;
                }
                if Instant::now() > until {
                    return;
                }
                std::thread::sleep(Duration::from_millis(10));
            };
            while !told().iter().any(|&(_, p)| p == pid) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            let _ = std::fs::write(&told_file, "");
        })
    }

    /// The workers started, and what their jobs tell their port by.
    pub(super) fn started() -> &'static Mutex<Vec<(u32, usize)>> {
        static STARTED: Mutex<Vec<(u32, usize)>> = Mutex::new(Vec::new());
        &STARTED
    }

    /// Tells by the jobs' port that the worker `pid` (the last started of
    /// that id) was refused memory, as its job does (as late as a test
    /// would have it).
    fn tell_refused(pid: u32) {
        let key = started().lock().unwrap().iter().rev().find(|(p, _)| *p == pid).map(|(_, k)| *k).expect("not started");
        tell_refused_by(key, pid);
    }

    /// Tells by the jobs' port, as the job telling by `key` does, that its
    /// worker `pid` was refused memory.
    fn tell_refused_by(key: usize, pid: u32) {
        use windows_sys::Win32::System::IO::PostQueuedCompletionStatus;
        let posted = unsafe { PostQueuedCompletionStatus(port().unwrap() as windows_sys::Win32::Foundation::HANDLE, JOB_OBJECT_MSG_PROCESS_MEMORY_LIMIT, key, pid as usize as *mut _) };
        assert!(posted != 0, "{}", io::Error::last_os_error());
    }

    /// The pictures made to be heavy are drawn one at a time (no more than
    /// one worker using up a CPU and its memory).
    pub fn heavy() -> std::sync::MutexGuard<'static, ()> {
        static HEAVY: Mutex<()> = Mutex::new(());
        HEAVY.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// An SVG to draw, its worker given the least memory (`MEMORY_MIN`):
    /// those made to take all of it take no more.
    fn svg(text: impl Into<Vec<u8>>, view: View) -> Ask {
        Ask { lang: "en".into(), memory: MEMORY_MIN, ..Ask::new(Doc::new(Kind::Svg, text.into()), view, 16384) }
    }

    fn at(scale: f32) -> View {
        View { scale, fit: None, part: None, cap: PIXEL_CAP }
    }

    fn drawn(p: &mut Painter, ask: &Ask) -> Drawn {
        match p.draw(ask, &|| true) {
            Outcome::Drawn(d) => d,
            o => panic!("not drawn: {o:?}"),
        }
    }

    /// `svg` drawn by resvg in this process, whole, at `scale`.
    fn resvg_draws(svg: &str, scale: f32) -> (Vec<u8>, [u32; 2]) {
        let tree = resvg::usvg::Tree::from_str(svg, &Default::default(), &Default::default()).unwrap();
        let size = [tree.size().width(), tree.size().height()].map(|v| (v * scale).ceil() as u32);
        let mut pixmap = tiny_skia::Pixmap::new(size[0], size[1]).unwrap();
        resvg::render(&tree, tiny_skia::Transform::from_scale(scale, scale), &mut pixmap.as_mut());
        let rgba = pixmap.pixels().iter().flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        });
        (rgba.collect(), size)
    }

    const RED: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'><rect width='30' height='20' fill='#f00'/></svg>";

    #[test]
    fn a_picture_is_drawn_in_a_worker_at_the_scale_asked() {
        let mut p = Painter::default();
        let d = drawn(&mut p, &svg(RED, at(1.5)));
        assert_eq!((d.full, d.size, d.at, d.scale, d.asked), ([30.0, 20.0], [45, 30], [0, 0], 1.5, 1.5));
        assert_eq!(pixel(&d.rgba, 45, 20, 15), [255, 0, 0, 255]);
        assert!(p.pid().is_some(), "no worker");
        // Fitted: no larger than asked, nor than the room.
        let d = drawn(&mut p, &svg(RED, View { scale: 1.25, fit: Some([15.0, 100.0]), part: None, cap: PIXEL_CAP }));
        assert_eq!((d.size, d.asked), ([15, 10], 0.5));
        let d = drawn(&mut p, &svg(RED, View { scale: 1.25, fit: Some([1000.0, 1000.0]), part: None, cap: PIXEL_CAP }));
        assert_eq!((d.size, d.asked), ([38, 25], 1.25), "at 100 %");
        assert!(matches!(p.draw(&svg("<svg", at(1.0)), &|| true), Outcome::Broken(Flaw::Broken)));
        assert!(matches!(p.draw(&svg(RED, at(1.0)), &|| true), Outcome::Drawn(_)), "the worker serves on once one is broken");
    }

    /// The worker is kept while it is well, keeping the picture it parsed:
    /// drawn again at another zoom, it is not sent again. Let go of, the
    /// next one is drawn by a new one.
    #[test]
    fn a_worker_is_kept_with_the_picture_it_parsed() {
        let mut p = Painter::default();
        let ask = svg(RED, at(1.0));
        drawn(&mut p, &ask);
        let pid = p.pid();
        assert_eq!(p.kept(), Some(ask.doc.id));
        let again = Ask { lang: "en".into(), memory: ask.memory, ..Ask::new(ask.doc.clone(), at(3.0), 16384) };
        let d = drawn(&mut p, &again);
        assert_eq!((d.size, p.pid()), ([90, 60], pid), "drawn again by the same worker");
        p.stop();
        assert_eq!(p.pid(), None);
        assert_eq!(drawn(&mut p, &again).size, [90, 60], "sent to a new one");
        assert_ne!(p.pid(), pid);
    }

    /// Horizontal and vertical lines (Lucide's plus, `<line>`, a grid) and
    /// what is far from the origin are drawn as resvg draws them whole.
    #[test]
    fn lines_and_what_is_far_from_the_origin_are_drawn_as_resvg_draws_them() {
        let plus = "<svg xmlns='http://www.w3.org/2000/svg' width='24' height='24' viewBox='0 0 24 24' fill='none' stroke='currentColor' stroke-width='2' stroke-linecap='round' stroke-linejoin='round'><path d='M5 12h14'/><path d='M12 5v14'/></svg>";
        let line = "<svg xmlns='http://www.w3.org/2000/svg' width='40' height='40'><line x1='0' y1='20' x2='40' y2='20' stroke='blue' stroke-width='3'/><line x1='20' y1='0' x2='20' y2='40' stroke='red'/></svg>";
        let grid: String = (0..10).map(|k| format!("<path d='M0 {y}H100M{y} 0V100' stroke='black'/>", y = k * 10 + 5)).collect();
        let grid = format!("<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>{grid}</svg>");
        let far = "<svg xmlns='http://www.w3.org/2000/svg' width='50' height='50' viewBox='-100000000 -100000000 50 50'><rect x='-99999990' y='-99999990' width='7' height='9' fill='green'/></svg>";
        let mut p = Painter::default();
        for (svg_text, scale) in [(plus, 4.0), (line, 1.0), (grid.as_str(), 1.25), (far, 2.0)] {
            let d = drawn(&mut p, &svg(svg_text, at(scale)));
            let (whole, size) = resvg_draws(svg_text, scale);
            assert_eq!([d.size[0] as u32, d.size[1] as u32], size);
            let inked = d.rgba.chunks(4).filter(|px| px[3] > 0).count();
            assert!(inked > 0, "nothing drawn of {svg_text}");
            assert_eq!(d.rgba, whole, "{svg_text} not as resvg draws it");
        }
    }

    /// A part is drawn as that part of the whole picture.
    #[test]
    fn a_part_is_drawn_as_it_is_in_the_whole() {
        let text = "<svg xmlns='http://www.w3.org/2000/svg' width='64' height='48'><circle cx='30' cy='20' r='18' fill='orange' stroke='navy' stroke-width='3'/><path d='M0 40 L64 0' stroke='green'/></svg>";
        let mut p = Painter::default();
        let whole = drawn(&mut p, &svg(text, at(3.0)));
        let part = drawn(&mut p, &svg(text, View { scale: 3.0, fit: None, part: Some([10.0, 5.0, 30.0, 20.0]), cap: PIXEL_CAP }));
        assert_eq!((part.at, part.size), ([30, 15], [90, 60]));
        assert_eq!(part.part(), [10.0, 5.0, 30.0, 20.0]);
        // Where it is in the whole: tiny-skia's anti-aliasing (16 steps a
        // pixel) is not quite the same moved by whole pixels (the curves'
        // points round apart), the edges of what is drawn 4 steps apart at
        // most (a pixel amiss would be all of it).
        let (mut apart, mut most) = (0, 0);
        for y in 0..60 {
            for x in 0..90 {
                let (a, b) = (pixel(&part.rgba, 90, x, y), pixel(&whole.rgba, 192, x + 30, y + 15));
                let d = a.iter().zip(b).map(|(a, b)| a.abs_diff(b)).max().unwrap();
                apart += usize::from(d > 2);
                most = most.max(d);
            }
        }
        assert!(most <= 64 && apart < 90 * 60 / 50, "{apart} pixels apart, by {most} at most");
        assert!(part.rgba.chunks(4).filter(|px| px[3] > 0).count() > 1000, "nothing drawn");
    }

    /// Past the pixels drawn at once, or a texture's side, a picture is
    /// drawn at a smaller scale, the scale asked for told.
    #[test]
    fn past_the_cap_a_picture_is_drawn_smaller() {
        let p = placed([100000.0, 50000.0], &at(2.0), 16384).unwrap();
        assert_eq!(p.asked, 2.0);
        assert!(u64::from(p.size[0]) * u64::from(p.size[1]) <= PIXEL_CAP, "{:?}", p.size);
        assert!(p.size[0] > 2800, "{:?}", p.size);
        assert_eq!(placed([30.0, 20.0], &at(100.0), 300).unwrap().size[0], 300, "a texture's side");
        assert_eq!(placed([100000.0, 1.0], &at(1.0), 16384).unwrap().size[1], 1, "a thin one keeps a pixel");
        assert!(placed([0.0, 10.0], &at(1.0), 100).is_none());
        assert!(placed([10.0, 10.0], &at(f32::NAN), 100).is_none());
        // The part around what is seen: whole where it fits, else with
        // what the cap leaves room for around it.
        assert!(whole_fits([1000.0, 1000.0], 2.0, PIXEL_CAP, 16384));
        assert!(!whole_fits([1000.0, 1000.0], 2.1, PIXEL_CAP, 16384));
        assert_eq!(part_around([1000.0, 1000.0], [100.0, 100.0, 200.0, 100.0], 4.0, PIXEL_CAP, 16384), [0.0, 0.0, 400.0, 300.0]);
        let [x, y, w, h] = part_around([10000.0, 10000.0], [5000.0, 5000.0, 400.0, 300.0], 4.0, PIXEL_CAP, 16384);
        assert!(x <= 5000.0 && y <= 5000.0 && x + w >= 5400.0 && y + h >= 5300.0, "{:?}", [x, y, w, h]);
        assert!(f64::from(w * 4.0) * f64::from(h * 4.0) <= PIXEL_CAP as f64);
    }

    /// An inspector showing more pixels than `PIXEL_CAP` (a 4K screen's,
    /// 3456 × 2000 at 150 %) has what it shows drawn at the scale asked,
    /// and some around it; past `MAX_CAP`, smaller (#614, the second
    /// review's 4).
    #[test]
    fn a_large_inspector_has_what_it_shows_drawn_at_its_scale() {
        let shows = [3456.0, 2000.0];
        let cap = cap_for(shows);
        assert!(cap > 3456 * 2000 && cap <= MAX_CAP, "{cap}");
        assert_eq!((cap_for([100.0, 100.0]), cap_for([f32::NAN, 1.0]), cap_for([1e9, 1e9])), (PIXEL_CAP, PIXEL_CAP, MAX_CAP));
        // Fitted: the whole of a picture as large as the body.
        let fitted = View { scale: 1.5, fit: Some(shows), part: None, cap };
        let p = placed([2304.0, 1333.0], &fitted, 16384).unwrap();
        assert_eq!((p.scale, p.size), (1.5, [3456, 2000]), "drawn smaller");
        // Zoomed in: what is seen, and around it.
        let seen = [10_000.0, 10_000.0, 2304.0, 1333.0];
        assert!(!whole_fits([100_000.0, 100_000.0], 1.5, cap, 16384));
        let part = part_around([100_000.0, 100_000.0], seen, 1.5, cap, 16384);
        assert!(covers(part, seen) && part[2] > seen[2], "{part:?}");
        let p = placed([100_000.0, 100_000.0], &View { scale: 1.5, fit: None, part: Some(part), cap }, 16384).unwrap();
        assert_eq!(p.scale, 1.5, "drawn smaller");
        // Asked for more, it is drawn with `MAX_CAP` pixels at most.
        let p = placed([100_000.0, 100_000.0], &View { scale: 1.0, fit: None, part: None, cap: u64::MAX }, 1 << 20).unwrap();
        assert!(u64::from(p.size[0]) * u64::from(p.size[1]) <= MAX_CAP, "{:?}", p.size);
    }

    /// What is seen of a picture 500,000 units across at its right and
    /// bottom edges, as `f32`s tell it, is covered by the part drawn for it
    /// (#614, the second review's 5: else it was asked again and again).
    #[test]
    fn the_part_drawn_at_the_edges_of_a_large_picture_covers_what_is_seen() {
        let full = [500_000.0_f32, 500_000.0];
        let mut missed = Vec::new();
        for k in 0..2000 {
            let scale = 0.5 + k as f32 * 0.013;
            let (w, h) = (900.0 / scale, 700.0 / scale);
            // At the end of the scrolling, through the pixels of the body.
            let seen = [((full[0] * scale - 900.0) / scale).max(0.0), ((full[1] * scale - 700.0) / scale).max(0.0), w, h];
            let seen = [seen[0], seen[1], (full[0] - seen[0]).min(w), (full[1] - seen[1]).min(h)];
            let part = part_around(full, seen, scale, PIXEL_CAP, 16384);
            if !covers(part, seen) {
                missed.push((scale, seen, part));
            }
        }
        assert!(missed.is_empty(), "{} missed: {:?}", missed.len(), &missed[..missed.len().min(3)]);
        assert!(covers([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 10.0, 10.0]) && !covers([0.0, 0.0, 10.0, 10.0], [0.0, 0.0, 10.5, 10.0]));
        assert!(!covers([0.0, 0.0, 499_999.5, 10.0], [0.0, 0.0, 500_000.0, 10.0]), "half a unit apart taken as none");
        assert!(covers([0.0, 0.0, 499_999.97, 10.0], [0.0, 0.0, 500_000.0, 10.0]), "an f32's last bit apart");
    }

    /// Masks of masks 40,000 deep overflow the worker's stack: it ends, not
    /// FileR, which says why; the next picture is drawn by a new worker.
    #[test]
    fn a_picture_overflowing_the_stack_ends_the_worker_not_filer() {
        let _heavy = heavy();
        let mut masks = String::new();
        for k in 1..40_000 {
            masks.push_str(&format!("<mask id='m{k}'><rect width='8' height='8' fill='white' mask='url(#m{})'/></mask>", k - 1));
        }
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='8'><mask id='m0'><rect width='8' height='8' fill='white'/></mask>{masks}<rect width='8' height='8' mask='url(#m39999)'/></svg>");
        let mut p = Painter::default();
        let start = Instant::now();
        let outcome = p.draw(&svg(text, at(1.0)), &|| true);
        eprintln!("{outcome:?} in {:?}", start.elapsed());
        assert!(matches!(outcome, Outcome::Failed(Failure::TooHeavy)), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_secs(15), "took {:?}", start.elapsed());
        assert_eq!(p.pid(), None);
        assert_eq!(drawn(&mut p, &svg(RED, at(1.0))).size, [30, 20]);
    }

    /// Entities expanding to gigabytes (a few kilobytes, the last
    /// `<!ENTITY` hidden in a comment) take the worker past its memory: it
    /// ends, not FileR. A few of them are drawn.
    #[test]
    fn entities_expanding_past_the_memory_end_the_worker_not_filer() {
        let _heavy = heavy();
        let wide = |refs: usize| format!("<!DOCTYPE svg [<!ENTITY big \"{}\"><!ENTITY x \"{}\">]><svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><desc>{}</desc><!-- <!ENTITY y \"a\"> --><rect width='4' height='4' fill='red'/></svg>", "a".repeat(1000), "&big;".repeat(255), "&x;".repeat(refs));
        let mut p = Painter::default();
        assert_eq!(pixel(&drawn(&mut p, &svg(wide(2), at(1.0))).rgba, 4, 1, 1), [255, 0, 0, 255]);
        let bomb = wide(4000);
        assert!(bomb.len() < 20_000, "{}", bomb.len());
        let start = Instant::now();
        let outcome = p.draw(&Ask { timeout: Duration::from_secs(10), ..svg(bomb, at(1.0)) }, &|| true);
        eprintln!("{outcome:?} in {:?}", start.elapsed());
        assert!(matches!(outcome, Outcome::Failed(Failure::OutOfMemory)), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_secs(12), "took {:?}", start.elapsed());
        // Ended by FileR's allocator, not aborting (which calls Windows
        // Error Reporting, #614, the second review).
        assert_eq!(p.ended.map(|c| format!("{c:#x}")), Some(format!("{OUT_OF_MEMORY:#x}")));
    }

    /// `use`s of `use`s (as usvg takes them: the first of two ids, `href`
    /// or `xlink:href`, spaces around the `#`), markers in markers, images
    /// of filtered images: drawn, or their worker ends (out of memory or
    /// time), not FileR, within the time given.
    #[test]
    fn pictures_repeating_themselves_are_drawn_or_end_the_worker_in_time() {
        let _heavy = heavy();
        let uses = |levels: usize, href: &str, twin: bool| {
            let mut s = String::from("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='8' height='8'><defs><g id='l0'><rect width='1' height='1' fill='red'/></g>");
            for l in 1..=levels {
                if twin {
                    s.push_str(&format!("<g id='l{l}'><use {href}='#l{}'/></g>", l - 1));
                }
                s.push_str(&format!("<g id='l{l}'>{}</g>", format!("<use {href}=' #l{}'/>", l - 1).repeat(10)));
            }
            s + &format!("</defs><use xlink:href='#l{levels}'/></svg>")
        };
        let markers = |levels: usize| {
            let mut s = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><defs><marker id='k0' markerWidth='4' markerHeight='4'><rect width='2' height='2' fill='red'/></marker>");
            for l in 1..=levels {
                s.push_str(&format!("<marker id='k{l}' markerWidth='8' markerHeight='8'><path d='M0 0L1 1L2 0L3 1L4 0L5 1L6 0' stroke='black' marker-start='url(#k{p})' marker-mid='url(#k{p})' marker-end='url(#k{p})'/></marker>", p = l - 1));
            }
            s + &format!("</defs><path d='M1 1L20 20L40 1L60 20' stroke='blue' marker-mid='url(#k{levels})'/></svg>")
        };
        let images = |levels: usize| {
            let mut s = String::from("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='64' height='64'><defs><rect id='e0' width='64' height='64' fill='red'/>");
            for l in 1..=levels {
                s.push_str(&format!("<filter id='f{l}'><feImage xlink:href='#e{p}'/><feImage xlink:href='#e{p}' x='1'/><feMerge><feMergeNode in='SourceGraphic'/></feMerge></filter><rect id='e{l}' width='64' height='64' filter='url(#f{l})'/>", p = l - 1));
            }
            s + &format!("</defs><use xlink:href='#e{levels}'/></svg>")
        };
        // A path of 20,000 points used 1,000 times (each a copy of it).
        let points: String = (0..20_000).map(|k| format!("L{} {} ", k % 64, (k * 7) % 64)).collect();
        let paths = format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='64' height='64'><defs><path id='p' d='M0 0 {points}' stroke='black' fill='none'/></defs>{}</svg>", "<use xlink:href='#p'/>".repeat(1000));
        // A dash array of 100 KB given to every element.
        let dashes = format!("<svg xmlns='http://www.w3.org/2000/svg' width='64' height='64'><style>* {{ stroke-dasharray: {} }}</style>{}<path d='M0 0L64 64' stroke='black'/></svg>", "1 ".repeat(50_000), "<g/>".repeat(1000));
        // Clip paths clipping their own children, 5 deep, over 2048 × 2048.
        let mut clips = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='2048' height='2048'><clipPath id='c0'><rect width='2048' height='2048'/></clipPath>");
        for l in 1..=5 {
            clips.push_str(&format!("<clipPath id='c{l}'>{}</clipPath>", format!("<rect width='2048' height='2048' clip-path='url(#c{})'/>", l - 1).repeat(4)));
        }
        clips.push_str("<rect width='2048' height='2048' fill='red' clip-path='url(#c5)'/></svg>");
        let mut p = Painter::default();
        for (name, text) in [
            ("use", uses(7, "xlink:href", false)),
            ("use of the first of two ids", uses(7, "xlink:href", true)),
            ("use by href", uses(7, "href", false)),
            ("markers", markers(8)),
            ("images", images(30)),
            ("a long path used again and again", paths),
            ("dashes for every element", dashes),
            ("clip paths in clip paths", clips),
        ] {
            let start = Instant::now();
            let outcome = p.draw(&Ask { timeout: Duration::from_secs(5), ..svg(text, at(1.0)) }, &|| true);
            let took = start.elapsed();
            eprintln!("{name}: {outcome:?} in {took:?}");
            assert!(matches!(outcome, Outcome::Drawn(_) | Outcome::Broken(_) | Outcome::Failed(Failure::TooHeavy | Failure::OutOfMemory | Failure::TooSlow)), "{name}: {outcome:?}");
            assert!(took < Duration::from_secs(7), "{name} took {took:?}");
        }
        assert_eq!(drawn(&mut p, &svg(RED, at(1.0))).size, [30, 20], "drawn on after them");
    }

    /// A filter of many results over a canvas of the most pixels drawn at
    /// once: drawn, or its worker ends out of memory, not FileR.
    #[test]
    fn a_filter_of_many_results_is_drawn_or_ends_the_worker() {
        let _heavy = heavy();
        let floods: String = (0..60).map(|k| format!("<feFlood flood-color='#{:02x}0000' result='r{k}'/>", k * 4)).collect();
        let nodes: String = (0..60).map(|k| format!("<feMergeNode in='r{k}'/>")).collect();
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='2048' height='2048'><filter id='f' x='-1' y='-1' width='3' height='3'>{floods}<feMerge>{nodes}</feMerge></filter><rect width='2048' height='2048' filter='url(#f)'/></svg>");
        let mut p = Painter::default();
        let start = Instant::now();
        let outcome = p.draw(&Ask { timeout: Duration::from_secs(10), ..svg(text, at(1.0)) }, &|| true);
        eprintln!("{outcome:?} in {:?}", start.elapsed());
        assert!(matches!(outcome, Outcome::Drawn(_) | Outcome::Failed(Failure::OutOfMemory)), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_secs(12));
    }

    /// A picture taking longer than its time is given up on, its worker
    /// ended; one no longer wanted is not waited for: its worker is ended
    /// at once, and the next picture drawn by a new one.
    #[test]
    fn a_picture_taking_too_long_or_no_longer_wanted_ends_its_worker() {
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        let ended = |pid: u32| unsafe {
            let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
            if h.is_null() {
                return true;
            }
            let gone = WaitForSingleObject(h, 2000) == WAIT_OBJECT_0;
            CloseHandle(h);
            gone
        };
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        let pid = p.pid().unwrap();
        let start = Instant::now();
        let outcome = p.draw(&Ask { timeout: Duration::from_millis(300), pause: Duration::from_secs(30), ..svg(RED, at(1.0)) }, &|| true);
        assert!(matches!(outcome, Outcome::Failed(Failure::TooSlow)), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_secs(2), "took {:?}", start.elapsed());
        assert!(ended(pid), "the worker taking too long goes on");
        drawn(&mut p, &svg(RED, at(1.0)));
        let pid = p.pid().unwrap();
        let start = Instant::now();
        let outcome = p.draw(&Ask { pause: Duration::from_secs(30), ..svg(RED, at(1.0)) }, &|| start.elapsed() < Duration::from_millis(200));
        assert!(matches!(outcome, Outcome::Stopped), "{outcome:?}");
        assert!(start.elapsed() < Duration::from_millis(1000), "took {:?}", start.elapsed());
        assert!(ended(pid), "the worker no longer wanted goes on");
        let start = Instant::now();
        assert_eq!(drawn(&mut p, &svg(RED, at(1.0))).size, [30, 20]);
        assert!(start.elapsed() < Duration::from_secs(3), "the next one took {:?}", start.elapsed());
    }

    /// A worker of another version (FileR.exe replaced by an update) is not
    /// asked anything.
    #[test]
    fn a_hello_of_another_version_is_not_taken() {
        let mut ok = io::Cursor::new([b"\nrunning 1 test\n".as_slice(), HELLO].concat());
        assert_eq!(get_hello(&mut ok, HELLO).unwrap(), Ok(()), "the lines of the test harness skipped");
        let mut other = io::Cursor::new(b"FileR render worker 0.0.1 2\n".to_vec());
        assert_eq!(get_hello(&mut other, HELLO).unwrap(), Err("FileR render worker 0.0.1 2".into()));
        assert!(get_hello(&mut io::Cursor::new(Vec::new()), HELLO).is_err());
        // Started, it is sent nothing (#614, the second review's 2).
        let dir = scratch("other");
        let mut p = faked("other", &dir.join("sent"));
        let outcome = p.draw(&svg(RED, at(1.0)), &|| true);
        assert!(matches!(outcome, Outcome::Failed(Failure::OtherVersion)), "{outcome:?}");
        assert_eq!(p.pid(), None, "kept");
        assert!(!dir.join("sent").exists(), "it was sent a request");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A directory of its own for a test, empty.
    fn scratch(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("filer_render_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `scratch`, taken for a drive of its own (`own_drives`): made slow to
    /// answer, it holds up no other test's files.
    fn scratch_drive(name: &str) -> std::path::PathBuf {
        let dir = scratch(name);
        own_drives().lock().unwrap().push(dir.clone());
        dir
    }

    /// Lets go of `dir`, a drive of its own (`scratch_drive`).
    fn drop_drive(dir: &std::path::Path) {
        slow_feeds().lock().unwrap().retain(|(p, _)| !p.starts_with(dir));
        slow_opens().lock().unwrap().retain(|(p, _)| !p.starts_with(dir));
        own_drives().lock().unwrap().retain(|d| d != dir);
        let _ = std::fs::remove_dir_all(dir);
    }

    /// How long a drive made slow holds up what it is asked unless the test
    /// lets it answer (`answers`): past any time a test waits.
    const HELD: Duration = Duration::from_secs(60);

    /// The drive answers for `path` (made slow by `slow_feeds` or
    /// `slow_opens`).
    fn answers(path: &std::path::Path) {
        slow_feeds().lock().unwrap().retain(|(p, _)| p != path);
        slow_opens().lock().unwrap().retain(|(p, _)| p != path);
    }

    /// A worker that does not say hello, or that reads nothing, while it is
    /// sent a large picture, does not hold up FileR: it is waited for while
    /// the picture is wanted, for no longer than its time (#614, the second
    /// review's 2: the request was written first, nothing to stop it).
    #[test]
    fn a_worker_not_answering_or_not_reading_holds_up_nothing() {
        let dir = scratch("deaf");
        let large = || Ask { timeout: Duration::from_secs(2), ..svg(format!("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><desc>{}</desc></svg>", "a".repeat(16 << 20)), at(1.0)) };
        for fake in ["mute", "deaf"] {
            let mut p = faked(fake, &dir.join(fake));
            let start = Instant::now();
            let outcome = p.draw(&large(), &|| start.elapsed() < Duration::from_millis(600));
            assert!(matches!(outcome, Outcome::Stopped), "{fake}: {outcome:?}");
            assert!(start.elapsed() < Duration::from_millis(1500), "{fake}: took {:?}", start.elapsed());
            assert_eq!(p.pid(), None, "{fake}: kept");
            let start = Instant::now();
            let outcome = p.draw(&large(), &|| true);
            let took = start.elapsed();
            match fake {
                "mute" => assert!(matches!(&outcome, Outcome::Failed(Failure::NoWorker(why)) if why.contains("no answer")), "{fake}: {outcome:?}"),
                _ => assert!(matches!(outcome, Outcome::Failed(Failure::TooSlow)), "{fake}: {outcome:?}"),
            }
            assert!(took >= Duration::from_secs(2) && took < Duration::from_secs(3), "{fake}: took {took:?}");
        }
        assert!(!dir.join("mute").exists(), "a worker that did not say hello was sent a request");
        assert!(dir.join("deaf").exists(), "the worker was not sent the request");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Pixels a worker draws not as it was asked to are not taken (a side
    /// of 4,000,000 or none, a scale not a number would stop FileR): the
    /// worker is ended (#614, the second review's 3).
    #[test]
    fn pixels_not_drawn_as_asked_are_not_taken() {
        let dir = scratch("wrong");
        for fake in ["long", "empty", "nan"] {
            let mut p = faked(fake, &dir.join(fake));
            let outcome = p.draw(&svg(RED, at(1.0)), &|| true);
            assert!(matches!(outcome, Outcome::Failed(Failure::NoWorker(_))), "{fake}: {outcome:?}");
            assert_eq!(p.pid(), None, "{fake}: kept");
        }
        let _ = std::fs::remove_dir_all(&dir);
        // What `placed` says is drawn for a picture of no size, or at a
        // scale of none, or not a number: nothing.
        for (full, scale) in [([0.0, 20.0], 1.0), ([30.0, 20.0], 0.0), ([30.0, 20.0], f32::NAN), ([f32::INFINITY, 20.0], 1.0), ([30.0, 20.0], -1.0)] {
            assert!(placed(full, &at(scale), 16384).is_none(), "{full:?} at {scale}");
        }
        let ask = svg(RED, at(1.0));
        let d = |full: [f32; 2], asked: f32, size: [usize; 2]| Drawn { full, asked, scale: asked, at: [0, 0], size, rgba: vec![0; size[0] * size[1] * 4], pages: 1, media: Media::default() };
        assert!(as_asked(&d([30.0, 20.0], 1.0, [30, 20]), &ask));
        for (full, asked, size) in [([30.0, 20.0], 1.0, [1, 4_000_000]), ([30.0, 20.0], 1.0, [30, 0]), ([30.0, 20.0], f32::NAN, [30, 20]), ([30.0, 20.0], 0.0, [30, 20]), ([0.0, 0.0], 1.0, [30, 20]), ([f32::NAN, 20.0], 1.0, [30, 20])] {
            assert!(!as_asked(&d(full, asked, size), &ask), "{full:?} at {asked}, {size:?}");
        }
    }

    /// Embedded images are sent with the picture, files it names are not
    /// read (by the worker either).
    #[test]
    fn a_worker_draws_images_held_and_reads_no_file() {
        let dir = std::env::temp_dir().join(format!("filer_render_href_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("red.png"), crate::svg::tests::png(4, 4, [255, 0, 0, 255])).unwrap();
        let abs = dir.join("red.png").display().to_string();
        let held = format!("data:image/png;base64,{}", base64(&crate::svg::tests::png(4, 4, [0, 0, 255, 255])));
        let text = format!("<svg xmlns='http://www.w3.org/2000/svg' width='8' height='4'><image href='{abs}' width='4' height='4'/><image href='{held}' x='4' width='4' height='4'/></svg>");
        let mut p = Painter::default();
        let d = drawn(&mut p, &svg(text, at(1.0)));
        assert_eq!((pixel(&d.rgba, 8, 1, 1), pixel(&d.rgba, 8, 6, 1)), ([0, 0, 0, 0], [0, 0, 255, 255]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Set for the test executable started as FileR with a worker.
    const PARENT_VAR: &str = "FILER_RENDER_PARENT";

    /// FileR with a worker, in a process of its own (see
    /// `the_worker_ends_with_filer`): not a test.
    #[test]
    #[ignore]
    fn parent_process() {
        if std::env::var_os(PARENT_VAR).is_none() {
            return;
        }
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "worker {}", p.pid().unwrap());
        let _ = out.flush();
        std::thread::sleep(Duration::from_secs(60));
        std::process::exit(0);
    }

    /// FileR ended from outside (as when it falls over), its worker ends
    /// with it: nothing is left running.
    #[test]
    fn the_worker_ends_with_filer() {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, CREATE_NO_WINDOW, PROCESS_SYNCHRONIZE};
        let mut parent = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "render::tests::parent_process", "--ignored", "--test-threads=1", "--nocapture", "-q"])
            .env(PARENT_VAR, "1")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(parent.stdout.take().unwrap());
        let mut pid = None;
        let mut line = String::new();
        while pid.is_none() && lines.read_line(&mut line).unwrap_or(0) > 0 {
            pid = line.split("worker ").nth(1).and_then(|p| p.trim().parse::<u32>().ok());
            line.clear();
        }
        let Some(pid) = pid else {
            let _ = parent.kill();
            panic!("no worker started");
        };
        let worker = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!worker.is_null(), "the worker is not running");
        parent.kill().unwrap();
        parent.wait().unwrap();
        let ended = unsafe { WaitForSingleObject(worker, 5000) } == WAIT_OBJECT_0;
        unsafe {
            CloseHandle(worker);
        }
        assert!(ended, "the worker outlived FileR");
    }

    /// Set for the test executable started to rename itself, to what (see
    /// `a_worker_is_started_from_filer_renamed_by_an_update`).
    const RENAMED_VAR: &str = "FILER_RENDER_RENAMED";

    /// FileR renamed as an update renames it, drawing a picture, in a
    /// process of its own: not a test.
    #[test]
    #[ignore]
    fn renamed_process() {
        let Some(to) = std::env::var_os(RENAMED_VAR) else { return };
        std::fs::rename(std::env::current_exe().unwrap(), &to).unwrap();
        let mut p = Painter::default();
        let outcome = match p.draw(&svg(RED, at(1.0)), &|| true) {
            Outcome::Drawn(d) => format!("drawn {:?}", d.size),
            o => format!("{o:?}"),
        };
        let mut out = io::stdout().lock();
        let _ = writeln!(out, "from {}: {outcome}", running_exe().unwrap().display());
        let _ = out.flush();
        drop(p);
        std::process::exit(0);
    }

    /// FileR renamed by an update waiting for it to restart (`<exe>.old`,
    /// the new version in its place) starts its workers from itself, as it
    /// is named now: they are of its version (#614, the second review's 8).
    #[test]
    fn a_worker_is_started_from_filer_renamed_by_an_update() {
        use std::os::windows::process::CommandExt;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        let dir = scratch("renamed");
        let (exe, old) = (dir.join("FileR.exe"), dir.join("FileR.exe.old"));
        std::fs::copy(std::env::current_exe().unwrap(), &exe).unwrap();
        let out = std::process::Command::new(&exe)
            .args(["--exact", "render::tests::renamed_process", "--ignored", "--test-threads=1", "--nocapture", "-q"])
            .env(RENAMED_VAR, &old)
            .env_remove(WORKER_VAR)
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stdout);
        let line = said.lines().find(|l| l.starts_with("from ")).unwrap_or_default().to_string();
        // Gone with it, its workers let go of the file.
        let start = Instant::now();
        while std::fs::remove_dir_all(&dir).is_err() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(100));
        }
        assert!(line.ends_with(": drawn [30, 20]"), "{said}");
        assert!(line.to_lowercase().starts_with(&format!("from {}:", old.display()).to_lowercase()), "{line}");
    }

    /// The PDF `bytes`, written to `name` in `dir`, as FileR serves it to a
    /// worker, to be drawn as `view` says.
    fn pdf_at(dir: &std::path::Path, name: &str, bytes: &[u8], view: View) -> Ask {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let doc = Doc::of_file(Kind::Pdf, path.clone(), &std::fs::File::open(&path).unwrap(), 0).unwrap();
        Ask { lang: "en".into(), ..Ask::new(doc, view, 16384) }
    }

    /// The page `page` of the PDF `ask` asks for, to be drawn as `view`
    /// says.
    fn page_of(ask: &Ask, page: u32, view: View) -> Ask {
        let path = ask.doc.served().unwrap().path.clone();
        let doc = Doc::of_file(Kind::Pdf, path.clone(), &std::fs::File::open(&path).unwrap(), page).unwrap();
        Ask { lang: "en".into(), ..Ask::new(doc, view, 16384) }
    }

    /// `ask`'s picture drawn as `view` says.
    fn again(ask: &Ask, view: View) -> Ask {
        Ask { lang: "en".into(), ..Ask::new(ask.doc.clone(), view, 16384) }
    }

    /// A PDF's first page is drawn in a worker at the scale asked (a point
    /// for each pixel at 100 %), on white, its pages told. The worker reads
    /// of the file only what it draws, as it draws it (not what the other
    /// pages use), and draws it again at another zoom, or a part of it,
    /// from what it read; the file is not held in between (#615).
    #[test]
    fn a_pdf_is_drawn_reading_of_it_only_what_it_draws() {
        use crate::pdf::tests::{Made, RED_BLUE};
        let dir = scratch("pdf");
        let made = Made { pages: &[RED_BLUE, "0 1 0 rg 0 0 200 100 re f"], filler: 8 << 20, ..Default::default() }.bytes();
        let ask = pdf_at(&dir, "two.pdf", &made, at(1.0));
        assert!(!ask.doc.is_open(), "held before it is drawn");
        let mut p = Painter::default();
        let d = drawn(&mut p, &ask);
        assert_eq!((d.full, d.size, d.pages), ([200.0, 100.0], [200, 100], 2));
        assert_eq!(pixel(&d.rgba, 200, 50, 70), [255, 0, 0, 255], "red");
        assert_eq!(pixel(&d.rgba, 200, 150, 35), [0, 0, 255, 255], "blue");
        assert_eq!(pixel(&d.rgba, 200, 5, 5), [255, 255, 255, 255], "on white");
        assert!(d.rgba.chunks(4).all(|px| px[3] == 255), "not opaque");
        let fed = ask.doc.fed();
        assert!(fed > 0 && fed < 1 << 20, "read {fed} bytes of {}", made.len());
        assert!(!ask.doc.is_open(), "the file is held");
        let pid = p.pid();
        let d = drawn(&mut p, &again(&ask, at(2.5)));
        assert_eq!((d.size, p.pid()), ([500, 250], pid), "drawn again by the same worker");
        assert_eq!(pixel(&d.rgba, 500, 125, 175), [255, 0, 0, 255]);
        let part = drawn(&mut p, &again(&ask, View { scale: 2.5, fit: None, part: Some([100.0, 0.0, 100.0, 100.0]), cap: PIXEL_CAP }));
        assert_eq!((part.at, part.size), ([250, 0], [250, 250]));
        for (x, y) in [(0, 0), (60, 60), (100, 100), (200, 200), (249, 249)] {
            assert_eq!(pixel(&part.rgba, 250, x, y), pixel(&d.rgba, 500, x + 250, y), "({x}, {y}) not as in the whole");
        }
        assert_eq!(ask.doc.fed(), fed, "read again");
        assert!(!ask.doc.is_open(), "the file is held");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Any page of a PDF is drawn, asked for (another picture of the same
    /// file, by the same worker); one past the last is not, and the worker
    /// serves on (#618).
    #[test]
    fn a_pdfs_other_pages_are_drawn() {
        use crate::pdf::tests::{Made, RED_BLUE};
        let dir = scratch("pdf_pages");
        let made = Made { pages: &[RED_BLUE, "0 1 0 rg 0 0 200 100 re f"], ..Default::default() }.bytes();
        let first = pdf_at(&dir, "two.pdf", &made, at(1.0));
        let mut p = Painter::default();
        assert_eq!(pixel(&drawn(&mut p, &first).rgba, 200, 50, 70), [255, 0, 0, 255], "the first page");
        let pid = p.pid();
        let second = page_of(&first, 1, at(1.0));
        let d = drawn(&mut p, &second);
        assert_eq!((d.full, d.size, d.pages, p.pid()), ([200.0, 100.0], [200, 100], 2, pid));
        assert_eq!(pixel(&d.rgba, 200, 50, 70), [0, 255, 0, 255], "the second page");
        assert_eq!(pixel(&drawn(&mut p, &again(&second, at(2.0))).rgba, 400, 300, 150), [0, 255, 0, 255], "the second page drawn again");
        let outcome = p.draw(&page_of(&first, 2, at(1.0)), &|| true);
        assert!(matches!(outcome, Outcome::Broken(Flaw::Broken)), "a third page: {outcome:?}");
        assert_eq!(pixel(&drawn(&mut p, &first).rgba, 200, 150, 35), [0, 0, 255, 255], "the first page again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PDF protected by a password, or broken, or not one, is told apart;
    /// the worker serves on.
    #[test]
    fn a_broken_or_protected_pdf_says_why_it_is_not_drawn() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_flaws");
        let good = Made::default().bytes();
        let mut p = Painter::default();
        let enc = Made { encrypted: true, ..Default::default() }.bytes();
        let outcome = p.draw(&pdf_at(&dir, "enc.pdf", &enc, at(1.0)), &|| true);
        assert!(matches!(outcome, Outcome::Broken(Flaw::Encrypted)), "{outcome:?}");
        let mut seed = 7u32;
        let noise: Vec<u8> = (0..3000)
            .map(|_| {
                seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (seed >> 24) as u8
            })
            .collect();
        let xref = good.windows(4).position(|w| w == b"xref").unwrap();
        let broken: [(&str, Vec<u8>); 5] = [
            ("cut.pdf", good[..good.len() / 2].to_vec()),
            ("no_xref.pdf", [&good[..xref], b"%%EOF\n"].concat()),
            ("noise.pdf", [b"%PDF-1.4\n".as_slice(), &noise].concat()),
            ("html.pdf", b"<html><body>not a PDF</body></html>\n".repeat(10)),
            ("empty.pdf", Vec::new()),
        ];
        for (name, bytes) in broken {
            let outcome = p.draw(&pdf_at(&dir, name, &bytes, at(1.0)), &|| true);
            assert!(matches!(outcome, Outcome::Broken(Flaw::Broken)), "{name}: {outcome:?}");
        }
        let outcome = p.draw(&pdf_at(&dir, "good.pdf", &good, at(1.0)), &|| true);
        assert!(matches!(outcome, Outcome::Drawn(_)), "the worker serves on: {outcome:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PDF is read by its exact name (in a folder `x.`, not `x`), opened
    /// again so for a new worker; changed since, it is not read from its
    /// new bytes (taken for the old ones).
    #[test]
    fn a_pdf_is_read_by_its_exact_name_and_as_it_was() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_exact");
        std::fs::create_dir(crate::fsutil::exact(&dir.join("x."))).unwrap();
        std::fs::create_dir(dir.join("x")).unwrap();
        let path = dir.join("x.").join("a.pdf");
        std::fs::write(crate::fsutil::exact(&path), Made { size: [300, 100], ..Default::default() }.bytes()).unwrap();
        std::fs::write(dir.join("x").join("a.pdf"), Made::default().bytes()).unwrap();
        let doc = Doc::of_file(Kind::Pdf, path.clone(), &std::fs::File::open(crate::fsutil::exact(&path)).unwrap(), 0).unwrap();
        let ask = Ask { lang: "en".into(), ..Ask::new(doc, at(1.0), 16384) };
        let mut p = Painter::default();
        assert_eq!(drawn(&mut p, &ask).full, [300.0, 100.0]);
        p.stop();
        assert_eq!(drawn(&mut p, &again(&ask, at(2.0))).full, [300.0, 100.0], "not opened again by its exact name");
        p.stop();
        std::fs::write(crate::fsutil::exact(&path), Made { size: [300, 100], pages: &["0 1 0 rg 0 0 300 100 re f"], ..Default::default() }.bytes()).unwrap();
        let outcome = p.draw(&again(&ask, at(3.0)), &|| true);
        assert!(matches!(outcome, Outcome::Broken(Flaw::Unread)), "{outcome:?}");
        let _ = std::fs::remove_dir_all(crate::fsutil::exact(&dir));
    }

    /// A PDF on a drive slow to answer holds up nothing but its own drive's
    /// readings: no longer wanted, its worker is ended at once (not waiting
    /// on the drive), and an SVG is drawn meanwhile; one taking too long to
    /// read is given up on in time; the next is drawn once the drive
    /// answers (#615, as #548).
    #[test]
    fn a_pdf_read_slowly_holds_up_nothing_once_passed_over() {
        use crate::pdf::tests::Made;
        let dir = scratch_drive("pdf_slow");
        let made = Made::default().bytes();
        let slow = pdf_at(&dir, "slow.pdf", &made, at(1.0));
        let slower = pdf_at(&dir, "slower.pdf", &made, at(1.0));
        slow_feeds().lock().unwrap().extend([(dir.join("slow.pdf"), HELD), (dir.join("slower.pdf"), HELD)]);
        let mut p = Painter::default();
        // No longer wanted once its drive is waited on: ended while the
        // drive has not answered.
        let outcome = p.draw(&slow, &|| slowed_at(&dir.join("slow.pdf")).is_none());
        assert!(matches!(outcome, Outcome::Stopped), "{outcome:?}");
        let waited = slowed_at(&dir.join("slow.pdf")).expect("not read").elapsed();
        assert!(waited < HELD, "ended once the drive answered");
        assert_eq!(p.pid(), None, "kept");
        drawn(&mut p, &svg(RED, at(1.0)));
        // Once the drive answers.
        answers(&dir.join("slow.pdf"));
        assert_eq!(drawn(&mut p, &pdf_at(&dir, "quick.pdf", &made, at(1.0))).size, [200, 100]);
        let outcome = p.draw(&Ask { timeout: Duration::from_millis(500), ..again(&slower, at(1.0)) }, &|| true);
        assert!(matches!(outcome, Outcome::Failed(Failure::TooSlow)), "{outcome:?}");
        let waited = slowed_at(&dir.join("slower.pdf")).expect("not read").elapsed();
        assert!(waited < HELD, "given up on once the drive answered");
        answers(&dir.join("slower.pdf"));
        assert_eq!(drawn(&mut p, &pdf_at(&dir, "next.pdf", &made, at(1.0))).size, [200, 100]);
        drop_drive(&dir);
    }

    /// SVGs and PDFs are drawn by workers of their own, each kept while the
    /// other draws, each in a job of its own: of the memory asked for,
    /// holding it alone.
    #[test]
    fn svgs_and_pdfs_are_drawn_by_workers_of_their_own() {
        use crate::pdf::tests::Made;
        use windows_sys::Win32::Foundation::CloseHandle;
        use windows_sys::Win32::System::JobObjects::{IsProcessInJob, JobObjectExtendedLimitInformation, QueryInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_ACTIVE_PROCESS};
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
        let dir = scratch("pdf_kinds");
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        let (svg_pid, svg_job) = (p.pid().unwrap(), p.job().unwrap());
        drawn(&mut p, &pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0)));
        let (pdf_pid, pdf_job) = (p.pid().unwrap(), p.job().unwrap());
        assert_ne!(svg_pid, pdf_pid);
        assert_ne!(svg_job, pdf_job);
        drawn(&mut p, &svg(RED, at(2.0)));
        assert_eq!(p.pid(), Some(svg_pid), "the SVGs' worker was ended");
        for (kind, pid, job, limit) in [(Kind::Svg, svg_pid, svg_job, MEMORY_MIN), (Kind::Pdf, pdf_pid, pdf_job, MEMORY)] {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
            let got = unsafe { QueryInformationJobObject(job, JobObjectExtendedLimitInformation, &mut info as *mut _ as *mut std::ffi::c_void, std::mem::size_of_val(&info) as u32, std::ptr::null_mut()) };
            assert!(got != 0 && info.ProcessMemoryLimit == limit, "{kind:?}: {}", info.ProcessMemoryLimit);
            let basic = info.BasicLimitInformation;
            assert!(basic.LimitFlags & JOB_OBJECT_LIMIT_ACTIVE_PROCESS != 0 && basic.ActiveProcessLimit == 1, "{kind:?}: not alone in its job");
            let (mut within, process) = (0, unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) });
            assert!(!process.is_null());
            unsafe {
                IsProcessInJob(process, job, &mut within);
                CloseHandle(process);
            }
            assert!(within != 0, "{kind:?}: not in its job");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The memory the job `job` lets its process take.
    fn limit_of(job: windows_sys::Win32::Foundation::HANDLE) -> usize {
        use windows_sys::Win32::System::JobObjects::{JobObjectExtendedLimitInformation, QueryInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION};
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        let got = unsafe { QueryInformationJobObject(job, JobObjectExtendedLimitInformation, &mut info as *mut _ as *mut std::ffi::c_void, std::mem::size_of_val(&info) as u32, std::ptr::null_mut()) };
        assert!(got != 0);
        info.ProcessMemoryLimit
    }

    /// A worker is given the memory asked for (within `MEMORY_MIN` and
    /// `MEMORY_MAX`); asked for a picture with other memory (the options
    /// changed), it is ended, and the picture drawn by one given that
    /// (#623).
    #[test]
    fn a_worker_is_started_again_with_the_memory_asked_for() {
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        let pid = p.pid().unwrap();
        assert_eq!(limit_of(p.job().unwrap()), MEMORY_MIN);
        drawn(&mut p, &svg(RED, at(2.0)));
        assert_eq!(p.pid(), Some(pid), "not kept with the same memory");
        drawn(&mut p, &Ask { memory: 2 << 30, ..svg(RED, at(1.0)) });
        let again = p.pid().unwrap();
        assert_ne!(again, pid, "kept with other memory");
        assert_eq!(limit_of(p.job().unwrap()), 2 << 30);
        for (asked, given) in [(1, MEMORY_MIN), (usize::MAX, MEMORY_MAX)] {
            drawn(&mut p, &Ask { memory: asked, ..svg(RED, at(1.0)) });
            assert_eq!(limit_of(p.job().unwrap()), given, "{asked}");
        }
        assert!(Ask::new(Doc::new(Kind::Svg, RED.into()), at(1.0), 16384).memory == MEMORY, "not the default");
    }

    /// A worker that found a picture broken, whose job tells only a while
    /// after it answered that it was refused memory, is let go of, the
    /// picture said to need more memory (#615, the third review's 5; #623).
    #[test]
    fn a_worker_found_a_picture_broken_its_job_telling_late_it_was_refused_memory_is_let_go_of() {
        use crate::pdf::tests::Made;
        let dir = scratch("refused_late");
        let sent = dir.join("sent");
        let answered = std::path::PathBuf::from(format!("{}.answered", sent.display()));
        // Its job tells once it answered, as FileR waits on it (asking
        // meanwhile whether the picture is still wanted).
        let told = std::cell::Cell::new(false);
        let wanted = || {
            if !told.get() {
                if let Some(pid) = std::fs::read_to_string(&answered).ok().and_then(|s| s.trim().parse().ok()) {
                    tell_refused(pid);
                    told.set(true);
                }
            }
            true
        };
        let mut p = faked("told_late", &sent);
        let outcome = p.draw(&pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0)), &wanted);
        assert!(told.get(), "not waited on");
        assert!(matches!(outcome, Outcome::Failed(Failure::OutOfMemory)), "{outcome:?}");
        assert_eq!(p.pid(), None, "kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker whose job tells only after it drew that it was refused
    /// memory is let go of before it draws again: the next is not said to
    /// lack what was refused (#615, the third review's 5).
    #[test]
    fn a_worker_its_job_telling_late_it_was_refused_memory_is_let_go_of_before_it_draws_again() {
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        tell_refused(p.pid().unwrap());
        // Drawn: not said to lack what was refused.
        drawn(&mut p, &svg(RED, at(2.0)));
    }

    /// An SVG found broken is not waited on for its worker's job to tell it
    /// was refused memory: a worker refused memory as it draws an SVG ends
    /// itself (its allocator), it does not answer. A PDF found broken is (a
    /// PDF's renderer answers once refused, see `refused_within`; #615, the
    /// fourth review's 2).
    #[test]
    fn a_broken_svg_is_not_waited_on() {
        use crate::pdf::tests::Made;
        let dir = scratch("broken_waits");
        let waits = || REFUSAL_WAITS.with(std::cell::Cell::get);
        let mut p = Painter::default();
        let before = waits();
        assert!(matches!(p.draw(&svg("<svg", at(1.0)), &|| true), Outcome::Broken(Flaw::Broken)));
        assert_eq!(waits(), before, "waited on");
        let made = Made::default().bytes();
        let outcome = p.draw(&pdf_at(&dir, "cut.pdf", &made[..made.len() / 2], at(1.0)), &|| true);
        assert!(matches!(outcome, Outcome::Broken(Flaw::Broken)), "{outcome:?}");
        assert_eq!(waits(), before + 1, "a PDF not waited on");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the job of a worker let go of tells late is not taken for
    /// another worker's, though of the process id it has (ids are used
    /// again): each job tells by a number of its own (#615, the fourth
    /// review's 3).
    #[test]
    fn what_the_job_of_a_worker_let_go_of_tells_late_is_not_taken_for_another() {
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        let old = p.key().unwrap();
        p.stop();
        drawn(&mut p, &svg(RED, at(1.0)));
        let (pid, key) = (p.pid().unwrap(), p.key().unwrap());
        assert_ne!(old, key);
        tell_refused_by(old, pid);
        // Drawn: not said to lack what was refused.
        drawn(&mut p, &svg(RED, at(2.0)));
        assert_eq!(p.pid(), Some(pid), "let go of");
    }

    /// A worker alone in its job (it may start no process) draws text with
    /// the system's fonts: an SVG's (read from their files), and a PDF's
    /// not embedded (found by Windows' renderer; #615, the third review's
    /// 3).
    #[test]
    fn a_worker_alone_in_its_job_draws_text_with_the_systems_fonts() {
        use crate::pdf::tests::Made;
        let dir = scratch("worker_fonts");
        let mut p = Painter::default();
        let d = drawn(&mut p, &svg("<svg xmlns='http://www.w3.org/2000/svg' width='120' height='40'><text x='4' y='28' font-size='24' font-family='Yu Gothic, sans-serif'>日本 Ab</text></svg>", at(1.0)));
        let inked = d.rgba.chunks(4).filter(|px| px[3] > 128).count();
        assert!(inked > 100, "the SVG's: {inked} pixels inked");
        let font = "/Font << /F1 << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> >>";
        let made = Made { size: [120, 40], pages: &["BT /F1 24 Tf 4 10 Td (Ab) Tj ET"], resources: font, ..Default::default() }.bytes();
        let d = drawn(&mut p, &pdf_at(&dir, "text.pdf", &made, at(1.0)));
        let inked = d.rgba.chunks(4).filter(|px| px[0] < 128).count();
        assert!(inked > 50, "the PDF's: {inked} pixels inked");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker refused memory past its job's limit while it drew (a PDF's
    /// renderer leaves out what it could not have memory for) is told of
    /// by its job, and let go of: what it drew is not given, said to need
    /// more memory (#623); one that was not is not taken for one.
    #[test]
    fn a_worker_refused_memory_does_not_give_what_it_drew() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_squeezed");
        let mut p = faked("squeeze", &dir.join("sent"));
        let teller = let_answer_once_told(&dir.join("sent"));
        let outcome = p.draw(&pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0)), &|| true);
        teller.join().unwrap();
        assert!(matches!(outcome, Outcome::Failed(Failure::OutOfMemory)), "{outcome:?}");
        assert_eq!(p.pid(), None, "kept");
        let mut p = Painter::default();
        drawn(&mut p, &pdf_at(&dir, "b.pdf", &Made::default().bytes(), at(1.0)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Past the pixels drawn at once, a PDF's page is drawn at a smaller
    /// scale (a page of 14,400 points, the most there is, at 400 %).
    #[test]
    fn past_the_cap_a_pdf_is_drawn_smaller() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_cap");
        let mut p = Painter::default();
        let d = drawn(&mut p, &pdf_at(&dir, "large.pdf", &Made { size: [14400, 14400], pages: &["1 0 0 rg 0 0 7200 7200 re f"], ..Default::default() }.bytes(), at(4.0)));
        assert_eq!((d.full, d.asked), ([14400.0, 14400.0], 4.0));
        assert!(d.size[0] as u64 * d.size[1] as u64 <= PIXEL_CAP, "{:?}", d.size);
        let [w, h] = [d.size[0] as u32, d.size[1] as u32];
        assert_eq!((pixel(&d.rgba, w, 1, h - 2), pixel(&d.rgba, w, w - 2, 1)), ([255, 0, 0, 255], [255, 255, 255, 255]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// When `path` started to be read or opened slowly (see `slowly`).
    fn slowed_at(path: &std::path::Path) -> Option<Instant> {
        slowed().lock().unwrap().iter().rev().find(|(p, _)| p == path).map(|(_, at)| *at)
    }

    /// A PDF's file opening slowly (on a drive slow to answer) holds up
    /// nothing once its drawing is no longer wanted: the worker is ended at
    /// once, not once the file opened; the file opened for it is not kept
    /// open (#615, the third review's 1 and 4).
    #[test]
    fn a_pdf_opening_slowly_holds_up_nothing() {
        use crate::pdf::tests::Made;
        let dir = scratch_drive("pdf_slow_open");
        let path = dir.join("a.pdf");
        let ask = pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0));
        let mut p = Painter::default();
        drawn(&mut p, &ask);
        // A new worker reads it again: it is opened again.
        p.stop();
        slow_opens().lock().unwrap().push((path.clone(), HELD));
        let outcome = p.draw(&again(&ask, at(2.0)), &|| slowed_at(&path).is_none());
        let opening = slowed_at(&path).expect("not opened again");
        assert!(matches!(outcome, Outcome::Stopped), "{outcome:?}");
        assert!(opening.elapsed() < HELD, "ended once it opened");
        assert_eq!(p.pid(), None, "kept");
        // Once it opened: what is read next of its drive is read after.
        answers(&path);
        drawn(&mut p, &pdf_at(&dir, "b.pdf", &Made::default().bytes(), at(1.0)));
        assert!(!ask.doc.is_open(), "held once opened");
        drop_drive(&dir);
    }

    /// A worker asking to read the picture served again before what it
    /// asked was sent is not served: it is ended, as one saying what it
    /// should not (#615, the third review's 3).
    #[test]
    fn a_worker_reading_again_before_it_was_served_is_ended() {
        use crate::pdf::tests::Made;
        let dir = scratch_drive("greedy");
        let ask = pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0));
        // What it asks first is not served until the test is over.
        slow_feeds().lock().unwrap().push((dir.join("a.pdf"), HELD));
        let mut p = faked("greedy", &dir.join("sent"));
        let outcome = p.draw(&ask, &|| true);
        assert!(matches!(&outcome, Outcome::Failed(Failure::NoWorker(_))), "{outcome:?}");
        assert_eq!(p.pid(), None, "kept");
        drop_drive(&dir);
    }

    /// A worker reading the picture served on and on (asking for the next
    /// reading at once, faster than FileR asks whether the picture is still
    /// wanted) is ended as any other once it is no longer wanted, or takes
    /// too long (#615, the fourth review's 1).
    #[test]
    fn a_worker_reading_on_and_on_is_ended_as_any_other() {
        use crate::pdf::tests::Made;
        let dir = scratch_drive("reader");
        let made = Made::default().bytes();
        let read = 16 * 50;
        // When it read `read` bytes (it reads on, 16 at a time).
        let read_by = |doc: Arc<Doc>| {
            std::thread::spawn(move || {
                let until = Instant::now() + Duration::from_secs(30);
                while doc.fed() < read && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(1));
                }
                Instant::now()
            })
        };
        // No longer wanted once it read that much.
        let ask = pdf_at(&dir, "a.pdf", &made, at(1.0));
        let read_at = read_by(ask.doc.clone());
        let mut p = faked("reader", &dir.join("sent"));
        let outcome = p.draw(&ask, &|| ask.doc.fed() < read);
        assert!(matches!(outcome, Outcome::Stopped), "{outcome:?}");
        assert!(ask.doc.fed() >= read, "not read on: {}", ask.doc.fed());
        let since = read_at.join().unwrap().elapsed();
        assert!(since < Duration::from_secs(2), "ended {since:?} after it was no longer wanted");
        assert_eq!(p.pid(), None, "kept");
        // Taking too long.
        let timeout = Duration::from_secs(4);
        let ask = Ask { timeout, ..pdf_at(&dir, "b.pdf", &made, at(1.0)) };
        let start = Instant::now();
        let outcome = p.draw(&ask, &|| true);
        assert!(matches!(outcome, Outcome::Failed(Failure::TooSlow)), "{outcome:?}");
        assert!(start.elapsed() < timeout + Duration::from_secs(2), "took {:?}", start.elapsed());
        assert!(ask.doc.fed() >= read, "not read on: {}", ask.doc.fed());
        assert_eq!(p.pid(), None, "kept");
        drop_drive(&dir);
    }

    /// A drive's feeding thread gone (it could not be started, or fell
    /// over) is started again: what a worker reads of the drive's files is
    /// read (#615, the fourth review's 6).
    #[test]
    fn a_feeding_thread_gone_is_started_again() {
        use crate::pdf::tests::Made;
        let dir = scratch_drive("feeder_gone");
        let (gone, _) = channel::<Feeding>();
        feeders().lock().unwrap().insert(drive_of(&dir.join("a.pdf")), gone);
        let mut p = Painter::default();
        let ask = Ask { timeout: Duration::from_secs(3), ..pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0)) };
        assert_eq!(drawn(&mut p, &ask).size, [200, 100]);
        drop_drive(&dir);
    }

    /// An exchange with a worker falling over (a panic) lets go of the file
    /// it served all the same (#615, the fourth review's 6).
    #[test]
    fn an_exchange_falling_over_lets_go_of_its_file() {
        use crate::pdf::tests::Made;
        let dir = scratch("exchange_falls");
        let ask = pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0));
        let mut p = Painter::default();
        FALL_OVER.with(|f| f.set(true));
        let fell = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| p.draw(&ask, &|| true))).is_err();
        FALL_OVER.with(|f| f.set(false));
        assert!(fell, "did not fall over");
        assert!(!ask.doc.is_open(), "held");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What a worker answers past what it was asked is not read on (an
    /// answer of 128 MB each), and it is ended once it is asked again
    /// (#615, the third review's 3).
    #[test]
    fn a_worker_answering_what_it_was_not_asked_is_not_read_on() {
        let dir = scratch("flood");
        let mut p = faked("flood", &dir.join("sent"));
        drawn(&mut p, &svg(RED, at(1.0)));
        // The next answer read (held until it is taken), none past it.
        let start = Instant::now();
        while p.replies_read() < 2 && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::thread::sleep(Duration::from_millis(200));
        assert_eq!(p.replies_read(), 2, "answers read");
        let outcome = p.draw(&svg(RED, at(1.0)), &|| true);
        assert!(matches!(&outcome, Outcome::Failed(Failure::NoWorker(_))), "{outcome:?}");
        assert_eq!(p.pid(), None, "kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker runs at the low integrity level, below FileR's: one taken
    /// over by a picture cannot write in FileR's folders (nor in the
    /// user's), nor open FileR to write in its memory; it may write where a
    /// low process may. It reads what FileR may (its own file, the fonts
    /// the user installed; #617).
    #[test]
    fn a_worker_cannot_write_to_what_filer_may() {
        use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId};
        const LOW: u32 = 0x1000;
        let dir = scratch("trespass");
        let theirs = dir.join("filer's");
        std::fs::create_dir_all(&theirs).unwrap();
        std::fs::create_dir_all(dir.join("low")).unwrap();
        std::fs::write(theirs.join("readable.txt"), "FileR's").unwrap();
        let mut p = faked("trespass", &dir.join("low").join("sent"));
        p.env.push((TRESPASS_VAR.into(), format!("{}|{}", theirs.display(), unsafe { GetCurrentProcessId() })));
        drawn(&mut p, &svg(RED, at(1.0)));
        let said = std::fs::read_to_string(dir.join("low").join("sent.trespass")).unwrap_or_default();
        assert_eq!(said, "read \"FileR's\", refused (5), refused (5)", "not read, written where a low process may not, or FileR opened");
        assert!(!theirs.join("written.txt").exists());
        let worker = p.workers[p.last].as_ref().unwrap().process.integrity();
        let own = token_integrity(unsafe { GetCurrentProcess() }).unwrap();
        assert_eq!(worker, Some(LOW), "FileR's is {own:#x}");
        assert!(own > LOW, "FileR is low itself: {own:#x}");
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker drawing for real is as low (the other tests draw SVGs with
    /// text, and PDFs with fonts not in them, with such workers).
    #[test]
    fn a_real_worker_is_low() {
        let mut p = Painter::default();
        drawn(&mut p, &svg(RED, at(1.0)));
        assert_eq!(p.workers[p.last].as_ref().unwrap().process.integrity(), Some(0x1000));
    }

    /// A worker cannot start a process (one taken over by a picture would
    /// otherwise start one out of its job's bounds): its job holds it
    /// alone (#615, the third review's 3).
    #[test]
    fn a_worker_cannot_start_a_process() {
        let dir = scratch("spawn");
        let mut p = faked("spawn", &dir.join("sent"));
        drawn(&mut p, &svg(RED, at(1.0)));
        let said = std::fs::read_to_string(dir.join("sent.spawn")).unwrap_or_default();
        assert!(said.starts_with("refused"), "{said}");
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A worker refused memory while it found it could not draw a picture
    /// is let go of: what it draws next is not said to lack what it was
    /// refused (#615, the third review's 5).
    #[test]
    fn a_worker_refused_memory_saying_it_cannot_draw_is_let_go_of() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_squeezed_broken");
        let mut p = faked("squeeze_broken", &dir.join("sent"));
        let teller = let_answer_once_told(&dir.join("sent"));
        let outcome = p.draw(&pdf_at(&dir, "a.pdf", &Made::default().bytes(), at(1.0)), &|| true);
        teller.join().unwrap();
        let kept = p.pid();
        // Drawn: not said to lack what was refused.
        drawn(&mut p, &pdf_at(&dir, "b.pdf", &Made::default().bytes(), at(1.0)));
        assert_eq!(kept, None, "kept");
        assert!(matches!(outcome, Outcome::Failed(Failure::OutOfMemory)), "{outcome:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A page long and narrow, zoomed in, is drawn as long as a texture
    /// of FileR's may be (32,768 pixels with some graphics cards), past a
    /// Direct3D 11 texture's 16,384: all of it, not said to be broken (the
    /// renderer's bitmaps may be longer, see
    /// `pdf::tests::a_page_is_drawn_as_long_as_a_texture_may_be`; #615, the
    /// third review's 6).
    #[test]
    fn a_long_narrow_pdf_is_drawn_as_long_as_a_texture_may_be() {
        use crate::pdf::tests::Made;
        let dir = scratch("pdf_long");
        let made = Made { size: [10, 14400], pages: &["1 0 0 rg 0 0 10 14400 re f"], ..Default::default() }.bytes();
        let ask = Ask { max_side: 32768, ..pdf_at(&dir, "long.pdf", &made, at(2.2)) };
        let mut p = Painter::default();
        let d = drawn(&mut p, &ask);
        assert_eq!((d.full, d.asked, d.scale, d.size), ([10.0, 14400.0], 2.2, 2.2, [22, 31680]));
        for y in [1, 15840, 31678] {
            assert_eq!(pixel(&d.rgba, 22, 11, y), [255, 0, 0, 255], "at {y}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The Photoshop file `bytes`, written to `name` in `dir`, as FileR
    /// serves it to a worker, to be drawn as `view` says.
    fn psd_at(dir: &std::path::Path, name: &str, bytes: &[u8], view: View) -> Ask {
        let path = dir.join(name);
        std::fs::write(&path, bytes).unwrap();
        let doc = Doc::of_file(Kind::Psd, path.clone(), &std::fs::File::open(&path).unwrap(), 0).unwrap();
        Ask { lang: "en".into(), ..Ask::new(doc, view, 16384) }
    }

    /// The image a PSD holds merged is drawn in a worker, at the scale asked
    /// (a pixel for each of its own), opaque. The worker reads of the file
    /// the rows it draws, each time it draws it (not its layers): drawn
    /// again, of a part, only those of the part. A CMYK one is drawn through
    /// Windows' color management, in the worker (low as it is), as it is in
    /// FileR (#636).
    #[test]
    fn a_psd_is_drawn_in_a_worker_reading_of_it_the_rows_it_draws() {
        use crate::psd::tests::{plane8, Made};
        let dir = scratch("psd");
        let (w, h) = (300, 200);
        let channels = vec![plane8(w, h, |x, _| (x % 256) as u8), plane8(w, h, |_, y| y as u8), plane8(w, h, |x, y| ((x * 3 + y) % 256) as u8)];
        let made = Made { size: [w, h], channels, layers: Some(4), filler: 8 << 20, ..Default::default() }.bytes();
        let ask = psd_at(&dir, "a.psd", &made, at(1.0));
        let mut p = Painter::default();
        let d = drawn(&mut p, &ask);
        assert_eq!((d.full, d.size, d.pages), ([300.0, 200.0], [300, 200], 1));
        assert_eq!(pixel(&d.rgba, 300, 10, 20), [10, 20, 50, 255]);
        assert_eq!(pixel(&d.rgba, 300, 299, 199), [43, 199, (299 * 3 + 199) % 256, 255].map(|v: u32| v as u8));
        let fed = ask.doc.fed();
        assert!(fed > 0 && fed < 1 << 20, "read {fed} bytes of {}", made.len());
        assert!(!ask.doc.is_open(), "the file is held");
        let pid = p.pid();
        let half = drawn(&mut p, &again(&ask, at(0.5)));
        assert_eq!((half.size, p.pid()), ([150, 100], pid), "drawn again by the same worker");
        assert_eq!(pixel(&half.rgba, 150, 5, 10), [11, 20 + 1, ((10 * 3 + 20) + (11 * 3 + 20) + (10 * 3 + 21) + (11 * 3 + 21) + 2) / 4, 255].map(|v: u32| v as u8), "not the mean of the four");
        let before = ask.doc.fed();
        let part = drawn(&mut p, &again(&ask, View { scale: 1.0, fit: None, part: Some([0.0, 100.0, 300.0, 20.0]), cap: PIXEL_CAP }));
        assert_eq!((part.at, part.size), ([0, 100], [300, 20]));
        assert_eq!(pixel(&part.rgba, 300, 10, 5), pixel(&d.rgba, 300, 10, 105));
        let read = ask.doc.fed() - before;
        assert!(read < 200 << 10, "read {read} bytes for 20 rows");
        // Paper and black.
        let inks: Vec<Vec<u8>> = vec![vec![255, 255], vec![255, 255], vec![255, 255], vec![255, 0]];
        let cmyk = Made { mode: 4, size: [2, 1], channels: inks, ..Default::default() }.bytes();
        let d = drawn(&mut p, &psd_at(&dir, "cmyk.psd", &cmyk, at(1.0)));
        let (paper, black) = (pixel(&d.rgba, 2, 0, 0), pixel(&d.rgba, 2, 1, 0));
        assert!(paper[..3].iter().all(|&v| v >= 235) && black[..3].iter().all(|&v| v <= 70), "paper {paper:?}, black {black:?}: not through a profile");
        // Black ink alone prints dark gray, not the black of pure inks.
        assert!(black[..3].iter().all(|&v| v > 0), "black {black:?}: as pure inks, not through a profile");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A video written to `name` in `dir` (see `video::tests::made`), as
    /// FileR serves it to a worker, to be drawn as `view` says. None where
    /// Windows cannot write one (GitHub's CI).
    fn video_at(dir: &std::path::Path, name: &str, size: [u32; 2], par: [u32; 2], turned: u32, view: View) -> Option<Ask> {
        let path = dir.join(name);
        if !crate::video::tests::made(&path, size, par, turned) {
            return None;
        }
        let doc = Doc::of_file(Kind::Video, path.clone(), &std::fs::File::open(&path).unwrap(), 0).unwrap();
        Some(Ask { lang: "en".into(), ..Ask::new(doc, view, 16384) })
    }

    /// A video's first frame is drawn in a worker (read by Windows' Media
    /// Foundation from what FileR serves it, low as the worker is), as it
    /// is shown: its pixels as wide as they are shown, turned as it is
    /// (clockwise, as Windows' thumbnails turn it); and how long it plays
    /// and its codec are told. Drawn again smaller, by the same worker. One
    /// fading in from black is shown by a frame further in. One Windows does
    /// not read is told so (#640).
    #[test]
    fn a_video_is_drawn_in_a_worker_as_it_is_shown() {
        use crate::video::tests::{near, QUARTERS};
        let [red, green, blue, white] = QUARTERS;
        let dir = scratch("video");
        let Some(ask) = video_at(&dir, "plain.mp4", [320, 180], [1, 1], 0, at(1.0)) else { return };
        let mut p = Painter::default();
        let d = drawn(&mut p, &ask);
        assert_eq!((d.full, d.size), ([320.0, 180.0], [320, 180]));
        let corners = |d: &Drawn| {
            let [w, h] = d.size.map(|v| v as u32);
            [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)].map(|(x, y)| pixel(&d.rgba, w, x, y))
        };
        let quarters = |d: &Drawn, want: [[u8; 3]; 4], what: &str| {
            let got = corners(d);
            assert!((0..4).all(|i| near(got[i], want[i])), "{what}: {got:?}, not {want:?}");
        };
        quarters(&d, [red, green, blue, white], "as it is");
        assert!((4_000_000..=6_000_000).contains(&d.media.duration), "plays {}", d.media.duration);
        assert_eq!(crate::video::codec_name(d.media.codec).as_deref(), Some("H.264"));
        assert!(!ask.doc.is_open(), "the file is held");
        let pid = p.pid();
        let half = drawn(&mut p, &again(&ask, at(0.5)));
        assert_eq!((half.size, p.pid()), ([160, 90], pid), "drawn again by the same worker");
        quarters(&half, [red, green, blue, white], "drawn smaller");
        // Pixels 32:27 as wide as high: 360 of them are shown as 426.7.
        let d = drawn(&mut p, &video_at(&dir, "par.mp4", [360, 240], [32, 27], 0, at(1.0)).unwrap());
        assert!((d.full[0] - 360.0 * 32.0 / 27.0).abs() < 0.01 && d.full[1] == 240.0, "{:?}", d.full);
        assert_eq!(d.size, [427, 240]);
        quarters(&d, [red, green, blue, white], "wide pixels");
        for (turned, full, want) in [(90, [180.0, 320.0], [blue, red, white, green]), (180, [320.0, 180.0], [white, blue, green, red]), (270, [180.0, 320.0], [green, white, red, blue])] {
            let d = drawn(&mut p, &video_at(&dir, &format!("turned{turned}.mp4"), [320, 180], [1, 1], turned, at(1.0)).unwrap());
            assert_eq!(d.full, full, "turned {turned}");
            quarters(&d, want, &format!("turned {turned}"));
        }
        // Of a size not of blocks of 16 (H.264 codes it in such blocks):
        // none of the blocks' pixels past it are drawn.
        let d = drawn(&mut p, &video_at(&dir, "odd.mp4", [162, 90], [1, 1], 0, at(1.0)).unwrap());
        assert_eq!(d.size, [162, 90]);
        for (x, y) in [(161, 89), (100, 89), (161, 60)] {
            assert!(near(pixel(&d.rgba, 162, x, y), white), "at ({x}, {y}): {:?}", pixel(&d.rgba, 162, x, y));
        }
        // Fading in from black (its first 12 frames of 30, a key frame
        // every 5): the first key frame further in showing something (at
        // half of it, the 16th frame); drawn again, the same.
        let path = dir.join("fading.mp4");
        assert!(crate::video::tests::made_fading(&path, [320, 180]));
        let doc = Doc::of_file(Kind::Video, path.clone(), &std::fs::File::open(&path).unwrap(), 0).unwrap();
        let ask = Ask { lang: "en".into(), ..Ask::new(doc, at(1.0), 16384) };
        quarters(&drawn(&mut p, &ask), [red, green, blue, white], "fading in");
        quarters(&drawn(&mut p, &again(&ask, at(0.5))), [red, green, blue, white], "fading in, drawn again");
        // The same in HEVC, its decoder decoding every frame: sought.
        let path = dir.join("fading_hevc.mp4");
        if crate::video::tests::made_fading_hevc(&path, [320, 180]) {
            let doc = Doc::of_file(Kind::Video, path.clone(), &std::fs::File::open(&path).unwrap(), 0).unwrap();
            let ask = Ask { lang: "en".into(), ..Ask::new(doc, at(1.0), 16384) };
            let d = drawn(&mut p, &ask);
            assert_eq!(crate::video::codec_name(d.media.codec).as_deref(), Some("HEVC"));
            quarters(&d, [red, green, blue, white], "fading in, HEVC");
            quarters(&drawn(&mut p, &again(&ask, at(0.5))), [red, green, blue, white], "fading in, HEVC, drawn again");
        }
        let not = dir.join("not.mp4");
        std::fs::write(&not, b"not a video at all, nothing Windows reads as one".repeat(100)).unwrap();
        let doc = Doc::of_file(Kind::Video, not.clone(), &std::fs::File::open(&not).unwrap(), 0).unwrap();
        let outcome = p.draw(&Ask { lang: "en".into(), ..Ask::new(doc, at(1.0), 16384) }, &|| true);
        assert!(matches!(outcome, Outcome::Broken(Flaw::Unsupported)), "{outcome:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
