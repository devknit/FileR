//! A video played in the inspector (#641): by Windows' Media Engine, in a
//! worker of its own, as a picture is drawn (see `render`): started at a
//! low integrity level, in a job bounding its memory, its file served as it
//! reads it. It plays the sound itself, and sends FileR its frames at the
//! size they are shown (in pixels: never past its own, nor `FRAME_CAP`),
//! turned and of the shape they are shown: Media Engine turns them, and
//! fits them to the size asked.
//!
//! FileR tells it what to do on its input, between the bytes of its file:
//! `TOLD` comes first, in place of a length (see `fed`).

use super::*;
use std::sync::mpsc::{Receiver, Sender};

/// The argument a player is started with.
pub const PLAY_ARG: &str = "--play-worker";

/// What a player says first: it is one, of this version.
const HELLO: &[u8] = concat!("FileR play worker ", env!("CARGO_PKG_VERSION"), " 1\n").as_bytes();

/// What FileR tells a player follows this, in place of the length of what
/// it sends of its file (`CHUNK` at most, or `UNREAD`: never this).
const TOLD: u32 = 0xFFFF_FFFE;

/// The most pixels of a frame: one shown larger is sent smaller (and shown
/// scaled).
pub const FRAME_CAP: u64 = 1920 * 1080;

/// The longest side of a frame.
const FRAME_SIDE: u32 = 8192;

/// How often a player playing looks for a frame (Media Engine says none is
/// due): more often than a video of 60 frames a second has them.
const TICK: Duration = Duration::from_millis(4);

/// How often a player paused looks for what it was told.
const TICK_PAUSED: Duration = Duration::from_millis(20);

/// How often a player playing says where it is.
const STATE_EVERY: Duration = Duration::from_millis(200);

/// What FileR tells a player.
#[derive(Clone, Debug, PartialEq)]
pub enum Told {
    /// Its file, of `len` bytes, of the kind its extension `ext` says; its
    /// frames of `size`. Told first, once.
    Open { len: u64, ext: String, size: [u32; 2] },
    Play,
    Pause,
    /// To `at` seconds: to a key frame near it unless `exact` (while the
    /// position is dragged).
    Seek { at: f64, exact: bool },
    /// Its sound, from 0 to 1.
    Volume(f32),
    Muted(bool),
    /// Its frames of `size` from now on.
    Size([u32; 2]),
}

/// Where a player is, and what it has.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    /// Where it is, and how long it plays (0 if it is not told), in
    /// seconds.
    pub at: f64,
    pub duration: f64,
    /// Playing (not paused); played to its end.
    pub playing: bool,
    pub ended: bool,
    /// What it has (once `ready`).
    pub video: bool,
    pub audio: bool,
    /// It read what it is (how long it plays, what it has).
    pub ready: bool,
}

/// A frame of a video played.
pub struct Frame {
    pub image: egui::ColorImage,
    /// Where in the video, in seconds (as tests look).
    #[cfg(test)]
    pub at: f64,
}

/// Why a player stopped.
#[derive(Clone, Debug, PartialEq)]
pub enum Stop {
    /// It could not play its file (`Flaw::Unsupported`: Windows cannot).
    Flaw(Flaw),
    Failure(Failure),
}

/// The size of the frames of a video of `full` (its size as it is shown, in
/// pixels), shown at `shown` (of its shape): no larger than its own, nor
/// than `FRAME_CAP`.
pub fn frame_size(full: [f32; 2], shown: [f32; 2]) -> [u32; 2] {
    let full = full.map(|v| f64::from(v).max(1.0));
    let mut scale = (f64::from(shown[0]) / full[0]).min(f64::from(shown[1]) / full[1]).clamp(0.0, 1.0);
    let pixels = full[0] * full[1] * scale * scale;
    if pixels > FRAME_CAP as f64 {
        scale *= (FRAME_CAP as f64 / pixels).sqrt();
    }
    let mut size = full.map(|v| (v * scale).round().clamp(1.0, f64::from(FRAME_SIDE)) as u32);
    if u64::from(size[0]) * u64::from(size[1]) > FRAME_CAP {
        size = full.map(|v| (v * scale).floor().clamp(1.0, f64::from(FRAME_SIDE)) as u32);
    }
    size
}

/// The volume videos are played at, and whether they are muted: as it was
/// last set while FileR runs (not kept past it).
pub fn volume() -> (f32, bool) {
    *VOLUME.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn set_volume(volume: f32, muted: bool) {
    *VOLUME.lock().unwrap_or_else(|e| e.into_inner()) = (volume.clamp(0.0, 1.0), muted);
}

static VOLUME: std::sync::Mutex<(f32, bool)> = std::sync::Mutex::new((1.0, false));

fn put_told(t: &Told) -> Vec<u8> {
    let mut b = TOLD.to_le_bytes().to_vec();
    match t {
        Told::Open { len, ext, size } => {
            b.push(1);
            b.extend(len.to_le_bytes());
            b.push(ext.len() as u8);
            b.extend(ext.as_bytes());
            b.extend(size.iter().flat_map(|v| v.to_le_bytes()));
        }
        Told::Play => b.push(2),
        Told::Pause => b.push(3),
        Told::Seek { at, exact } => {
            b.push(4);
            b.extend(at.to_le_bytes());
            b.push(u8::from(*exact));
        }
        Told::Volume(v) => {
            b.push(5);
            b.extend(v.to_le_bytes());
        }
        Told::Muted(m) => b.extend([6, u8::from(*m)]),
        Told::Size(size) => {
            b.push(7);
            b.extend(size.iter().flat_map(|v| v.to_le_bytes()));
        }
    }
    b
}

/// What FileR told, past `TOLD`.
fn get_told(r: &mut impl Read) -> io::Result<Told> {
    let [code] = get::<1>(r)?;
    Ok(match code {
        1 => {
            let len = get_u64(r)?;
            let [n] = get::<1>(r)?;
            let ext = String::from_utf8(get_bytes(r, usize::from(n))?).map_err(|_| invalid("an extension not of text"))?;
            Told::Open { len, ext, size: [get_u32(r)?, get_u32(r)?] }
        }
        2 => Told::Play,
        3 => Told::Pause,
        4 => Told::Seek { at: get_f64(r)?, exact: get::<1>(r)?[0] != 0 },
        5 => Told::Volume(get_f32(r)?),
        6 => Told::Muted(get::<1>(r)?[0] != 0),
        7 => Told::Size([get_u32(r)?, get_u32(r)?]),
        _ => return Err(invalid("told what it is not told")),
    })
}

fn get_f64(r: &mut impl Read) -> io::Result<f64> {
    get(r).map(f64::from_le_bytes)
}

/// What a player says.
enum Said {
    /// It reads `len` bytes from `offset` of its file (see `fetch`).
    Read { offset: u64, len: u32 },
    Frame(Frame),
    State(State),
    /// It could not play its file: what Media Engine said
    /// (`MF_MEDIA_ENGINE_ERR_*`, 0 if it could not open it), and why.
    Failed { code: u32, hr: i32 },
}

const SAID_READ: u8 = 1;
const SAID_FRAME: u8 = 2;
const SAID_STATE: u8 = 3;
const SAID_FAILED: u8 = 4;

/// What a player says, as FileR takes it: none past what it may say (a
/// frame larger than `FRAME_CAP`).
fn get_said(r: &mut impl Read) -> io::Result<Said> {
    let [tag] = get::<1>(r)?;
    let seconds = |v: f64| if v.is_finite() && v >= 0.0 { v } else { 0.0 };
    Ok(match tag {
        SAID_READ => Said::Read { offset: get_u64(r)?, len: get_u32(r)? },
        SAID_FRAME => {
            let size = [get_u32(r)?, get_u32(r)?];
            let _at = seconds(get_f64(r)?);
            if size.iter().any(|&v| v == 0 || v > FRAME_SIDE) || u64::from(size[0]) * u64::from(size[1]) > FRAME_CAP {
                return Err(invalid("a frame larger than it may be"));
            }
            let rgba = get_bytes(r, size[0] as usize * size[1] as usize * 4)?;
            Said::Frame(Frame { image: egui::ColorImage::from_rgba_premultiplied([size[0] as usize, size[1] as usize], &rgba),
                #[cfg(test)]
                at: _at,
            })
        }
        SAID_STATE => {
            let (at, duration) = (seconds(get_f64(r)?), seconds(get_f64(r)?));
            let [flags] = get::<1>(r)?;
            let on = |bit: u8| flags & bit != 0;
            Said::State(State { at, duration, playing: on(1), ended: on(2), video: on(4), audio: on(8), ready: on(16) })
        }
        SAID_FAILED => Said::Failed { code: get_u32(r)?, hr: get_u32(r)? as i32 },
        _ => return Err(invalid("said what it does not say")),
    })
}

/// A video played, by a worker of its own: ended once let go of.
pub struct Player {
    /// Its process and job (ended on a thread of their own).
    worker: Option<(Process, Job)>,
    told: Sender<Told>,
    shared: Arc<Shared>,
    serving: Arc<Serving>,
    /// Its file (another picture than the still shown: it is not closed as
    /// that one is drawn).
    doc: Arc<Doc>,
    started: Instant,
}

/// What a player said, as FileR keeps it.
#[derive(Default)]
struct Shared {
    /// The last frame not yet taken.
    frame: std::sync::Mutex<Option<Frame>>,
    state: std::sync::Mutex<Option<State>>,
    stop: std::sync::Mutex<Option<Stop>>,
    /// It said hello.
    hello: AtomicBool,
}

/// The arguments a player is started with: `PLAY_ARG`.
#[cfg(not(test))]
fn play_args() -> &'static str {
    PLAY_ARG
}

/// In tests, the test executable runs `tests::player_process` alone (as a
/// player, `tests::PLAYER_VAR` set).
#[cfg(test)]
fn play_args() -> &'static str {
    "--exact render::play::tests::player_process --ignored --test-threads=1 -q"
}

/// A file served as `doc`'s, as another picture: opened by itself.
fn again(doc: &Doc) -> Option<Arc<Doc>> {
    let s = doc.served()?;
    let served = Served {
        path: s.path.clone(),
        len: s.len,
        modified: s.modified,
        file: std::sync::Mutex::new(None),
        #[cfg(test)]
        fed: std::sync::atomic::AtomicU64::new(0),
    };
    Some(Doc::of(doc.kind, Source::File(served), 0))
}

/// The extension of `path` as a player is told it: its letters and digits
/// (a few), lowercase.
fn extension_of(path: &std::path::Path) -> String {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    match ext.len() <= 16 && ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        true => ext.to_ascii_lowercase(),
        false => String::new(),
    }
}

impl Player {
    /// Starts playing the file of `doc` (a video's, served) with `memory`
    /// (`Ask::memory`), its frames of `size`, from `at` seconds; playing if
    /// `play`, else showing the frame there. `ctx` is asked to repaint as a
    /// frame comes, or what it says changes.
    pub fn start(doc: &Doc, memory: usize, size: [u32; 2], at: f64, play: bool, ctx: &egui::Context, env: &[(String, String)]) -> Result<Player, Failure> {
        let doc = again(doc).ok_or_else(|| Failure::NoWorker("not a file".into()))?;
        let Some(served) = doc.served() else { return Err(Failure::NoWorker("not a file".into())) };
        let (len, ext, path) = (served.len, extension_of(&served.path), served.path.clone());
        let no_worker = |e: String| Failure::NoWorker(e);
        let job = Job::new(memory).map_err(no_worker)?;
        let exe = running_exe().map_err(|e| no_worker(e.to_string()))?;
        #[cfg(test)]
        let env = &[env, &[(tests::PLAYER_VAR.to_string(), "1".to_string())]].concat();
        let (process, to_it, from_it) = spawn(&exe, play_args(), env, &job).map_err(|e| no_worker(e.to_string()))?;
        let fail = |process: Process, e: io::Error| {
            process.end();
            Err(no_worker(e.to_string()))
        };
        let watched = match process.try_clone() {
            Ok(p) => p,
            Err(e) => return fail(process, e),
        };
        let input = Arc::new(Input::new(to_it));
        let serving = Arc::new(Serving { live: AtomicBool::new(true), ..Default::default() });
        let shared = Arc::new(Shared::default());
        let (told, asked) = channel::<Told>();
        let writer = {
            let input = input.clone();
            // Until it is let go of (or no longer reads: it was ended).
            std::thread::Builder::new().name("play told".into()).spawn(move || {
                for t in asked {
                    if input.write_all(&put_told(&t)).is_err() {
                        return;
                    }
                }
            })
        };
        let reader = writer.and_then(|_| {
            let reading = Reading { shared: shared.clone(), doc: doc.clone(), input, serving: serving.clone(), ctx: ctx.clone(), process: watched, key: job.key };
            std::thread::Builder::new().name("play said".into()).spawn(move || reading.read(from_it))
        });
        // Once FileR is ending, its file is let go of at once: its drive may
        // keep the process from ending while it is open (#494).
        let watch = reader.and_then(|_| {
            let (serving, doc, ending) = (serving.clone(), doc.clone(), crate::platform::PathAsks::new(&path));
            std::thread::Builder::new().name("play watch".into()).spawn(move || {
                while serving.live.load(Ordering::SeqCst) {
                    if ending.ending() {
                        serving.live.store(false, Ordering::SeqCst);
                        if let Some(s) = doc.served() {
                            s.close();
                        }
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            })
        });
        if let Err(e) = watch {
            serving.live.store(false, Ordering::SeqCst);
            return fail(process, e);
        }
        let (volume, muted) = volume();
        let mut first = vec![Told::Open { len, ext, size }, Told::Volume(volume), Told::Muted(muted)];
        if at > 0.0 {
            first.push(Told::Seek { at, exact: true });
        }
        if play {
            first.push(Told::Play);
        }
        for t in first {
            let _ = told.send(t);
        }
        Ok(Player { worker: Some((process, job)), told, shared, serving, doc, started: Instant::now() })
    }

    /// Tells it `t`: it does it once it read what it was told before.
    pub fn tell(&self, t: Told) {
        let _ = self.told.send(t);
    }

    /// The last frame it sent, if it was not taken.
    pub fn frame(&self) -> Option<Frame> {
        self.shared.frame.lock().unwrap_or_else(|e| e.into_inner()).take()
    }

    /// Where it is, as it last said.
    pub fn state(&self) -> Option<State> {
        *self.shared.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Why it stopped, if it did (it did if it said no hello within
    /// `HELLO_WAIT`).
    pub fn stopped(&self) -> Option<Stop> {
        let stop = self.shared.stop.lock().unwrap_or_else(|e| e.into_inner()).clone();
        stop.or_else(|| (!self.shared.hello.load(Ordering::SeqCst) && self.started.elapsed() >= HELLO_WAIT).then(|| Stop::Failure(Failure::NoWorker(format!("no answer within {} seconds", HELLO_WAIT.as_secs())))))
    }

    /// Its process' id.
    #[cfg(test)]
    pub fn pid(&self) -> Option<u32> {
        self.worker.as_ref().map(|(p, _)| p.id())
    }

    /// Its process' integrity level.
    #[cfg(test)]
    fn integrity(&self) -> Option<u32> {
        self.worker.as_ref().and_then(|(p, _)| p.integrity())
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.serving.live.store(false, Ordering::SeqCst);
        if let Some(s) = self.doc.served() {
            s.close();
        }
        if let Some((process, job)) = self.worker.take() {
            // Not waited for here (the inspector lets go of it as it shows
            // another file).
            let _ = std::thread::Builder::new().name("play end".into()).spawn(move || {
                process.end();
                // What its job told of it is not kept.
                refused(job.key);
            });
        }
    }
}

/// What reads what a player says.
struct Reading {
    shared: Arc<Shared>,
    doc: Arc<Doc>,
    input: Arc<Input>,
    serving: Arc<Serving>,
    ctx: egui::Context,
    process: Process,
    key: usize,
}

impl Reading {
    /// Reads what it says until it ends (or says what it should not), and
    /// then why it stopped.
    fn read(self, out: std::fs::File) {
        let mut out = BufReader::with_capacity(1 << 16, out);
        let stop = self.said(&mut out);
        if !self.serving.live.load(Ordering::SeqCst) {
            return;
        }
        *self.shared.stop.lock().unwrap_or_else(|e| e.into_inner()) = Some(stop);
        self.ctx.request_repaint();
    }

    fn said(&self, out: &mut BufReader<std::fs::File>) -> Stop {
        match get_hello(out, HELLO) {
            Ok(Ok(())) => self.shared.hello.store(true, Ordering::SeqCst),
            Ok(Err(_)) => return Stop::Failure(Failure::OtherVersion),
            Err(_) => return self.ended(),
        }
        loop {
            match get_said(out) {
                Ok(Said::Read { offset, len }) => {
                    // A reading at a time (it reads it as it asked).
                    if self.serving.reading.swap(true, Ordering::SeqCst) {
                        return Stop::Failure(Failure::NoWorker("read again before it was served".into()));
                    }
                    feed(Feed { doc: self.doc.clone(), offset, len, to: self.input.clone(), serving: self.serving.clone() });
                }
                Ok(Said::Frame(frame)) => {
                    *self.shared.frame.lock().unwrap_or_else(|e| e.into_inner()) = Some(frame);
                    self.ctx.request_repaint();
                }
                Ok(Said::State(state)) => {
                    *self.shared.state.lock().unwrap_or_else(|e| e.into_inner()) = Some(state);
                    self.ctx.request_repaint();
                }
                Ok(Said::Failed { code, hr }) => return self.failed(code, hr),
                Err(e) if e.kind() == io::ErrorKind::InvalidData => return Stop::Failure(Failure::NoWorker(e.to_string())),
                Err(_) => return self.ended(),
            }
        }
    }

    /// It was refused memory past its limit, as its job tells (waited on a
    /// while, see `refused_within`).
    fn refused(&self) -> bool {
        refused_within(self.key, REFUSAL_WAIT, &|| self.serving.live.load(Ordering::SeqCst))
    }

    /// Why it ended (it said no more).
    fn ended(&self) -> Stop {
        let code = self.process.end();
        if code == Some(OUT_OF_MEMORY) || self.refused() {
            Stop::Failure(Failure::OutOfMemory)
        } else {
            Stop::Failure(Failure::TooHeavy)
        }
    }

    /// Why it could not play its file, from what it said.
    fn failed(&self, code: u32, hr: i32) -> Stop {
        use windows::Win32::Media::MediaFoundation::*;
        let hr = windows::core::HRESULT(hr);
        if hr == windows::Win32::Foundation::E_OUTOFMEMORY || self.refused() {
            return Stop::Failure(Failure::OutOfMemory);
        }
        if self.serving.unread.load(Ordering::SeqCst) {
            return Stop::Flaw(Flaw::Unread);
        }
        let unsupported = [MF_E_UNSUPPORTED_BYTESTREAM_TYPE, MF_E_UNSUPPORTED_FORMAT, MF_E_TOPO_CODEC_NOT_FOUND, windows::Win32::Foundation::E_NOTIMPL];
        if code == MF_MEDIA_ENGINE_ERR_SRC_NOT_SUPPORTED.0 as u32 || unsupported.contains(&hr) {
            Stop::Flaw(Flaw::Unsupported)
        } else {
            Stop::Flaw(Flaw::Broken)
        }
    }
}

/// Plays a video for FileR, as it tells, by its standard input and output,
/// until it closes them (or the video cannot be played): the exit code.
pub fn serve() -> i32 {
    use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX, SEM_NOOPENFILEERRORBOX};
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS | SEM_NOGPFAULTERRORBOX | SEM_NOOPENFILEERRORBOX);
    }
    // Past its memory, ended at once (see `Allocator`).
    WORKER.store(true, Ordering::Relaxed);
    match work() {
        Ok(()) => 0,
        Err(_) => 1,
    }
}

/// What a player's input has of its file (see `fetch`).
enum Data {
    Bytes(Vec<u8>),
    End,
    Unread,
}

/// A player's output (what it says, from its own thread and Windows'
/// reading its file), and what its input has of its file.
struct Pipes {
    output: std::sync::Mutex<BufWriter<std::fs::File>>,
    data: std::sync::Mutex<Receiver<Data>>,
}

static PLAYER: OnceLock<Pipes> = OnceLock::new();

fn work() -> io::Result<()> {
    use std::os::windows::io::AsHandle;
    let input = std::fs::File::from(io::stdin().as_handle().try_clone_to_owned()?);
    let output = std::fs::File::from(io::stdout().as_handle().try_clone_to_owned()?);
    let (data, data_rx) = channel();
    PLAYER.get_or_init(|| Pipes { output: BufWriter::with_capacity(1 << 16, output).into(), data: data_rx.into() });
    say(|w| w.write_all(HELLO))?;
    let (told, told_rx) = channel();
    std::thread::Builder::new().name("play input".into()).spawn(move || read_input(input, told, data))?;
    play(&told_rx)
}

/// Says what `put` writes, whole, at once.
fn say(put: impl FnOnce(&mut BufWriter<std::fs::File>) -> io::Result<()>) -> io::Result<()> {
    let pipes = PLAYER.get().ok_or_else(|| io::Error::other("no pipes"))?;
    let mut out = pipes.output.lock().unwrap_or_else(|e| e.into_inner());
    put(&mut out)?;
    out.flush()
}

/// Reads the player's input: what it is told, and what it reads of its
/// file, handed on apart. Past what FileR tells, the player ends.
fn read_input(input: std::fs::File, told: Sender<Told>, data: Sender<Data>) {
    let mut r = BufReader::with_capacity(1 << 16, input);
    loop {
        let Ok(n) = get_u32(&mut r) else { return };
        let handed = match n {
            TOLD => match get_told(&mut r) {
                Ok(t) => told.send(t).is_ok(),
                Err(_) => std::process::exit(1),
            },
            0 => data.send(Data::End).is_ok(),
            UNREAD => data.send(Data::Unread).is_ok(),
            n if n as usize <= CHUNK => match get_bytes(&mut r, n as usize) {
                Ok(b) => data.send(Data::Bytes(b)).is_ok(),
                Err(_) => return,
            },
            _ => std::process::exit(1),
        };
        if !handed {
            return;
        }
    }
}

/// Reads `buf.len()` bytes from `offset` of the file played, asking FileR
/// for them: how many it had (fewer past its end). In the player, from the
/// threads reading it (Windows').
fn fetch(offset: u64, buf: &mut [u8]) -> io::Result<usize> {
    let pipes = PLAYER.get().ok_or_else(|| io::Error::other("no pipes"))?;
    // A reading at a time.
    let data = pipes.data.lock().unwrap_or_else(|e| e.into_inner());
    say(|w| {
        w.write_all(&[SAID_READ])?;
        w.write_all(&offset.to_le_bytes())?;
        w.write_all(&(buf.len() as u32).to_le_bytes())
    })?;
    let mut got = 0;
    loop {
        match data.recv() {
            Ok(Data::Bytes(b)) if b.len() <= buf.len() - got => {
                buf[got..got + b.len()].copy_from_slice(&b);
                got += b.len();
            }
            // What comes next is not known: the player ends.
            Ok(Data::Bytes(_)) => std::process::exit(1),
            Ok(Data::End) => return Ok(got),
            Ok(Data::Unread) => return Err(io::Error::other("FileR could not read it")),
            Err(_) => return Err(io::Error::other("FileR is gone")),
        }
    }
}

/// Plays the video FileR tells of, as it tells, until it tells no more or
/// it cannot be played.
fn play(told: &Receiver<Told>) -> io::Result<()> {
    let Ok(Told::Open { len, ext, size }) = told.recv() else { return Ok(()) };
    let failed = |code: u32, hr: i32| {
        say(|w| {
            w.write_all(&[SAID_FAILED])?;
            w.write_all(&code.to_le_bytes())?;
            w.write_all(&hr.to_le_bytes())
        })
    };
    if !crate::video::started() {
        return failed(0, windows::Win32::Foundation::E_NOTIMPL.0);
    }
    let mut engine = match Engine::open(len, &ext, size) {
        Ok(engine) => engine,
        Err(e) => return failed(0, e.code().0),
    };
    let timer = Timer::new();
    let mut said: Option<State> = None;
    let mut said_at = Instant::now();
    loop {
        timer.wait(if said.is_some_and(|s| s.playing) { TICK } else { TICK_PAUSED });
        loop {
            match told.try_recv() {
                Ok(t) => engine.tell(t),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    engine.shut_down();
                    return Ok(());
                }
            }
        }
        if let Some((code, hr)) = engine.failed() {
            engine.shut_down();
            return failed(code, hr);
        }
        engine.frame()?;
        // Said once it read what the video is: where it is, at once once
        // told to go elsewhere.
        let state = engine.state();
        let moved = said.is_some_and(|s| s.at != state.at);
        let changed = said.is_none_or(|s| State { at: 0.0, ..s } != State { at: 0.0, ..state });
        let sought = std::mem::take(&mut engine.sought);
        if state.ready && (changed || (moved && (sought || !state.playing || said_at.elapsed() >= STATE_EVERY))) {
            say(|w| {
                w.write_all(&[SAID_STATE])?;
                w.write_all(&state.at.to_le_bytes())?;
                w.write_all(&state.duration.to_le_bytes())?;
                let flags = [state.playing, state.ended, state.video, state.audio, state.ready].iter().enumerate().fold(0u8, |f, (i, &on)| f | (u8::from(on) << i));
                w.write_all(&[flags])
            })?;
            said = Some(state);
            said_at = Instant::now();
        }
    }
}

/// A timer finer than the system's tick (of 15.6 ms), where Windows has one.
struct Timer(Option<std::os::windows::io::OwnedHandle>);

impl Timer {
    fn new() -> Timer {
        use std::os::windows::io::{FromRawHandle, OwnedHandle};
        use windows_sys::Win32::System::Threading::{CreateWaitableTimerExW, CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS};
        let h = unsafe { CreateWaitableTimerExW(std::ptr::null(), std::ptr::null(), CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, TIMER_ALL_ACCESS) };
        Timer((!h.is_null()).then(|| unsafe { OwnedHandle::from_raw_handle(h) }))
    }

    fn wait(&self, d: Duration) {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::System::Threading::{SetWaitableTimer, WaitForSingleObject, INFINITE};
        let Some(h) = &self.0 else { return std::thread::sleep(d) };
        // In 100 ns, from now (negative).
        let due = -((d.as_nanos() / 100) as i64);
        unsafe {
            if SetWaitableTimer(h.as_raw_handle(), &due, 0, None, std::ptr::null(), 0) == 0 {
                return std::thread::sleep(d);
            }
            WaitForSingleObject(h.as_raw_handle(), INFINITE);
        }
    }
}

/// Whether a player draws its frames without the GPU: in tests that ask
/// it to (`tests::SOFTWARE_VAR`), as it does where it has none.
fn software() -> bool {
    #[cfg(test)]
    return std::env::var_os(tests::SOFTWARE_VAR).is_some();
    #[cfg(not(test))]
    false
}

#[windows::core::implement(windows::Win32::Media::MediaFoundation::IMFMediaEngineNotify)]
struct Notify(std::sync::Mutex<Sender<(u32, usize, u32)>>);

impl windows::Win32::Media::MediaFoundation::IMFMediaEngineNotify_Impl for Notify_Impl {
    fn EventNotify(&self, event: u32, param1: usize, param2: u32) -> windows::core::Result<()> {
        let _ = self.0.lock().unwrap_or_else(|e| e.into_inner()).send((event, param1, param2));
        Ok(())
    }
}

/// The GPU's device a player's frames are drawn with (and decoded with,
/// where it decodes the video).
struct Gpu {
    device: windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    manager: windows::Win32::Media::MediaFoundation::IMFDXGIDeviceManager,
}

impl Gpu {
    fn new() -> windows::core::Result<Gpu> {
        use windows::core::Interface;
        use windows::Win32::Foundation::{E_FAIL, HMODULE};
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_HARDWARE;
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Media::MediaFoundation::MFCreateDXGIDeviceManager;
        let (mut device, mut context) = (None, None);
        unsafe {
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(), D3D11_CREATE_DEVICE_VIDEO_SUPPORT | D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, Some(&mut context))?;
        }
        let none = || windows::core::Error::from(E_FAIL);
        let (device, context) = (device.ok_or_else(none)?, context.ok_or_else(none)?);
        // Used by Media Engine's threads, and this one.
        let multithread: ID3D11Multithread = device.cast()?;
        unsafe {
            let _ = multithread.SetMultithreadProtected(true);
        }
        let (mut token, mut manager) = (0u32, None);
        unsafe { MFCreateDXGIDeviceManager(&mut token, &mut manager)? };
        let manager = manager.ok_or_else(none)?;
        unsafe { manager.ResetDevice(&device, token)? };
        Ok(Gpu { device, context, manager })
    }
}

/// Where a frame is drawn, to be read.
enum Target {
    Gpu { texture: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D, staging: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D },
    Wic(windows::Win32::Graphics::Imaging::IWICBitmap),
}

/// Media Engine playing a video, and its frames.
struct Engine {
    engine: windows::Win32::Media::MediaFoundation::IMFMediaEngine,
    ex: windows::Win32::Media::MediaFoundation::IMFMediaEngineEx,
    events: Receiver<(u32, usize, u32)>,
    gpu: Option<Gpu>,
    target: Option<Target>,
    size: [u32; 2],
    /// It read what the video is.
    ready: bool,
    /// Where to go once it is ready.
    seek: Option<(f64, bool)>,
    /// It was told to go elsewhere since it last said where it is.
    sought: bool,
    /// A frame was sent; it is to be sent again (resized).
    shown: bool,
    again: bool,
    /// Where the last frame is.
    at: f64,
    rgba: Vec<u8>,
}

/// `size` as a player takes it: within `FRAME_SIDE` and `FRAME_CAP`.
fn fitted(size: [u32; 2]) -> [u32; 2] {
    let size = size.map(|v| v.clamp(1, FRAME_SIDE));
    match u64::from(size[0]) * u64::from(size[1]) > FRAME_CAP {
        true => frame_size(size.map(|v| v as f32), [f32::MAX; 2]),
        false => size,
    }
}

impl Engine {
    fn open(len: u64, ext: &str, size: [u32; 2]) -> windows::core::Result<Engine> {
        use windows::core::{Interface, BSTR};
        use windows::Win32::Foundation::E_FAIL;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        use windows::Win32::Media::MediaFoundation::*;
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        let (tx, events) = channel();
        let notify: IMFMediaEngineNotify = Notify(std::sync::Mutex::new(tx)).into();
        let mut attributes = None;
        unsafe { MFCreateAttributes(&mut attributes, 3)? };
        let attributes = attributes.ok_or_else(|| windows::core::Error::from(E_FAIL))?;
        let gpu = if software() { None } else { Gpu::new().ok() };
        unsafe {
            attributes.SetUnknown(&MF_MEDIA_ENGINE_CALLBACK, &notify)?;
            attributes.SetUINT32(&MF_MEDIA_ENGINE_VIDEO_OUTPUT_FORMAT, DXGI_FORMAT_B8G8R8A8_UNORM.0 as u32)?;
            if let Some(gpu) = &gpu {
                attributes.SetUnknown(&MF_MEDIA_ENGINE_DXGI_MANAGER, &gpu.manager)?;
            }
        }
        let factory: IMFMediaEngineClassFactory = unsafe { CoCreateInstance(&CLSID_MFMediaEngineClassFactory, None, CLSCTX_INPROC_SERVER)? };
        let engine = unsafe { factory.CreateInstance(0, &attributes)? };
        let ex: IMFMediaEngineEx = engine.cast()?;
        let bytes = unsafe { MFCreateMFByteStreamOnStream(&crate::pdf::served_by(len, fetch))? };
        // Its name says what it is (the source is not looked for by it).
        let name = BSTR::from(format!("video.{}", if ext.is_empty() { "mp4" } else { ext }));
        unsafe { ex.SetSourceFromByteStream(&bytes, &name)? };
        Ok(Engine { engine, ex, events, gpu, target: None, size: fitted(size), ready: false, seek: None, sought: false, shown: false, again: false, at: 0.0, rgba: Vec::new() })
    }

    fn tell(&mut self, t: Told) {
        unsafe {
            let _ = match t {
                Told::Play => self.engine.Play(),
                Told::Pause => self.engine.Pause(),
                Told::Seek { at, exact } if self.ready => {
                    self.sought = true;
                    self.seek_to(at, exact)
                }
                Told::Seek { at, exact } => {
                    self.seek = Some((at, exact));
                    Ok(())
                }
                Told::Volume(v) => self.engine.SetVolume(f64::from(if v.is_finite() { v.clamp(0.0, 1.0) } else { 1.0 })),
                Told::Muted(m) => self.engine.SetMuted(m),
                Told::Size(size) => {
                    let size = fitted(size);
                    if size != self.size {
                        self.size = size;
                        self.target = None;
                        self.again = self.shown;
                    }
                    Ok(())
                }
                Told::Open { .. } => Ok(()),
            };
        }
    }

    fn seek_to(&self, at: f64, exact: bool) -> windows::core::Result<()> {
        use windows::Win32::Media::MediaFoundation::{MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE, MF_MEDIA_ENGINE_SEEK_MODE_NORMAL};
        let at = if at.is_finite() { at.max(0.0) } else { 0.0 };
        unsafe { self.ex.SetCurrentTimeEx(at, if exact { MF_MEDIA_ENGINE_SEEK_MODE_NORMAL } else { MF_MEDIA_ENGINE_SEEK_MODE_APPROXIMATE }) }
    }

    /// What Media Engine said since it was last asked: if it could not play
    /// the video, why (see `Said::Failed`).
    fn failed(&mut self) -> Option<(u32, i32)> {
        use windows::Win32::Media::MediaFoundation::{MF_MEDIA_ENGINE_EVENT_ERROR, MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA};
        while let Ok((event, param1, param2)) = self.events.try_recv() {
            if event == MF_MEDIA_ENGINE_EVENT_ERROR.0 as u32 {
                return Some((param1 as u32, param2 as i32));
            }
            if event == MF_MEDIA_ENGINE_EVENT_LOADEDMETADATA.0 as u32 {
                self.ready = true;
                if let Some((at, exact)) = self.seek.take() {
                    let _ = self.seek_to(at, exact);
                }
            }
        }
        None
    }

    /// Sends the frame due, if there is one (or the last again, resized).
    fn frame(&mut self) -> io::Result<()> {
        use windows::core::Interface;
        let mut pts = 0i64;
        let due = unsafe { (Interface::vtable(&self.engine).OnVideoStreamTick)(Interface::as_raw(&self.engine), &mut pts) } == windows::Win32::Foundation::S_OK;
        if due {
            self.at = pts as f64 / 1e7;
        } else if !self.again {
            return Ok(());
        }
        self.again = false;
        if self.transfer().is_err() {
            return Ok(());
        }
        self.shown = true;
        let ([w, h], at, rgba) = (self.size, self.at, &self.rgba);
        say(|out| {
            out.write_all(&[SAID_FRAME])?;
            out.write_all(&w.to_le_bytes())?;
            out.write_all(&h.to_le_bytes())?;
            out.write_all(&at.to_le_bytes())?;
            out.write_all(rgba)
        })
    }

    /// Draws the frame shown into `rgba`, of `size`.
    fn transfer(&mut self) -> windows::core::Result<()> {
        use windows::Win32::Foundation::{E_FAIL, RECT};
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Graphics::Imaging::*;
        let [w, h] = self.size;
        if self.target.is_none() {
            self.target = Some(self.target_of(self.size)?);
        }
        let rect = RECT { left: 0, top: 0, right: w as i32, bottom: h as i32 };
        let row = w as usize * 4;
        self.rgba.clear();
        self.rgba.reserve(row * h as usize);
        // Its blue, green, red and alpha: red, green, blue, opaque.
        let rgba = &mut self.rgba;
        let mut put = |bgra: &[u8]| rgba.extend(bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0], 255]));
        match (self.target.as_ref(), self.gpu.as_ref()) {
            (Some(Target::Gpu { texture, staging }), Some(gpu)) => unsafe {
                self.engine.TransferVideoFrame(texture, None, &rect, None)?;
                gpu.context.CopyResource(staging, texture);
                let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
                gpu.context.Map(staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))?;
                for y in 0..h as usize {
                    put(std::slice::from_raw_parts((mapped.pData as *const u8).add(y * mapped.RowPitch as usize), row));
                }
                gpu.context.Unmap(staging, 0);
            },
            (Some(Target::Wic(bitmap)), _) => unsafe {
                self.engine.TransferVideoFrame(bitmap, None, &rect, None)?;
                let lock = bitmap.Lock(&WICRect { X: 0, Y: 0, Width: w as i32, Height: h as i32 }, WICBitmapLockRead.0 as u32)?;
                let stride = lock.GetStride()? as usize;
                let (mut len, mut data) = (0u32, std::ptr::null_mut());
                lock.GetDataPointer(&mut len, &mut data)?;
                if data.is_null() || (h as usize - 1) * stride + row > len as usize {
                    return Err(E_FAIL.into());
                }
                for y in 0..h as usize {
                    put(std::slice::from_raw_parts(data.add(y * stride), row));
                }
            },
            _ => return Err(E_FAIL.into()),
        }
        Ok(())
    }

    fn target_of(&self, [w, h]: [u32; 2]) -> windows::core::Result<Target> {
        use windows::Win32::Foundation::E_FAIL;
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Graphics::Dxgi::Common::{DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC};
        use windows::Win32::Graphics::Imaging::*;
        use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
        let none = || windows::core::Error::from(E_FAIL);
        match &self.gpu {
            Some(gpu) => {
                let mut desc = D3D11_TEXTURE2D_DESC {
                    Width: w,
                    Height: h,
                    MipLevels: 1,
                    ArraySize: 1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    Usage: D3D11_USAGE_DEFAULT,
                    BindFlags: (D3D11_BIND_RENDER_TARGET.0 | D3D11_BIND_SHADER_RESOURCE.0) as u32,
                    CPUAccessFlags: 0,
                    MiscFlags: 0,
                };
                let (mut texture, mut staging) = (None, None);
                unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut texture))? };
                desc.Usage = D3D11_USAGE_STAGING;
                desc.BindFlags = 0;
                desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ.0 as u32;
                unsafe { gpu.device.CreateTexture2D(&desc, None, Some(&mut staging))? };
                Ok(Target::Gpu { texture: texture.ok_or_else(none)?, staging: staging.ok_or_else(none)? })
            }
            None => {
                let wic: IWICImagingFactory = unsafe { CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)? };
                Ok(Target::Wic(unsafe { wic.CreateBitmap(w, h, &GUID_WICPixelFormat32bppBGRA, WICBitmapCacheOnDemand)? }))
            }
        }
    }

    fn state(&self) -> State {
        use windows::Win32::Media::MediaFoundation::MF_MEDIA_ENGINE_READY_HAVE_METADATA;
        let seconds = |v: f64| if v.is_finite() && v >= 0.0 { v } else { 0.0 };
        let e = &self.engine;
        unsafe {
            // Played to its end, it is not paused (it plays from its start
            // once told to play again).
            let ended = e.IsEnded().as_bool();
            State {
                at: seconds(e.GetCurrentTime()),
                duration: seconds(e.GetDuration()),
                playing: !e.IsPaused().as_bool() && !ended,
                ended,
                video: e.HasVideo().as_bool(),
                audio: e.HasAudio().as_bool(),
                ready: e.GetReadyState() >= MF_MEDIA_ENGINE_READY_HAVE_METADATA.0 as u16,
            }
        }
    }

    fn shut_down(&self) {
        unsafe {
            let _ = self.engine.Shutdown();
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// Set for a player started by a test (see `play_args`).
    pub const PLAYER_VAR: &str = "FILER_PLAY_WORKER";

    /// Set for a player drawing its frames without the GPU (`software`).
    pub const SOFTWARE_VAR: &str = "FILER_PLAY_SOFTWARE";

    /// Set for a player that is not one, to what it says instead.
    const FAKE_VAR: &str = "FILER_PLAY_FAKE";

    /// What the test executable runs as a player.
    #[test]
    #[ignore]
    fn player_process() {
        if std::env::var_os(PLAYER_VAR).is_none() {
            return;
        }
        match std::env::var(FAKE_VAR) {
            Ok(fake) => fake_player(&fake),
            Err(_) => std::process::exit(serve()),
        }
    }

    /// Says hello, then what `fake` says, and waits to be ended.
    fn fake_player(fake: &str) -> ! {
        use std::os::windows::io::AsHandle;
        let mut out = std::fs::File::from(io::stdout().as_handle().try_clone_to_owned().unwrap());
        out.write_all(HELLO).unwrap();
        match fake {
            // A frame larger than a frame may be.
            "huge" => {
                out.write_all(&[SAID_FRAME]).unwrap();
                put_u32s(&mut out, &[100_000, 100_000]).unwrap();
                out.write_all(&0.0f64.to_le_bytes()).unwrap();
            }
            // Reads again before it was served.
            "reads" => {
                for _ in 0..2 {
                    out.write_all(&[SAID_READ]).unwrap();
                    out.write_all(&0u64.to_le_bytes()).unwrap();
                    out.write_all(&16u32.to_le_bytes()).unwrap();
                }
            }
            _ => {}
        }
        out.flush().unwrap();
        loop {
            std::thread::sleep(Duration::from_secs(1));
        }
    }

    /// A video of `size` (see `video::tests::made`), in its own folder.
    fn video(name: &str, size: [u32; 2], par: [u32; 2], turned: u32) -> Option<std::path::PathBuf> {
        let dir = std::env::temp_dir().join(format!("filer_play_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp4");
        crate::video::tests::made(&path, size, par, turned).then_some(path)
    }

    fn doc_of(path: &std::path::Path) -> Arc<Doc> {
        let file = std::fs::File::open(path).unwrap();
        Doc::of_file(Kind::Video, path.to_path_buf(), &file, 0).unwrap()
    }

    fn start(path: &std::path::Path, size: [u32; 2], at: f64, play: bool, env: &[(String, String)]) -> Player {
        Player::start(&doc_of(path), MEMORY, size, at, play, &egui::Context::default(), env).unwrap()
    }

    /// Waits up to 20 seconds for `want` of what `p` says, taking its
    /// frames meanwhile (the last kept in `last`).
    fn wait_for(p: &Player, last: &mut Option<Frame>, want: impl Fn(&State, &Option<Frame>) -> bool) -> bool {
        let until = Instant::now() + Duration::from_secs(20);
        while Instant::now() < until {
            if let Some(f) = p.frame() {
                *last = Some(f);
            }
            if want(&p.state().unwrap_or_default(), last) {
                return true;
            }
            if let Some(stop) = p.stopped() {
                panic!("stopped: {stop:?}");
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    /// The colors at the middle of each quarter of `f`.
    fn quarters(f: &Frame) -> [[u8; 4]; 4] {
        let [w, h] = f.image.size;
        [(w / 4, h / 4), (w * 3 / 4, h / 4), (w / 4, h * 3 / 4), (w * 3 / 4, h * 3 / 4)].map(|(x, y)| f.image.pixels[y * w + x].to_array())
    }

    fn played_as_made(env: &[(String, String)]) {
        let _heavy = super::super::tests::heavy();
        let Some(path) = video("played", [120, 80], [1, 1], 0) else { return };
        let p = start(&path, [60, 40], 0.0, true, env);
        assert_eq!(p.integrity(), Some(0x1000), "at a low integrity level");
        let mut last = None;
        assert!(wait_for(&p, &mut last, |s, _| s.ended), "played to its end: {:?}", p.state());
        let s = p.state().unwrap();
        assert!(s.ready && s.video && !s.audio && !s.playing, "{s:?}");
        assert!((s.duration - 0.5).abs() < 0.05, "plays half a second: {s:?}");
        let f = last.expect("no frame");
        assert_eq!(f.image.size, [60, 40], "of the size asked");
        let q = quarters(&f);
        for (px, rgb) in q.iter().zip(crate::video::tests::QUARTERS) {
            assert!(crate::video::tests::near(*px, rgb), "quarters {q:?}");
        }
        drop(p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// A video is played in a worker at a low integrity level: its frames
    /// of the size asked, as it is; it says how long it plays, what it has,
    /// and that it played to its end.
    #[test]
    fn a_video_is_played_in_a_worker() {
        played_as_made(&[]);
    }

    /// Without the GPU, it is played alike.
    #[test]
    fn a_video_is_played_without_the_gpu() {
        played_as_made(&[(SOFTWARE_VAR.to_string(), "1".to_string())]);
    }

    /// A video turned, or of pixels not square, is sent turned and of its
    /// shape: as it is shown, at the size asked (#640).
    #[test]
    fn a_video_is_sent_as_it_is_shown() {
        let _heavy = super::super::tests::heavy();
        let Some(path) = video("turned", [120, 80], [1, 1], 90) else { return };
        let p = start(&path, [40, 60], 0.0, false, &[]);
        let mut last = None;
        assert!(wait_for(&p, &mut last, |_, f| f.is_some()), "no frame: {:?}", p.state());
        let f = last.unwrap();
        assert_eq!(f.image.size, [40, 60]);
        // Turned a quarter clockwise: its bottom left top left.
        let [r, g, b, w] = crate::video::tests::QUARTERS;
        let q = quarters(&f);
        for (px, rgb) in q.iter().zip([b, r, w, g]) {
            assert!(crate::video::tests::near(*px, rgb), "quarters {q:?}");
        }
        drop(p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// Paused, it goes where it is told, and sends the frame there; resized,
    /// it sends it again at the size asked.
    #[test]
    fn a_video_paused_is_sought_and_resized() {
        let _heavy = super::super::tests::heavy();
        let Some(path) = video("sought", [120, 80], [1, 1], 0) else { return };
        let p = start(&path, [60, 40], 0.3, false, &[]);
        let mut last = None;
        assert!(wait_for(&p, &mut last, |s, f| s.ready && f.as_ref().is_some_and(|f| f.at > 0.25)), "not where it was told: {:?} {:?}", p.state(), last.as_ref().map(|f| f.at));
        let s = p.state().unwrap();
        assert!(!s.playing && (s.at - 0.3).abs() < 0.05, "{s:?}");
        p.tell(Told::Size([90, 60]));
        assert!(wait_for(&p, &mut last, |_, f| f.as_ref().is_some_and(|f| f.image.size == [90, 60])), "not sent again resized");
        p.tell(Told::Seek { at: 0.1, exact: true });
        assert!(wait_for(&p, &mut last, |s, f| (s.at - 0.1).abs() < 0.05 && f.as_ref().is_some_and(|f| f.at < 0.2)), "not sought back: {:?}", p.state());
        drop(p);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    /// What is not a video is not played: Windows cannot (as it says).
    #[test]
    fn what_is_not_a_video_is_not_played() {
        let _heavy = super::super::tests::heavy();
        let dir = std::env::temp_dir().join(format!("filer_play_not_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp4");
        std::fs::write(&path, b"not a video".repeat(100)).unwrap();
        let p = start(&path, [60, 40], 0.0, true, &[]);
        let until = Instant::now() + Duration::from_secs(20);
        while p.stopped().is_none() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(p.stopped(), Some(Stop::Flaw(Flaw::Unsupported)));
        drop(p);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A player saying what it may not (a frame too large to be one, or
    /// reading again before it was served) is stopped, and taken at its word
    /// no further.
    #[test]
    fn a_player_saying_what_it_may_not_is_stopped() {
        let dir = std::env::temp_dir().join(format!("filer_play_fake_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.mp4");
        std::fs::write(&path, b"0123456789abcdef").unwrap();
        // Its first reading not served before it reads again.
        slow_feeds().lock().unwrap().push((path.clone(), Duration::from_secs(5)));
        for (fake, said) in [("huge", "a frame larger than it may be"), ("reads", "read again before it was served")] {
            let p = start(&path, [60, 40], 0.0, true, &[(FAKE_VAR.to_string(), fake.to_string())]);
            let until = Instant::now() + Duration::from_secs(20);
            while p.stopped().is_none() && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            assert_eq!(p.stopped(), Some(Stop::Failure(Failure::NoWorker(said.into()))), "{fake}");
            assert!(p.frame().is_none());
        }
        slow_feeds().lock().unwrap().retain(|(p, _)| p != &path);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Let go of, a player ends, its file closed.
    #[test]
    fn a_player_let_go_of_ends() {
        let _heavy = super::super::tests::heavy();
        let Some(path) = video("ends", [120, 80], [1, 1], 0) else { return };
        let p = start(&path, [60, 40], 0.0, false, &[]);
        let mut last = None;
        assert!(wait_for(&p, &mut last, |_, f| f.is_some()), "no frame");
        let pid = p.pid().unwrap();
        let doc = p.doc.clone();
        assert!(doc.is_open(), "its file open as it plays");
        drop(p);
        let process = unsafe { windows_sys::Win32::System::Threading::OpenProcess(windows_sys::Win32::System::Threading::PROCESS_SYNCHRONIZE, 0, pid) };
        if !process.is_null() {
            let waited = unsafe { windows_sys::Win32::System::Threading::WaitForSingleObject(process, 5000) };
            unsafe { windows_sys::Win32::Foundation::CloseHandle(process) };
            assert_eq!(waited, windows_sys::Win32::Foundation::WAIT_OBJECT_0, "still running");
        }
        let until = Instant::now() + Duration::from_secs(5);
        while doc.is_open() && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!doc.is_open(), "its file still open");
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn frames_are_no_larger_than_the_video_nor_the_cap() {
        assert_eq!(frame_size([1920.0, 1080.0], [960.0, 540.0]), [960, 540]);
        assert_eq!(frame_size([640.0, 360.0], [1280.0, 720.0]), [640, 360], "not past its own");
        let [w, h] = frame_size([3840.0, 2160.0], [3840.0, 2160.0]);
        assert!(u64::from(w) * u64::from(h) <= FRAME_CAP && w >= 1900 && (f64::from(w) / f64::from(h) - 16.0 / 9.0).abs() < 0.01, "{w} × {h}");
        assert_eq!(frame_size([100.0, 50.0], [0.0, 0.0]), [1, 1]);
        assert_eq!(fitted([0, 100_000]), [1, FRAME_SIDE]);
    }

    #[test]
    fn what_is_told_is_read_as_it_was() {
        let all = [
            Told::Open { len: 1 << 40, ext: "mp4".into(), size: [640, 360] },
            Told::Play,
            Told::Pause,
            Told::Seek { at: 12.5, exact: false },
            Told::Volume(0.25),
            Told::Muted(true),
            Told::Size([3, 4]),
        ];
        for t in all {
            let b = put_told(&t);
            assert_eq!(b[..4], TOLD.to_le_bytes());
            assert_eq!(get_told(&mut &b[4..]).unwrap(), t);
        }
    }
}
