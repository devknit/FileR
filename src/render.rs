//! Pictures drawn in a process of their own (#614).
//!
//! FileR starts itself again as a worker (`WORKER_ARG`, handled first thing
//! in `main`: no window, no session, no other instance asked), in a job
//! that ends it with FileR, even when FileR is ended from outside or falls
//! over, and bounds the memory it may take (`MEMORY_LIMIT`). A picture made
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
//! The kinds of pictures (`Kind`) are drawn alike: a kind is added by
//! parsing and drawing it in `Picture`.

use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

/// The argument FileR is started with to be a worker.
pub const WORKER_ARG: &str = "--render-worker";

/// The memory a worker may take (its private bytes): past it, what it
/// asks for is refused and it ends. Four times what the heaviest SVGs
/// measured for #614 took at their peak (about 120 MB drawn at 2048 ×
/// 2048, a blur over a turbulence over the whole of it), and less than a
/// tenth of the memory of most PCs FileR runs on.
pub const MEMORY_LIMIT: usize = 512 << 20;

/// How long a picture may take to be drawn before it is given up on: three
/// times what the heaviest SVG measured for #614 took (50,000 curves, 5.9 s
/// at 1250 × 1250).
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
/// inspector (8192 × 4096, 128 MB): a quarter of `MEMORY_LIMIT`, the rest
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
const HELLO: &[u8] = concat!("FileR render worker ", env!("CARGO_PKG_VERSION"), " 2\n").as_bytes();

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
}

impl Kind {
    fn code(self) -> u8 {
        match self {
            Kind::Svg => 1,
        }
    }

    fn of(code: u8) -> Option<Kind> {
        match code {
            1 => Some(Kind::Svg),
            _ => None,
        }
    }
}

/// A picture's bytes, sent to a worker once (it keeps the picture parsed).
pub struct Doc {
    id: u64,
    kind: Kind,
    bytes: Vec<u8>,
}

impl Doc {
    pub fn new(kind: Kind, bytes: Vec<u8>) -> Arc<Doc> {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        Arc::new(Doc { id: NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed), kind, bytes })
    }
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
}

impl Ask {
    pub fn new(doc: Arc<Doc>, view: View, max_side: u32) -> Ask {
        Ask { doc, view, max_side: max_side.max(1), lang: crate::i18n::current(), timeout: TIMEOUT, pause: Duration::ZERO }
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
}

/// Without its pixels.
impl std::fmt::Debug for Drawn {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Drawn").field("full", &self.full).field("asked", &self.asked).field("scale", &self.scale).field("at", &self.at).field("size", &self.size).finish_non_exhaustive()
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

#[derive(Debug)]
pub enum Outcome {
    Drawn(Drawn),
    /// Not a picture of its kind, or broken.
    Broken,
    /// No longer wanted: its worker was ended.
    Stopped,
    /// Its worker ended (or could not be started).
    Failed(Failure),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Failure {
    /// Too large or complex: its worker ended drawing it (out of memory or
    /// stack, or fallen over).
    TooHeavy,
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

/// What FileR asks a worker: to draw the picture `doc` (sent with it, or
/// the one it keeps).
struct Request {
    kind: Kind,
    doc: u64,
    view: View,
    max_side: u32,
    pause: Duration,
    lang: String,
    bytes: Option<Vec<u8>>,
}

/// The most bytes of a picture sent (an SVG's text, at most
/// `svg::TEXT_LIMIT`).
const BYTES_LIMIT: usize = 32 << 20;

/// A request for `ask` as it is sent, up to the picture's bytes (sent after
/// it if `bytes`).
fn put_request(ask: &Ask, bytes: bool) -> Vec<u8> {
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
    let _ = match bytes {
        true => put_u32s(&mut w, &[1, ask.doc.bytes.len() as u32]),
        false => put_u32s(&mut w, &[0]),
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
    let bytes = match get_u32(r)? {
        0 => None,
        _ => {
            let len = get_u32(r)? as usize;
            if len > BYTES_LIMIT {
                return Err(invalid("too long"));
            }
            Some(get_bytes(r, len)?)
        }
    };
    Ok(Some(Request { kind, doc, view, max_side: max_side.max(1), pause: Duration::from_millis(u64::from(pause)), lang, bytes }))
}

/// What a worker answers.
enum Reply {
    /// It said hello (it started, and is of this version).
    Ready,
    Drawn(Drawn),
    Broken,
    /// It does not have the picture asked for (send it).
    Missing,
}

fn put_reply(w: &mut impl Write, reply: &Reply) -> io::Result<()> {
    match reply {
        Reply::Drawn(d) => {
            w.write_all(&[1])?;
            put_f32s(w, &[d.full[0], d.full[1], d.asked, d.scale])?;
            put_u32s(w, &[d.at[0], d.at[1], d.size[0] as u32, d.size[1] as u32])?;
            w.write_all(&d.rgba)?;
        }
        Reply::Broken => w.write_all(&[2])?,
        Reply::Missing => w.write_all(&[3])?,
        Reply::Ready => w.write_all(HELLO)?,
    }
    w.flush()
}

fn get_reply(r: &mut impl Read) -> io::Result<Reply> {
    let [tag] = get::<1>(r)?;
    Ok(match tag {
        1 => {
            let f = [get_f32(r)?, get_f32(r)?, get_f32(r)?, get_f32(r)?];
            let n = [get_u32(r)?, get_u32(r)?, get_u32(r)?, get_u32(r)?];
            let size = [n[2] as usize, n[3] as usize];
            // Read only within what any request lets be drawn: whether it is
            // what was asked for is told by `Painter::draw`.
            if size.contains(&0) || size[0] as u64 * size[1] as u64 > MAX_CAP {
                return Err(invalid("pixels not drawn as asked"));
            }
            let rgba = get_bytes(r, size[0] * size[1] * 4)?;
            Reply::Drawn(Drawn { full: [f[0], f[1]], asked: f[2], scale: f[3], at: [n[0], n[1]], size, rgba })
        }
        2 => Reply::Broken,
        3 => Reply::Missing,
        _ => return Err(invalid("reply")),
    })
}

/// Reads up to the worker's hello: what comes before it is skipped (the
/// lines of the test harness the worker is started from in tests). A hello
/// of another version (FileR.exe replaced by an update meanwhile) is not
/// taken: `Ok(Err)`, with what it said.
fn get_hello(r: &mut impl BufRead) -> io::Result<Result<(), String>> {
    let mut line = Vec::new();
    for _ in 0..64 {
        line.clear();
        if (&mut *r).take(4096).read_until(b'\n', &mut line)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        if line.ends_with(HELLO) {
            return Ok(Ok(()));
        }
        let name = &HELLO[..HELLO.iter().position(|&b| b.is_ascii_digit()).unwrap_or(0)];
        if line.windows(name.len()).any(|w| w == name) {
            return Ok(Err(String::from_utf8_lossy(&line).trim().to_string()));
        }
    }
    Err(invalid("no hello"))
}

/// A picture parsed, kept by the worker to be drawn again.
enum Picture {
    Svg(resvg::usvg::Tree),
}

impl Picture {
    fn parse(kind: Kind, bytes: &[u8], lang: &str) -> Option<Picture> {
        match kind {
            Kind::Svg => crate::svg::parse(bytes, lang).map(Picture::Svg),
        }
    }

    fn size(&self) -> [f32; 2] {
        match self {
            Picture::Svg(tree) => crate::svg::size(tree),
        }
    }

    fn draw(&self, at: &Placed) -> Option<Vec<u8>> {
        match self {
            Picture::Svg(tree) => crate::svg::draw(tree, at),
        }
    }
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
    let mut input = io::stdin().lock();
    // Written as they are (not by lines).
    let mut out = BufWriter::with_capacity(1 << 16, std::fs::File::from(io::stdout().as_handle().try_clone_to_owned()?));
    put_reply(&mut out, &Reply::Ready)?;
    let mut kept: Option<(u64, Picture)> = None;
    while let Some(request) = get_request(&mut input)? {
        let reply = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| answer(request, &mut kept))).unwrap_or_else(|_| {
            kept = None;
            Reply::Broken
        });
        put_reply(&mut out, &reply)?;
    }
    Ok(())
}

fn answer(r: Request, kept: &mut Option<(u64, Picture)>) -> Reply {
    std::thread::sleep(r.pause);
    if let Some(bytes) = r.bytes {
        // The one kept is let go of first.
        *kept = None;
        match Picture::parse(r.kind, &bytes, &r.lang) {
            Some(p) => *kept = Some((r.doc, p)),
            None => return Reply::Broken,
        }
    }
    let Some((_, picture)) = kept.as_ref().filter(|(id, _)| *id == r.doc) else { return Reply::Missing };
    let full = picture.size();
    let Some(at) = placed(full, &r.view, r.max_side) else { return Reply::Broken };
    match picture.draw(&at) {
        Some(rgba) => Reply::Drawn(Drawn { full, asked: at.asked, scale: at.scale, at: at.at, size: at.size.map(|v| v as usize), rgba }),
        None => Reply::Broken,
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

/// The job the workers are in: it ends them once FileR ends (its handle is
/// closed then, and never before), and bounds the memory each may take.
struct Job(windows_sys::Win32::Foundation::HANDLE);

// A handle, used from any thread.
unsafe impl Send for Job {}
unsafe impl Sync for Job {}

fn job() -> Result<&'static Job, String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::JobObjects::*;
    static JOB: OnceLock<Result<Job, String>> = OnceLock::new();
    JOB.get_or_init(|| unsafe {
        // Not inherited: the workers do not hold it (they would keep
        // themselves from being ended with it).
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if job.is_null() {
            return Err(io::Error::last_os_error().to_string());
        }
        let mut limits: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY | JOB_OBJECT_LIMIT_DIE_ON_UNHANDLED_EXCEPTION;
        limits.ProcessMemoryLimit = MEMORY_LIMIT;
        let set = SetInformationJobObject(job, JobObjectExtendedLimitInformation, &limits as *const _ as *const std::ffi::c_void, std::mem::size_of_val(&limits) as u32);
        if set == 0 {
            let e = io::Error::last_os_error().to_string();
            CloseHandle(job);
            return Err(e);
        }
        Ok(Job(job))
    })
    .as_ref()
    .map_err(Clone::clone)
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

    fn ended(&self) -> bool {
        use windows_sys::Win32::Foundation::WAIT_OBJECT_0;
        use windows_sys::Win32::System::Threading::WaitForSingleObject;
        unsafe { WaitForSingleObject(self.raw(), 0) == WAIT_OBJECT_0 }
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

/// Starts `exe` with `args` (and `env` added to FileR's variables) as a
/// worker: with no window, and no "working in background" pointer (it shows
/// none, and never takes messages: Windows would show the pointer for
/// seconds); put in `job` before it runs; given the two pipes as its
/// standard input and output, and no other handle (none FileR's shell
/// extensions or the program that started FileR left inheritable). The
/// process, and the pipes to its input and from its output.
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
    let mut started: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
    let made = unsafe {
        CreateProcessW(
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
    if unsafe { AssignProcessToJobObject(job.0, process.raw()) } == 0 || unsafe { ResumeThread(thread.as_raw_handle()) } == u32::MAX {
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
    requests: Sender<Sent>,
    replies: Receiver<Result<Reply, Gone>>,
    /// It said hello: it started, and is of this version.
    ready: bool,
    /// The picture it keeps.
    doc: Option<u64>,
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
    fn start(env: &[(String, String)]) -> Result<Worker, String> {
        let job = job()?;
        let exe = running_exe().map_err(|e| e.to_string())?;
        #[cfg(test)]
        let env = &[env, &[(tests::WORKER_VAR.to_string(), "1".to_string())]].concat();
        let (process, mut to_it, from_it) = spawn(&exe, worker_args(), env, job).map_err(|e| e.to_string())?;
        let (requests, asked) = channel::<Sent>();
        let (tx, replies) = channel();
        let threads = std::thread::Builder::new().name("render requests".into()).spawn(move || {
            // Until it is let go of (or no longer reads: it was ended).
            for (head, doc) in asked {
                let sent = to_it.write_all(&head).and_then(|()| doc.map_or(Ok(()), |d| to_it.write_all(&d.bytes))).and_then(|()| to_it.flush());
                if sent.is_err() {
                    return;
                }
            }
        });
        let threads = threads.and_then(|_| std::thread::Builder::new().name("render replies".into()).spawn(move || read_replies(from_it, tx)));
        if let Err(e) = threads {
            process.end();
            return Err(e.to_string());
        }
        Ok(Worker { process, requests, replies, ready: false, doc: None })
    }

    /// Asks it to draw `ask` (sending the picture with it if `bytes`), once
    /// it said hello, and waits for its answer while it is wanted, no longer
    /// than its timeout (nor `HELLO_WAIT` for its hello). Nothing waits on
    /// the worker: what it is asked is written by a thread of its own.
    fn exchange(&mut self, ask: &Ask, bytes: bool, wanted: &dyn Fn() -> bool) -> Exchange {
        let start = Instant::now();
        let mut sent = false;
        loop {
            if self.ready && !sent {
                if self.requests.send((put_request(ask, bytes), bytes.then(|| ask.doc.clone()))).is_err() {
                    return Exchange::Ended(None);
                }
                sent = true;
            }
            match self.replies.recv_timeout(POLL) {
                Ok(Ok(Reply::Ready)) => self.ready = true,
                Ok(Ok(reply)) if sent => return Exchange::Reply(reply),
                Ok(Ok(_)) => return Exchange::Wrong("answered what it was not asked".into()),
                Ok(Err(Gone::OtherVersion)) => return Exchange::OtherVersion,
                Ok(Err(Gone::Ended(why))) => return Exchange::Ended(Some(why)),
                Ok(Err(Gone::Wrong(what))) => return Exchange::Wrong(what),
                Err(RecvTimeoutError::Disconnected) => return Exchange::Ended(None),
                Err(RecvTimeoutError::Timeout) => {
                    if !wanted() {
                        return Exchange::Stopped;
                    }
                    if !self.ready && start.elapsed() >= HELLO_WAIT.min(ask.timeout) {
                        return Exchange::Ended(Some(format!("no answer within {} seconds", HELLO_WAIT.min(ask.timeout).as_secs())));
                    }
                    if start.elapsed() >= ask.timeout {
                        return Exchange::TooSlow;
                    }
                    // Ended, though its pipe is not closed (held by a
                    // process that started meanwhile, inheriting it).
                    if self.process.ended() {
                        return Exchange::Ended(None);
                    }
                }
            }
        }
    }

    /// Ends it, at once, and how it ended.
    fn end(self) -> Option<u32> {
        self.process.end()
    }
}

/// Reads what a worker answers, and hands it on, until it ends.
fn read_replies(out: std::fs::File, tx: Sender<Result<Reply, Gone>>) {
    let mut out = BufReader::with_capacity(1 << 16, out);
    let hello = match get_hello(&mut out) {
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

/// Draws pictures in a worker process, one at a time: started the first
/// time one is drawn, kept while it is well, ended once a picture is no
/// longer wanted while it draws it, takes too long, or when let go of.
#[derive(Default)]
pub struct Painter {
    worker: Option<Worker>,
    /// Variables set for the workers (none but in tests: what they are to
    /// do).
    env: Vec<(String, String)>,
    /// How the last worker ended.
    #[cfg(test)]
    ended: Option<u32>,
}

impl Painter {
    /// Draws `ask`; `wanted` says whether it still is (asked every `POLL`).
    pub fn draw(&mut self, ask: &Ask, wanted: &dyn Fn() -> bool) -> Outcome {
        loop {
            // One that ended meanwhile (ended from outside) is not asked.
            if self.worker.as_ref().is_some_and(|w| w.process.ended()) {
                self.stop();
            }
            let w = match &mut self.worker {
                Some(w) => w,
                None => match Worker::start(&self.env) {
                    Ok(w) => self.worker.insert(w),
                    Err(why) => return Outcome::Failed(Failure::NoWorker(why)),
                },
            };
            let bytes = w.doc != Some(ask.doc.id);
            let outcome = match w.exchange(ask, bytes, wanted) {
                Exchange::Reply(Reply::Drawn(d)) if as_asked(&d, ask) => {
                    w.doc = Some(ask.doc.id);
                    Outcome::Drawn(d)
                }
                Exchange::Reply(Reply::Drawn(d)) => {
                    self.stop();
                    Outcome::Failed(Failure::NoWorker(format!("drew {} × {} pixels, not as asked", d.size[0], d.size[1])))
                }
                // Sent again, with the picture.
                Exchange::Reply(Reply::Missing) if !bytes => {
                    w.doc = None;
                    continue;
                }
                Exchange::Reply(_) => {
                    w.doc = None;
                    Outcome::Broken
                }
                Exchange::Stopped => {
                    self.stop();
                    Outcome::Stopped
                }
                Exchange::TooSlow => {
                    self.stop();
                    Outcome::Failed(Failure::TooSlow)
                }
                Exchange::OtherVersion => {
                    self.stop();
                    Outcome::Failed(Failure::OtherVersion)
                }
                Exchange::Wrong(what) => {
                    self.stop();
                    Outcome::Failed(Failure::NoWorker(what))
                }
                Exchange::Ended(why) => {
                    let ready = w.ready;
                    self.stop();
                    match ready {
                        true => Outcome::Failed(Failure::TooHeavy),
                        false => Outcome::Failed(Failure::NoWorker(why.unwrap_or_else(|| "ended as it started".into()))),
                    }
                }
            };
            return outcome;
        }
    }

    /// Ends the worker, if any (it keeps a picture parsed, and its fonts).
    pub fn stop(&mut self) {
        if let Some(w) = self.worker.take() {
            let _ended = w.end();
            #[cfg(test)]
            {
                self.ended = _ended;
            }
        }
    }

    /// The worker's process, while there is one.
    #[cfg(test)]
    pub fn pid(&self) -> Option<u32> {
        self.worker.as_ref().map(|w| unsafe { windows_sys::Win32::System::Threading::GetProcessId(w.process.raw()) })
    }

    /// The picture the worker keeps.
    #[cfg(test)]
    pub fn kept(&self) -> Option<u64> {
        self.worker.as_ref().and_then(|w| w.doc)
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
    /// `long`, `empty` or `nan` (answers the first request with pixels not
    /// as asked: 1 × 4,000,000, none, at a scale not a number). It notes in
    /// the file `SENT_VAR` names whether it was sent anything (looked at
    /// once 300 ms passed, and then as it waits, until ended).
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
                    let _ = put_u32s(&mut reply, &[0, 0, size[0], size[1]]);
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
    /// whether they were sent anything in `sent`.
    fn faked(fake: &str, sent: &std::path::Path) -> Painter {
        let mut p = Painter::default();
        p.env = vec![(FAKE_VAR.into(), fake.into()), (SENT_VAR.into(), sent.display().to_string())];
        p
    }

    /// The pictures made to be heavy are drawn one at a time (no more than
    /// one worker using up a CPU and its memory).
    pub fn heavy() -> std::sync::MutexGuard<'static, ()> {
        static HEAVY: Mutex<()> = Mutex::new(());
        HEAVY.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn svg(text: impl Into<Vec<u8>>, view: View) -> Ask {
        Ask { lang: "en".into(), ..Ask::new(Doc::new(Kind::Svg, text.into()), view, 16384) }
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
        assert!(matches!(p.draw(&svg("<svg", at(1.0)), &|| true), Outcome::Broken));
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
        let again = Ask { lang: "en".into(), ..Ask::new(ask.doc.clone(), at(3.0), 16384) };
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
        assert!(matches!(outcome, Outcome::Failed(Failure::TooHeavy)), "{outcome:?}");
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
            assert!(matches!(outcome, Outcome::Drawn(_) | Outcome::Broken | Outcome::Failed(Failure::TooHeavy | Failure::TooSlow)), "{name}: {outcome:?}");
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
        assert!(matches!(outcome, Outcome::Drawn(_) | Outcome::Failed(Failure::TooHeavy)), "{outcome:?}");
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
        assert_eq!(get_hello(&mut ok).unwrap(), Ok(()), "the lines of the test harness skipped");
        let mut other = io::Cursor::new(b"FileR render worker 0.0.1 2\n".to_vec());
        assert_eq!(get_hello(&mut other).unwrap(), Err("FileR render worker 0.0.1 2".into()));
        assert!(get_hello(&mut io::Cursor::new(Vec::new())).is_err());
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
        let d = |full: [f32; 2], asked: f32, size: [usize; 2]| Drawn { full, asked, scale: asked, at: [0, 0], size, rgba: vec![0; size[0] * size[1] * 4] };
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
}
