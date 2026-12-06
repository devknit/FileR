//! Google Drive for desktop: Google's app that shows Google Drive as a
//! drive. FileR does not talk to Drive itself; it opens that drive, and
//! offers to install or start the app when there is none.

use crate::platform::DriveInfo;
use std::path::{Path, PathBuf};

/// The storage item shown while there is no drive of the app.
pub const SIDEBAR_KEY: &str = "storage:gdrive";
/// The path of the sidebar item while there is no drive (`<` cannot be in
/// a real path, so it is never one).
pub const NO_DRIVE: &str = "<google-drive>";
pub const WINGET_ID: &str = "Google.GoogleDrive";
pub const DOWNLOAD_PAGE: &str = "https://www.google.com/drive/download/";
const EXE: &str = "GoogleDriveFS.exe";
/// A hidden folder the app keeps at the top of each of its drives (one per
/// account). The volume label cannot tell them: with several accounts it is
/// "<account> - Google Drive", cut at 32 characters.
const MARKER: &str = ".shortcut-targets-by-id";

/// Whether the app is installed (its executable) and running, and its
/// drives (roots).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Status {
    pub exe: Option<PathBuf>,
    pub running: bool,
    pub drives: Vec<PathBuf>,
}

/// Looks at the installation, the processes and the drives (a directory
/// listing, a process snapshot and a folder looked up per local drive: run
/// off the UI thread).
pub fn status(drives: &[DriveInfo]) -> Status {
    let exe = find_exe(&program_files());
    let running = exe.is_some() && process_running(EXE);
    let drives = if running { drives_of(drives) } else { Vec::new() };
    Status { exe, running, drives }
}

/// The app's drives among the drives: local ones with its folder at the
/// top (only a name looked up: nothing is downloaded).
fn drives_of(drives: &[DriveInfo]) -> Vec<PathBuf> {
    let Some(_ask) = crate::platform::drive_ask() else { return Vec::new() };
    drives
        .iter()
        .filter(|d| d.kind == crate::platform::DriveKind::Fixed && d.root.join(MARKER).is_dir())
        .map(|d| d.root.clone())
        .collect()
}

pub fn is_no_drive(path: &Path) -> bool {
    path.as_os_str() == NO_DRIVE
}

fn program_files() -> PathBuf {
    std::env::var_os("ProgramFiles").map(PathBuf::from).unwrap_or_else(|| PathBuf::from(r"C:\Program Files"))
}

/// `Google\Drive File Stream\<version>\GoogleDriveFS.exe` under Program
/// Files, of the highest version.
fn find_exe(program_files: &Path) -> Option<PathBuf> {
    let base = program_files.join("Google").join("Drive File Stream");
    let mut best: Option<(Vec<u64>, PathBuf)> = None;
    for e in std::fs::read_dir(&base).ok()?.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(version) = parse_version(&name) else { continue };
        let exe = e.path().join(EXE);
        if exe.is_file() && best.as_ref().is_none_or(|(v, _)| version > *v) {
            best = Some((version, exe));
        }
    }
    best.map(|(_, exe)| exe)
}

/// "134.0.1.0" as numbers; other names are no version folder.
fn parse_version(name: &str) -> Option<Vec<u64>> {
    let parts: Option<Vec<u64>> = name.split('.').map(|p| p.parse().ok()).collect();
    parts.filter(|v| v.len() >= 2)
}

fn process_running(exe: &str) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS};
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return false;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut found = false;
        let mut ok = Process32FirstW(snap, &mut entry) != 0;
        while ok {
            let len = entry.szExeFile.iter().position(|&c| c == 0).unwrap_or(entry.szExeFile.len());
            if String::from_utf16_lossy(&entry.szExeFile[..len]).eq_ignore_ascii_case(exe) {
                found = true;
                break;
            }
            ok = Process32NextW(snap, &mut entry) != 0;
        }
        CloseHandle(snap);
        found
    }
}

/// Runs winget in a console window of its own, where it asks to accept the
/// terms and shows its progress (the window stays open to read the end).
pub fn install() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new("cmd.exe")
        .args(["/k", "winget", "install", "--id", WINGET_ID, "--exact"])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
}

/// Runs winget's uninstall in a console window of its own (the
/// uninstaller asks for administrator rights).
pub fn uninstall() -> std::io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    std::process::Command::new("cmd.exe")
        .args(["/k", "winget", "uninstall", "--id", WINGET_ID, "--exact"])
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn()
        .map(|_| ())
}

/// Asks the running app to quit (its own `--quit`: it shuts down
/// cleanly, which ending its process would not).
pub fn quit(exe: &Path) -> std::io::Result<()> {
    std::process::Command::new(exe).arg("--quit").spawn().map(|_| ())
}

/// Starts the installed app.
pub fn launch(exe: &Path) -> std::io::Result<()> {
    std::process::Command::new(exe).spawn().map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newest_version_folder_is_used() {
        let root = std::env::temp_dir().join(format!("filer-gdd-{}", std::process::id()));
        let base = root.join("Google").join("Drive File Stream");
        for v in ["99.0.1.0", "134.0.1.0", "134.0.0.9", "launch"] {
            std::fs::create_dir_all(base.join(v)).unwrap();
        }
        // A version folder without the executable is passed over.
        for v in ["99.0.1.0", "134.0.0.9"] {
            std::fs::write(base.join(v).join(EXE), b"").unwrap();
        }
        assert_eq!(find_exe(&root), Some(base.join("134.0.0.9").join(EXE)));
        std::fs::write(base.join("134.0.1.0").join(EXE), b"").unwrap();
        assert_eq!(find_exe(&root), Some(base.join("134.0.1.0").join(EXE)));
        assert_eq!(find_exe(&root.join("nothing")), None);
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn versions_and_markers() {
        assert_eq!(parse_version("134.0.1.0"), Some(vec![134, 0, 1, 0]));
        assert_eq!(parse_version("launch"), None);
        assert_eq!(parse_version("12"), None);
        assert!(is_no_drive(Path::new(NO_DRIVE)));
        assert!(!is_no_drive(Path::new("G:\\")));
    }

    #[test]
    fn drives_are_told_by_the_apps_folder_not_their_label() {
        let root = std::env::temp_dir().join(format!("filer-gdd-drives-{}", std::process::id()));
        let (a, b, c) = (root.join("a"), root.join("b"), root.join("c"));
        std::fs::create_dir_all(a.join(MARKER)).unwrap();
        std::fs::create_dir_all(&b).unwrap();
        std::fs::create_dir_all(c.join(MARKER)).unwrap();
        let drive = |r: &PathBuf, label: &str, kind| DriveInfo { root: r.clone(), letter: 'X', label: label.into(), kind, total: 0, free: 0 };
        let drives = [
            drive(&a, "someone@example.com - Google...", crate::platform::DriveKind::Fixed),
            drive(&b, "Google Drive", crate::platform::DriveKind::Fixed),
            drive(&c, "share", crate::platform::DriveKind::Network),
        ];
        assert_eq!(drives_of(&drives), vec![a.clone()], "the folder, on a local drive, tells it");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
