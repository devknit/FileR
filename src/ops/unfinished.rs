//! Where the copies and moves under way write (#561). A job ended with its
//! process (Task Manager, a forced shutdown, a power cut, FileR closed "now"
//! while it ran: #560) leaves its target half written: a file under its own
//! name or as `name.filer-tmp`, a folder lacking some of what it holds.
//! Nothing tells those apart from what the user put there, so they are not
//! removed: the next FileR tells where they may be.
//!
//! A job records the folder it writes into once, as it starts writing, and
//! takes the record away as it ends (cancelled or failing too): nothing is
//! done for each file. A process keeps the records of its jobs in a file of
//! its own (`<pid>-<when it started>.json`, in the folder `jobs` of the
//! config folder): two FileRs at once (one ending, waiting for the shell's
//! work, as another starts: #560) never write over each other's. Those of a
//! process no longer running are of jobs it left cut short.
//!
//! What a job does each time FileR is used costs it little (a job of one
//! small file would take twice as long, a file made, renamed or removed
//! for it each time): the file is opened at the first job and held open
//! (others may read it), each change written over it from its start in one
//! write, which a process killed does not leave half done, padded with
//! spaces to what was there. No job under way, it tells so; it goes as
//! FileR ends as it should (see `Store::end`). It is not made sure to be
//! on the disk: a process ended (killed, closed "now") leaves what it wrote
//! with Windows, which writes it out; a power cut or Windows failing may
//! lose it, as it may lose what the job wrote (#550), or leave it not to be
//! read (told of, where the jobs wrote not known). Not to be opened (held a
//! moment by a virus scanner, the folder not to be made), the file is
//! tried again on a thread of its own: the job does not wait.

use crate::fsutil;
use serde::{Deserialize, Serialize};
use std::fs;
use std::os::windows::fs::{FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::mpsc::Receiver;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{CloseHandle, FILETIME, HANDLE, STILL_ACTIVE};
use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
use windows_sys::Win32::System::Threading::{GetCurrentProcess, GetExitCodeProcess, GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};

/// The names of a job's items kept in its record (with how many it has).
const NAMES_KEPT: usize = 3;

/// How long the file is tried again for while it cannot be opened (held
/// open a moment by a virus scanner, say), off the jobs; and the files of
/// the processes no longer running removed, once told.
const RETRY_FOR: Duration = Duration::from_millis(500);

/// How long to wait before trying again.
const RETRY_EVERY: Duration = Duration::from_millis(20);

/// What a job writing into a folder records.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct Record {
    /// The folder it copies or moves into.
    #[serde(with = "wide")]
    pub dest: PathBuf,
    /// A move: its sources go once copied, and part of one may be left.
    #[serde(default)]
    pub moving: bool,
    /// The names of its first items there (`NAMES_KEPT` at most), and how
    /// many it has.
    #[serde(default)]
    pub names: Vec<String>,
    #[serde(default)]
    pub count: usize,
    /// The folders a move takes its items from (`NAMES_KEPT` at most).
    #[serde(default, with = "wide::many")]
    pub from: Vec<PathBuf>,
}

impl Record {
    /// A job copying (or `moving`) `sources` into `dest`, to `targets`
    /// there.
    pub fn new<'a>(dest: &Path, moving: bool, targets: impl ExactSizeIterator<Item = &'a Path>, sources: impl Iterator<Item = &'a Path>) -> Self {
        let count = targets.len();
        let names = targets.take(NAMES_KEPT).map(|t| t.file_name().unwrap_or_default().to_string_lossy().into_owned()).collect();
        let mut from = Vec::new();
        if moving {
            add_folders(&mut from, sources.filter_map(Path::parent));
        }
        Self { dest: dest.to_path_buf(), moving, names, count, from }
    }
}

/// `folders` added to `to`, each once (however spelt), `NAMES_KEPT` at most.
fn add_folders<P: AsRef<Path>>(to: &mut Vec<PathBuf>, folders: impl IntoIterator<Item = P>) {
    for f in folders {
        if to.len() == NAMES_KEPT {
            return;
        }
        if !to.iter().any(|t| fsutil::same_spelling(t, f.as_ref())) {
            to.push(f.as_ref().to_path_buf());
        }
    }
}

/// A path written as text, or, holding what is not Unicode (a name with
/// half of a pair of UTF-16 units), as its units: `serde_json` would write
/// none of the file otherwise, the other jobs' records with it.
mod wide {
    use serde::{Deserialize, Deserializer, Serialize, Serializer};
    use std::ffi::OsString;
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    use std::path::{Path, PathBuf};

    #[derive(Serialize, Deserialize)]
    #[serde(untagged)]
    enum Written {
        Text(String),
        Units(Vec<u16>),
    }

    fn written(p: &Path) -> Written {
        match p.to_str() {
            Some(s) => Written::Text(s.to_string()),
            None => Written::Units(p.as_os_str().encode_wide().collect()),
        }
    }

    fn read(w: Written) -> PathBuf {
        match w {
            Written::Text(s) => PathBuf::from(s),
            Written::Units(u) => PathBuf::from(OsString::from_wide(&u)),
        }
    }

    pub fn serialize<S: Serializer>(p: &Path, s: S) -> Result<S::Ok, S::Error> {
        written(p).serialize(s)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<PathBuf, D::Error> {
        Written::deserialize(d).map(read)
    }

    pub mod many {
        use super::*;

        pub fn serialize<S: Serializer>(paths: &[PathBuf], s: S) -> Result<S::Ok, S::Error> {
            s.collect_seq(paths.iter().map(|p| written(p)))
        }

        pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<PathBuf>, D::Error> {
            Vec::<Written>::deserialize(d).map(|w| w.into_iter().map(read).collect())
        }
    }
}

/// A process's file: whose, and the records of its jobs under way.
#[derive(Serialize, Deserialize, Default)]
struct Saved {
    pid: u32,
    started: u64,
    jobs: Vec<Record>,
}

/// The records of this process's jobs under way, written to its file at
/// each change (a job starting to write, or ending).
pub struct Store {
    dir: PathBuf,
    pid: u32,
    /// When this process started (see `started`): another of the same id
    /// later is not this one.
    started: u64,
    jobs: Mutex<Jobs>,
    /// How long the file is tried again for (`RETRY_FOR`; a test may have
    /// it tried for as long as it takes, or not again).
    retry_for: Duration,
    /// How many times the file was written, for the tests.
    #[cfg(test)]
    writes: std::sync::atomic::AtomicUsize,
}

/// The records of the jobs under way, and how the file stands.
#[derive(Default)]
struct Jobs {
    /// The next record's number.
    next: u64,
    records: Vec<(u64, Record)>,
    /// The file, held open once opened (see `Store::write`).
    file: Option<fs::File>,
    /// How long what is in the file is: what is written over it is as
    /// long at least.
    written: usize,
    /// The file does not hold them: it could not be written.
    behind: bool,
    /// A thread tries it again (see `Store::try_again`).
    retrying: bool,
}

impl Store {
    /// The records of this process, kept in `dir`.
    pub fn new(dir: PathBuf) -> Option<Self> {
        let started = started(unsafe { GetCurrentProcess() })?;
        Some(Self {
            dir,
            pid: std::process::id(),
            started,
            jobs: Mutex::default(),
            retry_for: RETRY_FOR,
            #[cfg(test)]
            writes: Default::default(),
        })
    }

    /// This process's file.
    fn file(&self) -> PathBuf {
        self.dir.join(format!("{}-{}.json", self.pid, self.started))
    }

    /// Records `record` (written before this returns, if it can be at
    /// once) until what is returned is dropped.
    pub fn add(self: &Arc<Self>, record: Record) -> Recorded {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        let id = jobs.next;
        jobs.next += 1;
        jobs.records.push((id, record));
        self.save(&mut jobs);
        Recorded { store: self.clone(), id }
    }

    fn remove(self: &Arc<Self>, id: u64) {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        jobs.records.retain(|(i, _)| *i != id);
        self.save(&mut jobs);
    }

    /// Writes the records once; failing, a thread tries again (see
    /// `try_again`): the job goes on at once.
    fn save(self: &Arc<Self>, jobs: &mut Jobs) {
        jobs.behind = self.write(jobs).is_err();
        if jobs.behind && !jobs.retrying {
            let store = self.clone();
            jobs.retrying = std::thread::Builder::new().spawn(move || store.try_again()).is_ok();
        }
    }

    /// Writes the records as they are then, again and again until it can,
    /// or `retry_for` is over: they are then only not told of if cut short
    /// (or told of though done).
    fn try_again(&self) {
        let start = Instant::now();
        loop {
            std::thread::sleep(RETRY_EVERY);
            let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
            if jobs.behind {
                jobs.behind = self.write(&mut jobs).is_err();
            }
            if !jobs.behind || start.elapsed() >= self.retry_for {
                jobs.retrying = false;
                return;
            }
        }
    }

    /// Writes the records over the file, from its start, in one write: a
    /// process killed meanwhile leaves what was there, or what is written
    /// (not part of each). Shorter than what was there, they are followed
    /// by spaces up to its end: none of it is left to be read. No job
    /// under way, the file tells so. Opened (made) the first time.
    fn write(&self, jobs: &mut Jobs) -> std::io::Result<()> {
        #[cfg(test)]
        self.writes.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let saved = Saved { pid: self.pid, started: self.started, jobs: jobs.records.iter().map(|(_, r)| r.clone()).collect() };
        let mut text = serde_json::to_vec(&saved).map_err(std::io::Error::other)?;
        let file = match &mut jobs.file {
            Some(f) => f,
            none => {
                jobs.written = 0;
                none.insert(self.open()?)
            }
        };
        if text.len() < jobs.written {
            text.resize(jobs.written, b' ');
        }
        let n = file.seek_write(&text, 0)?;
        jobs.written = jobs.written.max(n);
        if n < text.len() {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    /// The file, made anew (its folder too, the first time): others may
    /// read it (the next FileR, this one ended), not write it or remove it.
    fn open(&self) -> std::io::Result<fs::File> {
        let path = self.file();
        let open = || fs::OpenOptions::new().write(true).create(true).truncate(true).share_mode(FILE_SHARE_READ).open(&path);
        open().or_else(|e| match e.kind() {
            std::io::ErrorKind::NotFound => fs::create_dir_all(&self.dir).and_then(|_| open()),
            _ => Err(e),
        })
    }

    /// FileR ends as it should: the file goes, no job being under way.
    /// Jobs under way are cut short (FileR closed "now", #560): it stays,
    /// to be told of. Ended otherwise, the file stays: the next FileR takes
    /// it away, telling nothing if it holds no job.
    pub fn end(&self) {
        let mut jobs = self.jobs.lock().unwrap_or_else(PoisonError::into_inner);
        // Closed first: it is not to be removed while open.
        if jobs.records.is_empty() && jobs.file.take().is_some() {
            let _ = fs::remove_file(self.file());
        }
    }

    /// How many times the file was written.
    #[cfg(test)]
    pub fn writes(&self) -> usize {
        self.writes.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// This process's file.
    #[cfg(test)]
    pub fn path(&self) -> PathBuf {
        self.file()
    }

    /// The records in the file now.
    #[cfg(test)]
    pub fn on_disk(&self) -> Option<Vec<Record>> {
        let text = fs::read_to_string(self.file()).ok()?;
        Some(serde_json::from_str::<Saved>(&text).ok()?.jobs)
    }
}

/// A job's record, taken away when dropped: however the job ends (a panic
/// too). Dropped before the job is told done (see `ops::Done`): FileR,
/// closing once its jobs are done, would end with the record left (but
/// for a file not to be opened at once, see `Store::save`).
pub struct Recorded {
    store: Arc<Store>,
    id: u64,
}

impl Drop for Recorded {
    fn drop(&mut self) {
        self.store.remove(self.id);
    }
}

/// `op`, tried again for a while if it fails but for a file not there (see
/// `RETRY_FOR`): records not taken away would be told again. Not on a
/// job's thread.
fn retried(op: impl Fn() -> std::io::Result<()>) -> std::io::Result<()> {
    let start = Instant::now();
    loop {
        match op() {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound && start.elapsed() < RETRY_FOR => std::thread::sleep(RETRY_EVERY),
            done => return done,
        }
    }
}

/// The folder of the records: `jobs` in the config folder.
fn dir() -> Option<PathBuf> {
    crate::settings::config_dir().map(|d| d.join("jobs"))
}

#[cfg(not(test))]
static STORE: OnceLock<Option<Arc<Store>>> = OnceLock::new();

/// Where the jobs of this process record what they write into. The first
/// time, the file is set to go as FileR ends as it should (returning from
/// `main`, see `Store::end`).
#[cfg(not(test))]
pub fn store() -> Option<Arc<Store>> {
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_exit() {
        if let Some(Some(store)) = STORE.get() {
            store.end();
        }
    }
    STORE
        .get_or_init(|| {
            let store = dir().and_then(Store::new).map(Arc::new);
            if store.is_some() {
                unsafe { atexit(at_exit) };
            }
            store
        })
        .clone()
}

// The store of the jobs a test starts on its thread, if it asks for one:
// those of the other tests record nothing.
#[cfg(test)]
thread_local! {
    static TEST_STORE: std::cell::RefCell<Option<Arc<Store>>> = const { std::cell::RefCell::new(None) };
}

#[cfg(test)]
pub fn store() -> Option<Arc<Store>> {
    TEST_STORE.with(|s| s.borrow().clone())
}

/// The jobs this test starts on its thread record in `store` (`None`: in
/// none).
#[cfg(test)]
pub fn record_here(store: Option<Arc<Store>>) {
    TEST_STORE.with(|s| *s.borrow_mut() = store);
}

/// When the process of `handle` started (its creation time, a FILETIME).
pub(crate) fn started(handle: HANDLE) -> Option<u64> {
    let zero = FILETIME { dwLowDateTime: 0, dwHighDateTime: 0 };
    let (mut created, mut exited, mut kernel, mut user) = (zero, zero, zero, zero);
    let ok = unsafe { GetProcessTimes(handle, &mut created, &mut exited, &mut kernel, &mut user) } != 0;
    ok.then(|| (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime))
}

/// Whether process `pid`, started at `started`, still runs. Not to be
/// opened, it is not a FileR of this user (one is, elevated too), its id
/// taken by another process since; so is one started at another time.
pub fn running(pid: u32, started: u64) -> bool {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let mut code = 0u32;
        // Ended, it stays while another holds it open.
        let active = GetExitCodeProcess(h, &mut code) != 0 && code == STILL_ACTIVE as u32;
        let same = self::started(h) == Some(started);
        CloseHandle(h);
        active && same
    }
}

/// A folder copies or moves were writing into as their process ended.
#[derive(Clone, Debug)]
pub struct Place {
    pub dest: PathBuf,
    pub moving: bool,
    /// The names of the first items (`NAMES_KEPT` at most), and how many.
    pub names: Vec<String>,
    pub count: usize,
    /// The folders moved from (`NAMES_KEPT` at most).
    pub from: Vec<PathBuf>,
    /// Whether the folder is there, once looked at (see `look_in`).
    pub there: Arc<OnceLock<bool>>,
}

/// What the jobs of FileRs no longer running left recorded: the places (one
/// for each folder, copied or moved into), how many processes left records
/// that do not read (`unknown`: what they wrote into is not known), and the
/// files they were read from, to remove once told.
#[derive(Default, Debug)]
pub struct Found {
    pub places: Vec<Place>,
    pub unknown: usize,
    files: Vec<PathBuf>,
}

impl Found {
    fn add(&mut self, r: Record) {
        match self.places.iter_mut().find(|p| p.moving == r.moving && fsutil::same_spelling(&p.dest, &r.dest)) {
            Some(p) => {
                for name in r.names {
                    if p.names.len() < NAMES_KEPT && !p.names.contains(&name) {
                        p.names.push(name);
                    }
                }
                p.count += r.count;
                add_folders(&mut p.from, r.from);
            }
            None => self.places.push(Place { dest: r.dest, moving: r.moving, names: r.names, count: r.count, from: r.from, there: Arc::default() }),
        }
    }

    /// Nothing to tell.
    pub fn is_empty(&self) -> bool {
        self.places.is_empty() && self.unknown == 0
    }

    /// Told: the records go (off the UI thread), not to be told again.
    pub fn forget(self) {
        if !self.files.is_empty() {
            std::thread::spawn(move || {
                for f in &self.files {
                    let _ = retried(|| fs::remove_file(f));
                }
            });
        }
    }
}

/// What a file of records holds (as `settings` tells its files apart).
enum Disk {
    /// Gone meanwhile (told by another FileR).
    Missing,
    Read(Vec<Record>),
    /// Not records: written wrong, or lost in part (a power cut).
    Broken,
    /// There, but not to be read now (held open by another program...).
    Unreadable,
}

fn read(path: &Path) -> Disk {
    match fs::read(path) {
        Ok(bytes) => serde_json::from_slice::<Saved>(&bytes).map_or(Disk::Broken, |s| Disk::Read(s.jobs)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Disk::Missing,
        Err(_) => Disk::Unreadable,
    }
}

/// What the processes no longer running (`running` tells which do) left
/// recorded in `dir` (see `Found`). A file not reading (cut short as it
/// was made, or lost in part by a power cut) may have held jobs: its
/// process is told of as having written where it is not known, the file
/// not taken away untold. One not to be read now is left for the next
/// start.
pub fn find_in(dir: &Path, running: impl Fn(u32, u64) -> bool) -> Found {
    let mut found = Found::default();
    let Ok(entries) = fs::read_dir(dir) else { return found };
    let mut files: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    files.sort();
    for path in files {
        let name = path.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let whose = name.strip_suffix(".json").and_then(|stem| stem.split_once('-')).and_then(|(pid, started)| Some((pid.parse::<u32>().ok()?, started.parse::<u64>().ok()?)));
        let Some((pid, started)) = whose else { continue };
        if running(pid, started) {
            continue;
        }
        match read(&path) {
            Disk::Missing | Disk::Unreadable => continue,
            Disk::Broken => found.unknown += 1,
            Disk::Read(jobs) => jobs.into_iter().for_each(|r| found.add(r)),
        }
        found.files.push(path);
    }
    found
}

/// Looks for what FileRs no longer running left recorded (see `find_in`),
/// off the UI thread: given once found (nothing if there is none, the
/// files read removed). Each place is then looked at on a thread of its
/// own, with the end of the process held off meanwhile
/// (`platform::path_ask`, #548): a drive that does not answer holds up
/// only its own, shown as it is until then. The main window is drawn again
/// for each.
pub fn look(ctx: &egui::Context) -> Receiver<Found> {
    look_in(dir(), running, ctx)
}

/// `look`, in `dir` (none: nothing found), `running` telling the processes
/// running.
pub fn look_in(dir: Option<PathBuf>, running: impl Fn(u32, u64) -> bool + Send + 'static, ctx: &egui::Context) -> Receiver<Found> {
    let (tx, rx) = std::sync::mpsc::channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let Some(dir) = dir else { return };
        let found = find_in(&dir, running);
        if found.is_empty() {
            found.forget();
            return;
        }
        let places = found.places.clone();
        if tx.send(found).is_err() {
            return;
        }
        ctx.request_repaint_of(egui::ViewportId::ROOT);
        for place in places {
            let ctx = ctx.clone();
            std::thread::spawn(move || {
                if let Ok(there) = fsutil::asked(&place.dest, || Ok(fsutil::exact(&place.dest).is_dir())) {
                    let _ = place.there.set(there);
                    ctx.request_repaint_of(egui::ViewportId::ROOT);
                }
            });
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A folder of a test, removed when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("filer_unfinished_{name}_{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn record(dest: &str, moving: bool, names: &[&str], count: usize) -> Record {
        Record { dest: PathBuf::from(dest), moving, names: names.iter().map(|n| n.to_string()).collect(), count, from: Vec::new() }
    }

    fn moved(dest: &str, names: &[&str], count: usize, from: &[&str]) -> Record {
        Record { from: from.iter().map(PathBuf::from).collect(), ..record(dest, true, names, count) }
    }

    fn save(dir: &Path, name: &str, jobs: Vec<Record>) {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(name), serde_json::to_string(&Saved { pid: 1, started: 2, jobs }).unwrap()).unwrap();
    }

    /// The names of the files in `dir`, sorted.
    fn left(dir: &Path) -> Vec<String> {
        let mut l: Vec<String> = fs::read_dir(dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        l.sort();
        l
    }

    /// `path` held open by another (a virus scanner, say), not to be read.
    fn held_open(path: &Path) -> fs::File {
        fs::OpenOptions::new().read(true).share_mode(0).open(path).unwrap()
    }

    /// This process runs, started when it did; started at another time, it
    /// is another (its id taken again), not running. A process ended is not
    /// running, while it is held open (as a `Child` holds it) too.
    #[test]
    fn a_process_runs_only_as_started_then() {
        use std::os::windows::io::AsRawHandle;
        use std::os::windows::process::CommandExt;
        let me = std::process::id();
        let started = super::started(unsafe { GetCurrentProcess() }).unwrap();
        assert!(running(me, started));
        assert!(!running(me, started + 1), "another started under the same id");
        let mut child = std::process::Command::new("cmd").args(["/c", "exit 0"]).creation_flags(0x0800_0000).spawn().unwrap();
        let (pid, child_started) = (child.id(), super::started(child.as_raw_handle() as HANDLE).unwrap());
        assert!(child.wait().unwrap().success());
        assert!(!running(pid, child_started), "ended, though held open");
        drop(child);
        assert!(!running(pid, child_started), "ended, and let go of");
    }

    /// A job's record is in the file while it runs, written over what was
    /// there (what is left of that, padded, is not read); no job under way,
    /// the file tells so. It goes as FileR ends as it should, but for jobs
    /// under way (cut short then). Each process has a file of its own, by
    /// its id and when it started, read by others while held open.
    #[test]
    fn the_records_are_on_disk_while_the_jobs_run() {
        let dir = Dir::new("store");
        let store = Arc::new(Store::new(dir.0.clone()).unwrap());
        let file = store.path();
        assert_eq!(file.file_name().unwrap().to_string_lossy(), format!("{}-{}.json", std::process::id(), store.started));
        let a = store.add(record(r"C:\a", false, &["x"], 1));
        assert_eq!(store.on_disk(), Some(vec![record(r"C:\a", false, &["x"], 1)]));
        let b = store.add(record(r"C:\b", true, &["y", "z"], 2));
        assert_eq!(store.on_disk().map(|r| r.len()), Some(2));
        let long = fs::metadata(&file).unwrap().len();
        drop(a);
        assert_eq!(store.on_disk(), Some(vec![record(r"C:\b", true, &["y", "z"], 2)]));
        assert_eq!(fs::metadata(&file).unwrap().len(), long, "written over, padded");
        drop(b);
        assert_eq!(store.on_disk(), Some(Vec::new()), "no job under way");
        assert_eq!(store.writes(), 4, "written once as each job starts, once as it ends");
        let c = store.add(record(r"C:\c", false, &["w"], 1));
        store.end();
        assert_eq!(store.on_disk(), Some(vec![record(r"C:\c", false, &["w"], 1)]), "ending with a job under way: it stays");
        drop(c);
        store.end();
        assert!(!file.exists(), "ending with none: it goes");
        assert_eq!(fs::read_dir(&dir.0).unwrap().count(), 0, "nothing is left beside it");
    }

    /// Whether `done` comes true within 5 s.
    fn soon(done: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !done() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        done()
    }

    /// The file not to be opened at once (held by another, as a virus
    /// scanner may hold it), the job does not wait for it: it goes on, a
    /// thread trying again until it can be (here for as long as it takes,
    /// however long the test is held up before letting the file go). Once
    /// open, the file is not to be held by another alone, or written by
    /// another. Not to be written at all (the folder not to be made), the
    /// thread gives up, the jobs going on, recording nothing.
    #[test]
    fn a_record_not_to_be_written_at_once_does_not_hold_the_job() {
        let dir = Dir::new("held");
        let store = Arc::new(Store { retry_for: Duration::MAX, ..Store::new(dir.0.clone()).unwrap() });
        let behind = || store.jobs.lock().unwrap().behind;
        let (x, y) = (record(r"C:\a", false, &["x"], 1), record(r"C:\b", false, &["y"], 1));
        fs::create_dir_all(&dir.0).unwrap();
        fs::write(store.path(), "").unwrap();
        let held = held_open(&store.path());
        let a = store.add(x.clone());
        assert!(behind(), "not written, and not waited for");
        drop(held);
        assert!(soon(|| store.on_disk() == Some(vec![x.clone()])), "written once it can be");
        assert!(soon(|| !store.jobs.lock().unwrap().retrying));
        assert!(!behind());

        // Open, it is this process's.
        assert!(fs::OpenOptions::new().read(true).share_mode(0).open(store.path()).is_err(), "not held by another alone");
        assert!(fs::OpenOptions::new().write(true).open(store.path()).is_err(), "not written by another");
        let b = store.add(y.clone());
        assert!(!behind());
        assert_eq!(store.on_disk(), Some(vec![x.clone(), y]));
        drop(a);
        drop(b);

        // Its folder not to be made (a file in the way): given up at the
        // first try again.
        fs::write(dir.0.join("file"), "").unwrap();
        let store = Arc::new(Store { retry_for: Duration::ZERO, ..Store::new(dir.0.join("file").join("jobs")).unwrap() });
        let a = store.add(x);
        assert!(store.jobs.lock().unwrap().behind);
        drop(a);
        assert_eq!(store.on_disk(), None);
        assert!(soon(|| !store.jobs.lock().unwrap().retrying), "given up");
    }

    /// A folder whose name is not Unicode (half of a pair of UTF-16 units)
    /// is recorded whole, and does not keep the other jobs' records from
    /// the file; its items' names are shown as they can be.
    #[test]
    fn a_folder_named_out_of_unicode_is_recorded_whole() {
        use std::os::windows::ffi::OsStringExt;
        let dir = Dir::new("wide");
        let store = Arc::new(Store::new(dir.0.clone()).unwrap());
        let odd = |at: &str| PathBuf::from(std::ffi::OsString::from_wide(&at.encode_utf16().chain([0xD800, u16::from(b'x')]).collect::<Vec<_>>()));
        let (dest, item) = (odd(r"C:\a"), odd(r"C:\b\c"));
        let r = Record::new(&dest, true, [item.as_path()].into_iter(), [item.as_path()].into_iter());
        assert_eq!((r.names.clone(), r.from.clone()), (vec!["c\u{FFFD}x".to_string()], vec![PathBuf::from(r"C:\b")]), "shown as can be, moved from");
        let x = record(r"C:\plain", false, &["p"], 1);
        let (_a, _b) = (store.add(x.clone()), store.add(r.clone()));
        assert_eq!(store.on_disk(), Some(vec![x, r]), "written, whole");
        let found = find_in(&dir.0, |_, _| false);
        assert_eq!(found.places[1].dest, dest);
        assert_eq!(found.places[1].from, [PathBuf::from(r"C:\b")]);
    }

    /// Only the records of processes no longer running are found, those to
    /// one folder (copied, or moved, into) as one place, with the folders
    /// moved from. Those of a process running are left as they are, and
    /// what is not a record.
    #[test]
    fn the_records_of_processes_no_longer_running_are_found() {
        let dir = Dir::new("find");
        save(&dir.0, "10-100.json", vec![record(r"D:\Backup", false, &["a", "b", "c"], 5), moved(r"E:\Moved", &["m"], 1, &[r"F:\Src"])]);
        save(&dir.0, "20-200.json", vec![record(r"d:\backup", false, &["c", "d", "e"], 3), moved(r"e:\moved", &["o"], 2, &[r"f:\src", r"G:\Other"]), moved(r"D:\Backup", &["n"], 1, &[r"H:\"])]);
        save(&dir.0, "30-300.json", vec![record(r"F:\Running", false, &["r"], 1)]);
        fs::write(dir.0.join("notes.txt"), "kept").unwrap();
        fs::write(dir.0.join("60.json"), "kept").unwrap();
        let found = find_in(&dir.0, |pid, started| (pid, started) == (30, 300));
        let places: Vec<(String, bool, Vec<String>, usize, Vec<PathBuf>)> = found.places.iter().map(|p| (p.dest.display().to_string(), p.moving, p.names.clone(), p.count, p.from.clone())).collect();
        let names = |n: &[&str]| n.iter().map(|n| n.to_string()).collect::<Vec<_>>();
        let paths = |n: &[&str]| n.iter().map(PathBuf::from).collect::<Vec<_>>();
        assert_eq!(
            places,
            [
                (r"D:\Backup".to_string(), false, names(&["a", "b", "c"]), 8, vec![]),
                (r"E:\Moved".to_string(), true, names(&["m", "o"]), 3, paths(&[r"F:\Src", r"G:\Other"])),
                (r"D:\Backup".to_string(), true, names(&["n"]), 1, paths(&[r"H:\"])),
            ]
        );
        assert_eq!(found.unknown, 0);
        assert!(found.places.iter().all(|p| p.there.get().is_none()), "not looked at yet");
        let files: Vec<String> = found.files.iter().map(|f| f.file_name().unwrap().to_string_lossy().into_owned()).collect();
        assert_eq!(files, ["10-100.json", "20-200.json"]);
        // Told: those files go, the others stay.
        found.forget();
        assert!(soon(|| left(&dir.0).len() == 3));
        assert_eq!(left(&dir.0), ["30-300.json", "60.json", "notes.txt"]);
        assert!(find_in(&dir.0.join("none"), |_, _| false).is_empty(), "no folder: nothing");
    }

    /// A file not reading (written wrong, or lost in part) may have held
    /// jobs: its process is told of, where it wrote not known, the file
    /// going only once told. Followed by spaces (written over what was
    /// longer), one reads as it is. One not to be read now (held by
    /// another) is left for the next start.
    #[test]
    fn records_not_read_are_told_as_unknown_or_left_for_later() {
        let dir = Dir::new("unread");
        let (a, b, c, e) = (record(r"C:\a", false, &["x"], 1), record(r"C:\b", false, &["y"], 1), record(r"C:\c", false, &["z"], 1), record(r"C:\e", false, &["v"], 1));
        save(&dir.0, "10-100.json", vec![a.clone(), b.clone()]);
        fs::write(dir.0.join("20-200.json"), "").unwrap();
        fs::write(dir.0.join("30-300.json"), "{ half").unwrap();
        fs::write(dir.0.join("40-400.json"), "\0\0\0\0").unwrap();
        save(&dir.0, "50-500.json", vec![e.clone()]);
        let padded = serde_json::to_string(&Saved { pid: 60, started: 600, jobs: vec![c.clone()] }).unwrap() + &" ".repeat(100);
        fs::write(dir.0.join("60-600.json"), padded).unwrap();
        let hold = held_open(&dir.0.join("50-500.json"));
        let found = find_in(&dir.0, |_, _| false);
        let told: Vec<(PathBuf, usize)> = found.places.iter().map(|p| (p.dest.clone(), p.count)).collect();
        assert_eq!(told, [(a.dest, 1), (b.dest, 1), (c.dest, 1)]);
        assert_eq!(found.unknown, 3, "20-200, 30-300 and 40-400 do not read");
        assert!(!found.is_empty());
        found.forget();
        assert!(soon(|| left(&dir.0).len() == 1), "the files read go once told, broken too");
        assert_eq!(left(&dir.0), ["50-500.json"], "not read now: left");
        drop(hold);
        let found = find_in(&dir.0, |_, _| false);
        assert_eq!(found.places.iter().map(|p| p.dest.clone()).collect::<Vec<_>>(), [e.dest], "read the next time");
        assert_eq!(found.unknown, 0);
    }

    /// Looking runs on a thread of its own, what it finds given at once:
    /// each folder is then looked at on a thread of its own too, the end of
    /// the process held off meanwhile (counted among the asks of its drive,
    /// #548), shown as it is until then. The records stay until told.
    #[test]
    fn the_places_are_looked_for_off_the_ui_thread_and_at_as_asks() {
        let dir = Dir::new("look");
        let (records, kept, gone) = (dir.0.join("records"), dir.0.join("kept"), dir.0.join("gone"));
        fs::create_dir_all(&kept).unwrap();
        let file = records.join("10-100.json");
        save(&records, "10-100.json", vec![record(&kept.display().to_string(), false, &["x"], 1), record(&gone.display().to_string(), false, &["y"], 1)]);
        let asked_on = Arc::new(Mutex::new(None));
        let on = asked_on.clone();
        crate::platform::hold_asks(&kept);
        let rx = look_in(
            Some(records.clone()),
            move |_, _| {
                *on.lock().unwrap() = Some(std::thread::current().id());
                false
            },
            &egui::Context::default(),
        );
        let found = rx.recv_timeout(Duration::from_secs(5));
        let held = soon(|| crate::platform::asks_held(&kept) == 1);
        let looked_at = found.as_ref().ok().map(|f| f.places[0].there.get().copied());
        crate::platform::release_asks(&kept);
        let found = found.expect("found, with the folder still being looked at");
        assert!(held, "looked at as an ask of its drive, held off the end of the process");
        assert_eq!(looked_at, Some(None), "shown as it is until looked at");
        assert_ne!(*asked_on.lock().unwrap(), Some(std::thread::current().id()), "looked for on a thread of its own");
        assert!(soon(|| found.places[0].there.get() == Some(&true)), "there");
        assert!(soon(|| found.places[1].there.get() == Some(&false)), "gone");
        assert!(file.exists(), "kept until told");
        found.forget();
        assert!(soon(|| !file.exists()));
    }

    /// A folder whose name ends in a dot is looked at itself (#592): there
    /// alone, it is there; gone, it is gone though `d` is there.
    #[test]
    fn a_place_named_with_a_dot_at_its_end_is_looked_at_itself() {
        let dir = Dir::new("look_dot");
        let records = dir.0.join("records");
        let (alone, gone) = (dir.0.join("alone."), dir.0.join("d."));
        fs::create_dir_all(crate::fsutil::verbatim(&alone)).unwrap();
        fs::create_dir_all(dir.0.join("d")).unwrap();
        save(&records, "10-100.json", vec![record(&alone.display().to_string(), false, &["x"], 1), record(&gone.display().to_string(), false, &["y"], 1)]);
        let found = look_in(Some(records), |_, _| false, &egui::Context::default()).recv_timeout(Duration::from_secs(5)).expect("found");
        assert!(soon(|| found.places[0].there.get() == Some(&true)), "alone. is there");
        assert!(soon(|| found.places[1].there.get() == Some(&false)), "d. is gone");
        found.forget();
        fs::remove_dir(crate::fsutil::verbatim(&alone)).unwrap();
    }

    /// Nothing to tell (FileR ended with no job under way, not as it
    /// should), what is left goes without a word; what is not to be read
    /// now stays for the next start. No folder: nothing found.
    #[test]
    fn nothing_to_tell_takes_away_what_is_left_untold() {
        let dir = Dir::new("untold");
        save(&dir.0, "10-100.json", Vec::new());
        save(&dir.0, "20-200.json", vec![record(r"C:\a", false, &["x"], 1)]);
        let hold = held_open(&dir.0.join("20-200.json"));
        let rx = look_in(Some(dir.0.clone()), |_, _| false, &egui::Context::default());
        assert!(matches!(rx.recv_timeout(Duration::from_secs(5)), Err(std::sync::mpsc::RecvTimeoutError::Disconnected)), "nothing told");
        assert!(soon(|| left(&dir.0) == ["20-200.json"]), "what is left goes, but what was not read");
        drop(hold);
        let rx = look_in(None, |_, _| false, &egui::Context::default());
        assert!(rx.recv_timeout(Duration::from_secs(5)).is_err());
    }
}
