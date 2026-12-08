//! Looks for a newer release on GitHub and puts it in place of the running
//! executable.
//!
//! The release is read without signing in first. While the repository is
//! private that is refused, and the token of the GitHub CLI (`gh auth
//! token`, or GH_TOKEN / GITHUB_TOKEN) is used instead; no token is built
//! into the executable.

use crate::i18n::{tr, trf};
use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, Receiver, TryRecvError};
use std::time::Duration;

const REPO: &str = "devknit/FileR";
/// The executable and its SHA-256 (`<hex>  FileR.exe`) attached to a release.
pub const ASSET: &str = "FileR.exe";
pub const CHECKSUM: &str = "FileR.exe.sha256";

/// A release newer than the running version.
#[derive(Clone)]
pub struct Release {
    /// "0.3.0" (the tag without the leading "v").
    pub version: String,
    /// The release's page on GitHub.
    pub page: String,
    exe: String,
    checksum: String,
    token: Option<String>,
}

pub enum Checked {
    Newer(Release),
    Latest,
    /// Nothing has been released yet.
    NoRelease,
}

pub enum Error {
    /// The repository could not be read (private, and no GitHub CLI token).
    NoAccess,
    /// The release lacks the executable or its checksum.
    NoAsset,
    /// The executable's folder cannot be written: the release page instead.
    ReadOnly(String),
    /// The download does not match its checksum.
    Mismatch,
    Failed(String),
}

/// What the background work reports to the app.
pub enum Msg {
    Checked(Result<Checked, Error>),
    Installed(Result<PathBuf, Error>),
}

/// A message for the app to show: its text, and whether it tells of an
/// error.
pub type Note = (String, bool);

/// The update check or download running in the background, and what came
/// of it: a release to offer, or the new executable to restart with.
#[derive(Default)]
pub struct Updater {
    rx: Option<Receiver<Msg>>,
    /// The running check was asked for (its outcome is always told).
    manual: bool,
    /// A newer release offered in a dialog.
    pub offer: Option<Release>,
    /// The new executable is in place: FileR restarts once no job runs.
    restart: Option<PathBuf>,
    /// The UI, to be drawn once the shell's work lets go of the process,
    /// the restart waiting for it; given as the download starts.
    ctx: Option<egui::Context>,
    /// A thread waits for the shell's work, to have the UI drawn then.
    waking: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// That wait gave up on the work (it showed nothing for a while, see
    /// `shell::wait_for_the_shell`): the restart goes ahead, once, unless a
    /// job ran meanwhile. A wait that saw the work let go leaves nothing:
    /// work holding the process after it was begun since (a second zip),
    /// waited for in turn.
    given_up: std::sync::Arc<std::sync::atomic::AtomicBool>,
}

impl Updater {
    /// Looks for a newer release in the background. A check asked for tells
    /// its outcome; the one at startup speaks only of a newer release.
    pub fn check(&mut self, ctx: &egui::Context, manual: bool) -> Option<Note> {
        if self.rx.is_some() || self.restart.is_some() {
            return manual.then(|| (tr("update.busy"), false));
        }
        self.manual = manual;
        self.rx = Some(in_background(ctx, || Msg::Checked(check())));
        manual.then(|| (tr("update.checking"), false))
    }

    /// Downloads `rel` and puts it in place, in the background.
    pub fn start(&mut self, ctx: &egui::Context, rel: Release) -> Option<Note> {
        if self.rx.is_some() {
            return None;
        }
        let note = (trf("update.downloading", &[("version", &rel.version)]), false);
        self.ctx = Some(ctx.clone());
        self.rx = Some(in_background(ctx, move || Msg::Installed(install(&rel))));
        Some(note)
    }

    /// The new executable to restart with, once it is in place, no job runs
    /// (`idle`), and the shell's work was waited for if it holds the
    /// process, as when FileR ends (`shell::wait_for_the_shell`: a zip
    /// being written, Properties closed): the restart ends it at once,
    /// which would leave a zip written for a command of a context menu cut
    /// short (#560).
    pub fn restart_due(&mut self, idle: bool) -> Option<PathBuf> {
        self.restart_due_with(idle, crate::shell::process_held(), crate::shell::wait_for_the_shell)
    }

    /// `restart_due`, the shell's work holding the process or not
    /// (`shell`): if it does, it is waited for (`wait`, whether it let go),
    /// and the UI drawn again then; still held, it is waited for again, as
    /// it was begun since (see `given_up`).
    fn restart_due_with(&mut self, idle: bool, shell: bool, wait: impl FnOnce() -> bool + Send + 'static) -> Option<PathBuf> {
        use std::sync::atomic::Ordering;
        if !idle {
            // The work a job begun meanwhile leaves (a zip begun with it) is
            // waited for anew.
            self.given_up.store(false, Ordering::SeqCst);
            return None;
        }
        self.restart.as_ref()?;
        let given_up = self.given_up.swap(false, Ordering::SeqCst);
        if shell && !given_up {
            self.wait_for_the_shell(wait);
            return None;
        }
        self.restart.take()
    }

    /// Waits for the shell's work on a thread of its own (`wait`), once at
    /// a time, the UI drawn once it is done.
    fn wait_for_the_shell(&self, wait: impl FnOnce() -> bool + Send + 'static) {
        use std::sync::atomic::Ordering;
        let Some(ctx) = self.ctx.clone() else { return };
        if self.waking.swap(true, Ordering::SeqCst) {
            return;
        }
        let (waking, given_up) = (self.waking.clone(), self.given_up.clone());
        std::thread::spawn(move || {
            if !wait() {
                given_up.store(true, Ordering::SeqCst);
            }
            waking.store(false, Ordering::SeqCst);
            ctx.request_repaint();
        });
    }

    /// Takes in what the background work reported, if it has; `idle`: no
    /// job runs.
    pub fn poll(&mut self, idle: bool) -> Option<Note> {
        let rx = self.rx.as_ref()?;
        let msg = match rx.try_recv() {
            Ok(m) => m,
            Err(TryRecvError::Empty) => return None,
            Err(TryRecvError::Disconnected) => Msg::Checked(Err(Error::Failed(String::new()))),
        };
        self.rx = None;
        let manual = self.manual;
        let error = |e: Error| match e {
            Error::NoAccess => tr("update.no_access"),
            Error::NoAsset => tr("update.no_asset"),
            Error::Mismatch => tr("update.mismatch"),
            Error::ReadOnly(_) => tr("update.read_only"),
            Error::Failed(s) => trf("update.failed", &[("error", &s)]),
        };
        match msg {
            Msg::Checked(Ok(Checked::Newer(rel))) => {
                self.offer = Some(rel);
                None
            }
            Msg::Checked(Ok(Checked::Latest)) if manual => Some((trf("update.latest", &[("version", &current())]), false)),
            Msg::Checked(Ok(Checked::NoRelease)) if manual => Some((tr("update.no_release"), false)),
            Msg::Checked(Err(e)) if manual => Some((error(e), true)),
            Msg::Checked(_) => None,
            Msg::Installed(Ok(exe)) => {
                self.restart = Some(exe);
                waiting_for(idle, crate::shell::process_held())
            }
            Msg::Installed(Err(Error::ReadOnly(page))) => {
                open_page(&page);
                Some((tr("update.read_only"), true))
            }
            Msg::Installed(Err(e)) => Some((error(e), true)),
        }
    }
}

/// What the new executable in place waits for, told: the jobs (unless
/// `idle`), or else the shell's work if it holds the process (`shell`, a
/// zip being written for a command of a context menu), nothing told if it
/// restarts at once.
fn waiting_for(idle: bool, shell: bool) -> Option<Note> {
    match (idle, shell) {
        (false, _) => Some((tr("update.after_jobs"), false)),
        (true, true) => Some((tr("update.after_shell"), false)),
        (true, false) => None,
    }
}

fn in_background(ctx: &egui::Context, work: impl FnOnce() -> Msg + Send + 'static) -> Receiver<Msg> {
    let (tx, rx) = channel();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let _ = tx.send(work());
        ctx.request_repaint();
    });
    rx
}

pub fn current() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

/// "v1.2.3" / "1.2" / "1.2.3-beta" as numbers (a suffix is ignored).
pub fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let s = s.trim().trim_start_matches(['v', 'V']);
    let core = s.split(['-', '+']).next()?;
    let mut parts = core.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    let patch = parts.next().map_or(Some(0), |p| p.parse().ok())?;
    if parts.next().is_some() {
        return None;
    }
    Some((major, minor, patch))
}

pub fn is_newer(tag: &str, current: &str) -> bool {
    matches!((parse_version(tag), parse_version(current)), (Some(a), Some(b)) if a > b)
}

/// The hash in a checksum file (`<hex>  FileR.exe` or just `<hex>`).
pub fn parse_checksum(text: &str) -> Option<String> {
    let hex = text.split_whitespace().next()?.to_ascii_lowercase();
    (hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit())).then_some(hex)
}

#[derive(serde::Deserialize)]
struct ApiRelease {
    tag_name: String,
    html_url: String,
    #[serde(default)]
    assets: Vec<ApiAsset>,
}

#[derive(serde::Deserialize)]
struct ApiAsset {
    name: String,
    /// The API address of the asset (downloads with `Accept:
    /// application/octet-stream`, signed in or not).
    url: String,
}

fn agent() -> ureq::Agent {
    ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(10))
        .timeout_read(Duration::from_secs(60))
        .user_agent(concat!("FileR/", env!("CARGO_PKG_VERSION")))
        .build()
}

fn get(agent: &ureq::Agent, url: &str, accept: &str, token: Option<&str>) -> Result<ureq::Response, ureq::Error> {
    let mut req = agent.get(url).set("Accept", accept).set("X-GitHub-Api-Version", "2022-11-28");
    if let Some(t) = token {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    req.call()
}

fn failed(e: impl std::fmt::Display) -> Error {
    Error::Failed(e.to_string())
}

/// A GitHub token from the environment or the GitHub CLI.
fn github_token() -> Option<String> {
    for key in ["GH_TOKEN", "GITHUB_TOKEN"] {
        if let Ok(t) = std::env::var(key) {
            if !t.trim().is_empty() {
                return Some(t.trim().to_string());
            }
        }
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("gh")
        .args(["auth", "token", "--hostname", "github.com"])
        .stdin(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let t = String::from_utf8(out.stdout).ok()?.trim().to_string();
    (!t.is_empty()).then_some(t)
}

/// Asks GitHub for the latest release.
pub fn check() -> Result<Checked, Error> {
    let agent = agent();
    let url = format!("https://api.github.com/repos/{REPO}/releases/latest");
    let json = "application/vnd.github+json";
    let (resp, token) = match get(&agent, &url, json, None) {
        Ok(r) => (r, None),
        // Private, or nothing released yet: try again signed in.
        Err(ureq::Error::Status(404, _)) => {
            let Some(token) = github_token() else { return Err(Error::NoAccess) };
            match get(&agent, &url, json, Some(&token)) {
                Ok(r) => (r, Some(token)),
                Err(ureq::Error::Status(404, _)) => return Ok(Checked::NoRelease),
                Err(ureq::Error::Status(401 | 403, _)) => return Err(Error::NoAccess),
                Err(e) => return Err(failed(e)),
            }
        }
        Err(e) => return Err(failed(e)),
    };
    let text = resp.into_string().map_err(failed)?;
    let rel: ApiRelease = serde_json::from_str(&text).map_err(failed)?;
    if !is_newer(&rel.tag_name, current()) {
        return Ok(Checked::Latest);
    }
    let asset = |name: &str| rel.assets.iter().find(|a| a.name.eq_ignore_ascii_case(name)).map(|a| a.url.clone());
    let (Some(exe), Some(checksum)) = (asset(ASSET), asset(CHECKSUM)) else { return Err(Error::NoAsset) };
    Ok(Checked::Newer(Release {
        version: rel.tag_name.trim_start_matches(['v', 'V']).to_string(),
        page: rel.html_url,
        exe,
        checksum,
        token,
    }))
}

fn with_suffix(p: &Path, suffix: &str) -> PathBuf {
    let mut s = p.as_os_str().to_owned();
    s.push(suffix);
    PathBuf::from(s)
}

/// Downloads the release next to the running executable, checks it and puts
/// it in the executable's place. Returns the executable to start.
pub fn install(rel: &Release) -> Result<PathBuf, Error> {
    let exe = std::env::current_exe().map_err(failed)?;
    let new = with_suffix(&exe, ".new");
    let mut file = match std::fs::File::create(&new) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::PermissionDenied => return Err(Error::ReadOnly(rel.page.clone())),
        Err(e) => return Err(failed(e)),
    };
    // On the disk before it takes the executable's place: a power cut must
    // not leave a broken FileR.exe in its stead (`flush` does nothing for a
    // file).
    let result = download(rel, &mut file).and_then(|()| file.sync_all().map_err(failed));
    drop(file);
    put_in_place(&exe, &new, result, swap)
}

/// Puts `new`, downloaded and checked (`downloaded`), in place of `exe`
/// with `swap`. Not downloaded, it is removed; not put in place, too,
/// unless the executable is not there any more (the swap failed and could
/// not undo its first step): it is then left, checked, as is `<exe>.old`,
/// for FileR to be started again with.
fn put_in_place(exe: &Path, new: &Path, downloaded: Result<(), Error>, swap: impl FnOnce(&Path, &Path) -> std::io::Result<()>) -> Result<PathBuf, Error> {
    if let Err(e) = downloaded {
        let _ = std::fs::remove_file(new);
        return Err(e);
    }
    if let Err(e) = swap(exe, new) {
        if exe.is_file() {
            let _ = std::fs::remove_file(new);
        }
        return Err(failed(e));
    }
    Ok(exe.to_path_buf())
}

fn download(rel: &Release, file: &mut std::fs::File) -> Result<(), Error> {
    let agent = agent();
    let token = rel.token.as_deref();
    let octet = "application/octet-stream";
    let text = get(&agent, &rel.checksum, octet, token).map_err(failed)?.into_string().map_err(failed)?;
    let want = parse_checksum(&text).ok_or(Error::Mismatch)?;
    let mut reader = get(&agent, &rel.exe, octet, token).map_err(failed)?.into_reader();
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut first = Vec::new();
    loop {
        let n = reader.read(&mut buf).map_err(failed)?;
        if n == 0 {
            break;
        }
        if first.len() < 2 {
            first.extend_from_slice(&buf[..n.min(2)]);
        }
        hasher.update(&buf[..n]);
        file.write_all(&buf[..n]).map_err(failed)?;
    }
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != want || !first.starts_with(b"MZ") {
        return Err(Error::Mismatch);
    }
    Ok(())
}

/// Puts `new` in place of `exe`. The running executable cannot be deleted
/// but can be renamed: it becomes `<exe>.old`, removed at the next start.
/// Between the two renames there is no `exe`, nothing to start FileR
/// with: the end of the process waits for them (#560), and once it is
/// ending, they do not start.
pub fn swap(exe: &Path, new: &Path) -> std::io::Result<()> {
    swap_holding(exe, new, crate::platform::hold_exit(), || {})
}

/// `swap`, holding off the end of the process with `held` (`None`: it is
/// ending); `between` runs between the two renames.
fn swap_holding(exe: &Path, new: &Path, held: Option<crate::platform::DriveAsk<'_>>, between: impl FnOnce()) -> std::io::Result<()> {
    let Some(_held) = held else { return Err(std::io::Error::new(std::io::ErrorKind::Interrupted, "FileR is ending")) };
    let old = with_suffix(exe, ".old");
    if old.exists() {
        std::fs::remove_file(&old)?;
    }
    std::fs::rename(exe, &old)?;
    between();
    if let Err(e) = std::fs::rename(new, exe) {
        let _ = std::fs::rename(&old, exe);
        return Err(e);
    }
    Ok(())
}

/// Removes what an update left next to the executable. The process that
/// was replaced may still be exiting, so this tries for a while.
pub fn remove_leftovers() {
    let Ok(exe) = std::env::current_exe() else { return };
    let leftovers = [with_suffix(&exe, ".old"), with_suffix(&exe, ".new")];
    if leftovers.iter().all(|p| !p.exists()) {
        return;
    }
    std::thread::spawn(move || {
        for _ in 0..20 {
            if leftovers.iter().all(|p| !p.exists() || std::fs::remove_file(p).is_ok()) {
                return;
            }
            std::thread::sleep(Duration::from_millis(500));
        }
    });
}

/// Opens a web page in the default browser.
pub fn open_page(url: &str) {
    use windows_sys::Win32::UI::Shell::ShellExecuteW;
    use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;
    let wide = |s: &str| s.encode_utf16().chain(std::iter::once(0)).collect::<Vec<u16>>();
    let (verb, file) = (wide("open"), wide(url));
    unsafe {
        ShellExecuteW(std::ptr::null_mut(), verb.as_ptr(), file.as_ptr(), std::ptr::null(), std::ptr::null(), SW_SHOWNORMAL);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare() {
        assert_eq!(parse_version("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_version("1.2"), Some((1, 2, 0)));
        assert_eq!(parse_version("2.0.1-beta.1"), Some((2, 0, 1)));
        assert_eq!(parse_version("1.2.3.4"), None);
        assert_eq!(parse_version("latest"), None);
        assert!(is_newer("v0.3.0", "0.2.0"));
        assert!(is_newer("v0.10.0", "0.9.9"));
        assert!(is_newer("v1.0.0", "0.99.0"));
        assert!(!is_newer("v0.2.0", "0.2.0"));
        assert!(!is_newer("v0.1.9", "0.2.0"));
        assert!(!is_newer("nightly", "0.2.0"));
    }

    #[test]
    fn checksum_files_parse() {
        let hex = "A".repeat(64);
        assert_eq!(parse_checksum(&format!("{hex}  FileR.exe\n")), Some("a".repeat(64)));
        assert_eq!(parse_checksum(&format!("{hex}\r\n")), Some("a".repeat(64)));
        assert_eq!(parse_checksum("abc  FileR.exe"), None);
        assert_eq!(parse_checksum(""), None);
    }

    #[test]
    fn release_json_reads() {
        let json = r#"{"tag_name":"v9.0.0","html_url":"https://github.com/devknit/FileR/releases/tag/v9.0.0",
            "assets":[{"name":"FileR.exe","url":"https://api.github.com/a/1","size":1},
                      {"name":"FileR.exe.sha256","url":"https://api.github.com/a/2","size":1}]}"#;
        let rel: ApiRelease = serde_json::from_str(json).unwrap();
        assert_eq!(rel.tag_name, "v9.0.0");
        assert_eq!(rel.assets.len(), 2);
        assert_eq!(rel.assets[1].url, "https://api.github.com/a/2");
    }

    #[test]
    fn swap_keeps_the_old_executable_aside() {
        let dir = std::env::temp_dir().join(format!("filer-update-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("FileR.exe");
        let new = with_suffix(&exe, ".new");
        let old = with_suffix(&exe, ".old");
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&old, "older").unwrap();
        std::fs::write(&new, "new").unwrap();
        swap(&exe, &new).unwrap();
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
        assert!(!new.exists());
        // Nothing to put in place: the executable stays.
        assert!(swap(&exe, &new).is_err());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The process ending halfway through a swap (no executable between the
    /// two renames) waits for it to be done; once ending, none starts
    /// (#560).
    #[test]
    fn ending_waits_for_a_swap_under_way() {
        use crate::platform::DriveAsks;
        use std::time::Instant;
        static ENDING: DriveAsks = DriveAsks::new();
        let dir = std::env::temp_dir().join(format!("filer-update-ending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("FileR.exe");
        let new = with_suffix(&exe, ".new");
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "new").unwrap();
        let (halfway_tx, halfway) = channel();
        let (go, go_rx) = channel::<()>();
        let swapping = {
            let (exe, new) = (exe.clone(), new.clone());
            std::thread::spawn(move || {
                swap_holding(&exe, &new, ENDING.start(), move || {
                    halfway_tx.send(()).unwrap();
                    let _ = go_rx.recv();
                })
            })
        };
        halfway.recv_timeout(Duration::from_secs(10)).expect("the swap did not start");
        assert!(!exe.exists(), "halfway: no executable");
        let start = Instant::now();
        let ending = std::thread::spawn(move || (ENDING.end(Duration::from_secs(20)), start.elapsed()));
        std::thread::sleep(Duration::from_millis(300));
        let ended_halfway = ending.is_finished();
        go.send(()).unwrap();
        swapping.join().unwrap().unwrap();
        let (all, took) = ending.join().unwrap();
        assert!(!ended_halfway, "ended with the swap halfway");
        assert!(all && took >= Duration::from_millis(250) && took < Duration::from_secs(10), "{all} {took:?}");
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        // Ending: the next one does not start, and the executable stays.
        let newer = with_suffix(&exe, ".newer");
        std::fs::write(&newer, "newer").unwrap();
        let refused = swap_holding(&exe, &newer, ENDING.start(), || panic!("started while ending"));
        assert_eq!(refused.unwrap_err().kind(), std::io::ErrorKind::Interrupted);
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert_eq!(std::fs::read_to_string(with_suffix(&exe, ".old")).unwrap(), "old");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// An updater whose background work reports `msg`.
    fn reporting(msg: Msg, manual: bool) -> Updater {
        let (tx, rx) = channel();
        tx.send(msg).unwrap();
        Updater { rx: Some(rx), manual, ..Updater::default() }
    }

    #[test]
    fn the_outcome_of_a_check_is_told_only_when_asked_for() {
        assert!(reporting(Msg::Checked(Ok(Checked::Latest)), false).poll(true).is_none());
        let told = reporting(Msg::Checked(Ok(Checked::Latest)), true).poll(true);
        assert!(told.is_some_and(|(_, error)| !error));
        let told = reporting(Msg::Checked(Err(Error::NoAccess)), true).poll(true);
        assert!(told.is_some_and(|(_, error)| error));
        let mut u = Updater { rx: Some(channel().1), manual: true, ..Updater::default() };
        assert!(u.poll(true).is_some_and(|(_, error)| error), "the work gone without a word is a failure");
        assert!(u.rx.is_none());
    }

    #[test]
    fn the_new_executable_waits_for_the_jobs() {
        let mut u = reporting(Msg::Installed(Ok(PathBuf::from("new.exe"))), false);
        assert!(u.poll(false).is_some(), "told it waits for the jobs");
        assert!(u.restart_due(false).is_none());
        assert_eq!(u.restart_due(true), Some(PathBuf::from("new.exe")));
        assert!(u.restart_due(true).is_none());
        let mut u = reporting(Msg::Installed(Ok(PathBuf::from("new.exe"))), false);
        assert!(u.poll(true).is_none());
    }

    /// While the shell's work holds the process (a zip written for a command
    /// of a context menu), the new executable waits for it as for the jobs,
    /// as FileR's end does, the UI drawn once it was waited for. A wait that
    /// saw the work let go leaves nothing behind: a second zip, begun during
    /// a job begun as the first was being written, holds the restart off as
    /// the job ends. One that gave up on it lets the restart go, once, unless
    /// a job ran meanwhile (#560).
    #[test]
    fn the_new_executable_waits_for_the_shell() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        use std::sync::Arc;
        // The UI of `u`, made anew (egui tells of a repaint asked for once
        // until it draws): waits until it is asked to be drawn.
        let watch = |u: &mut Updater| {
            let ctx = egui::Context::default();
            let asked = Arc::new(AtomicBool::new(false));
            {
                let asked = asked.clone();
                ctx.set_request_repaint_callback(move |_| asked.store(true, Ordering::SeqCst));
            }
            u.ctx = Some(ctx);
            move || {
                let start = std::time::Instant::now();
                while !asked.load(Ordering::SeqCst) {
                    assert!(start.elapsed() < Duration::from_secs(10), "not drawn once the shell was waited for");
                    std::thread::sleep(Duration::from_millis(5));
                }
            }
        };
        // A wait, told how it ends (whether the work let go).
        let waits = Arc::new(AtomicUsize::new(0));
        let wait = || {
            let (tx, rx) = channel::<bool>();
            let waits = waits.clone();
            (tx, move || {
                waits.fetch_add(1, Ordering::SeqCst);
                rx.recv().unwrap_or(true)
            })
        };
        let not_waited = || -> bool { panic!("waited") };
        let new_exe = PathBuf::from("new.exe");
        let mut u = reporting(Msg::Installed(Ok(new_exe.clone())), false);
        assert!(u.poll(true).is_none());
        // In place as a zip is being written: waited for.
        let drawn = watch(&mut u);
        let (first_written, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none());
        // A copy begun meanwhile; the first zip written as it runs.
        assert!(u.restart_due_with(false, true, not_waited).is_none());
        first_written.send(true).unwrap();
        drawn();
        // A second zip begun as the copy runs: once it is done, the zip is
        // waited for, not cut short.
        assert!(u.restart_due_with(false, true, not_waited).is_none());
        let drawn = watch(&mut u);
        let (second_written, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none(), "restarted with the second zip being written");
        second_written.send(true).unwrap();
        drawn();
        assert_eq!(u.restart_due_with(true, false, not_waited), Some(new_exe.clone()));
        assert!(u.restart_due_with(true, false, not_waited).is_none());
        // Given up on (work showing nothing for a while): restarts once.
        u.restart = Some(new_exe.clone());
        let drawn = watch(&mut u);
        let (given_up, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none());
        given_up.send(false).unwrap();
        drawn();
        assert_eq!(u.restart_due_with(true, true, not_waited), Some(new_exe.clone()));
        u.restart = Some(new_exe.clone());
        let drawn = watch(&mut u);
        let (let_go, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none(), "gave up on the work once, restarted without waiting again");
        let_go.send(true).unwrap();
        drawn();
        // Given up on, then a job ran: what it left is waited for anew.
        let drawn = watch(&mut u);
        let (given_up, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none());
        given_up.send(false).unwrap();
        drawn();
        assert!(u.restart_due_with(false, true, not_waited).is_none());
        let drawn = watch(&mut u);
        let (let_go, waiting) = wait();
        assert!(u.restart_due_with(true, true, waiting).is_none(), "a job ran after giving up, restarted without waiting");
        let_go.send(true).unwrap();
        drawn();
        assert_eq!(u.restart_due_with(true, false, not_waited), Some(new_exe.clone()));
        assert_eq!(waits.load(Ordering::SeqCst), 6);
        // Not holding the process: at once; the shell waited for as FileR's
        // end does (this process's holds nothing: at once).
        let mut u = reporting(Msg::Installed(Ok(new_exe.clone())), false);
        assert!(u.poll(true).is_none());
        assert_eq!(u.restart_due_with(true, false, not_waited), Some(new_exe.clone()));
        assert!(crate::shell::wait_for_the_shell());
    }

    /// What the new executable in place waits for is told: the jobs, else
    /// the shell's work (#560).
    #[test]
    fn what_the_restart_waits_for_is_told() {
        assert_eq!(waiting_for(false, false), Some((tr("update.after_jobs"), false)));
        assert_eq!(waiting_for(false, true), Some((tr("update.after_jobs"), false)));
        assert_eq!(waiting_for(true, true), Some((tr("update.after_shell"), false)));
        assert_ne!(tr("update.after_shell"), tr("update.after_jobs"));
        assert_eq!(waiting_for(true, false), None);
    }

    /// A download that could not be put in place is removed, unless the
    /// executable is not there any more (the swap could not undo its first
    /// step): it is then left, checked, with the old one, to start FileR
    /// with. One not downloaded (or not matching) is always removed.
    #[test]
    fn a_download_not_put_in_place_is_kept_if_the_executable_is_gone() {
        use crate::platform::DriveAsks;
        static ASKS: DriveAsks = DriveAsks::new();
        let dir = std::env::temp_dir().join(format!("filer-update-put-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("FileR.exe");
        let (new, old) = (with_suffix(&exe, ".new"), with_suffix(&exe, ".old"));
        // Not downloaded: removed, the executable as it was.
        std::fs::write(&exe, "old").unwrap();
        std::fs::write(&new, "half").unwrap();
        assert!(put_in_place(&exe, &new, Err(Error::Mismatch), |_, _| panic!("swapped")).is_err());
        assert!(!new.exists());
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "old");
        // Not downloaded, the executable gone (left so by an update before):
        // removed all the same, not left as if it were the one to start.
        let away = with_suffix(&exe, ".away");
        std::fs::rename(&exe, &away).unwrap();
        std::fs::write(&new, "half").unwrap();
        assert!(put_in_place(&exe, &new, Err(Error::Mismatch), |_, _| panic!("swapped")).is_err());
        assert!(!new.exists(), "a download not checked left");
        std::fs::rename(&away, &exe).unwrap();
        // Neither renamed into the executable's place (taken by a folder
        // meanwhile): kept.
        std::fs::write(&new, "new").unwrap();
        let put = put_in_place(&exe, &new, Ok(()), |exe, new| {
            swap_holding(exe, new, ASKS.start(), || {
                std::fs::create_dir_all(exe.join("taken")).unwrap();
            })
        });
        assert!(put.is_err());
        assert_eq!(std::fs::read_to_string(&new).unwrap(), "new", "the download removed, the executable gone");
        assert_eq!(std::fs::read_to_string(&old).unwrap(), "old");
        // Put in place.
        std::fs::remove_dir_all(&exe).unwrap();
        std::fs::rename(&old, &exe).unwrap();
        assert_eq!(put_in_place(&exe, &new, Ok(()), |exe, new| swap_holding(exe, new, ASKS.start(), || {})).ok(), Some(exe.clone()));
        assert_eq!(std::fs::read_to_string(&exe).unwrap(), "new");
        assert!(!new.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
