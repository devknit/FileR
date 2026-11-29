//! Looks for a newer release on GitHub and puts it in place of the running
//! executable.
//!
//! The release is read without signing in first. While the repository is
//! private that is refused, and the token of the GitHub CLI (`gh auth
//! token`, or GH_TOKEN / GITHUB_TOKEN) is used instead; no token is built
//! into the executable.

use sha2::{Digest, Sha256};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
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
    let result = download(rel, &mut file);
    drop(file);
    if let Err(e) = result.and_then(|()| swap(&exe, &new).map_err(failed)) {
        let _ = std::fs::remove_file(&new);
        return Err(e);
    }
    Ok(exe)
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
    file.flush().map_err(failed)?;
    let got: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    if got != want || !first.starts_with(b"MZ") {
        return Err(Error::Mismatch);
    }
    Ok(())
}

/// Puts `new` in place of `exe`. The running executable cannot be deleted
/// but can be renamed: it becomes `<exe>.old`, removed at the next start.
pub fn swap(exe: &Path, new: &Path) -> std::io::Result<()> {
    let old = with_suffix(exe, ".old");
    if old.exists() {
        std::fs::remove_file(&old)?;
    }
    std::fs::rename(exe, &old)?;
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
}
