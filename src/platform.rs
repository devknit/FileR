//! Thin wrappers around the Win32 APIs FileR needs.

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::POINT;
use windows_sys::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDrives, GetVolumeInformationW,
};
use windows_sys::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, GetClipboardData, IsClipboardFormatAvailable, OpenClipboard,
    RegisterClipboardFormatW, SetClipboardData,
};
use windows_sys::Win32::System::Diagnostics::Debug::{SetErrorMode, SEM_FAILCRITICALERRORS};
use windows_sys::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows_sys::Win32::UI::Shell::{
    DragQueryFileW, ShellExecuteExW, ShellExecuteW, DROPFILES, SEE_MASK_INVOKEIDLIST,
    SHELLEXECUTEINFOW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOW, SW_SHOWNORMAL};

use crate::win::{wide, Locked};

const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const DRIVE_REMOVABLE: u32 = 2;
const DRIVE_FIXED: u32 = 3;
const DRIVE_REMOTE: u32 = 4;
const DRIVE_CDROM: u32 = 5;
const CREATE_NEW_CONSOLE: u32 = 0x10;

fn from_wide_buf(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

/// Process-wide setup: suppress "insert a disk" system dialogs when probing drives.
/// Rounds the window's corners as Windows 11 does for framed windows (a
/// window without the standard frame is left square unless asked).
/// Without effect on Windows 10.
pub fn set_window_corners(hwnd: isize, round: bool) {
    #[link(name = "dwmapi")]
    unsafe extern "system" {
        fn DwmSetWindowAttribute(hwnd: isize, attr: u32, value: *const u32, size: u32) -> i32;
    }
    const DWMWA_WINDOW_CORNER_PREFERENCE: u32 = 33;
    let pref: u32 = if round { 2 } else { 1 }; // DWMWCP_ROUND / DWMWCP_DONOTROUND
    unsafe {
        DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &pref, 4);
    }
}

/// The system's double-click time, in seconds.
pub fn double_click_time() -> f64 {
    let ms = unsafe { windows_sys::Win32::UI::Input::KeyboardAndMouse::GetDoubleClickTime() };
    if ms == 0 {
        0.5
    } else {
        ms as f64 / 1000.0
    }
}

/// The system's double-click area (`SM_CXDOUBLECLK` × `SM_CYDOUBLECLK`),
/// in physical pixels: the second press must be within half of it of the
/// first.
pub fn double_click_size() -> (f32, f32) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_CXDOUBLECLK, SM_CYDOUBLECLK};
    let (w, h) = unsafe { (GetSystemMetrics(SM_CXDOUBLECLK), GetSystemMetrics(SM_CYDOUBLECLK)) };
    (if w > 0 { w as f32 } else { 4.0 }, if h > 0 { h as f32 } else { 4.0 })
}

/// How many lines Windows scrolls for a notch of the wheel (its mouse
/// settings), or `None` when it is set to scroll a screen at a time.
pub fn wheel_scroll_lines() -> Option<u32> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SystemParametersInfoW, SPI_GETWHEELSCROLLLINES};
    let mut lines: u32 = 3;
    let ok = unsafe { SystemParametersInfoW(SPI_GETWHEELSCROLLLINES, 0, &mut lines as *mut u32 as *mut _, 0) };
    if ok == 0 {
        Some(3)
    } else if lines == u32::MAX {
        None
    } else {
        Some(lines)
    }
}

/// Also makes the process aware of each monitor's scale, as winit does
/// once its event loop starts: the place of the window to restore is
/// worked out before that, and an unaware process sees the screen in
/// points of the system's scale. And lets the shell's work keep the
/// process until it is done (a zip written for a command of a context
/// menu, #560).
pub fn init_process() {
    use windows_sys::Win32::UI::HiDpi::{SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2};
    unsafe {
        SetErrorMode(SEM_FAILCRITICALERRORS);
        SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
    crate::shell::keep_process();
}

/// What the event loop is about to dispatch, looked at first (winit's
/// `with_msg_hook`): whether it is taken here, and not dispatched.
///
/// A key the IME took (`VK_PROCESSKEY`: a letter of what is being
/// converted, or the Enter, Tab, Escape or arrow converting, choosing or
/// ending it) is the IME's alone (#646). winit tells it as the key it was
/// (by its scan code), and FileR took it too: egui ends a field's input on
/// its Enter (a rename done as its conversion is), moves the focus on its
/// Tab (choosing a prediction, the conversion going on in the next field),
/// lets go of the field on its Escape (the rename undone, not the
/// conversion), and the palette's and the address bar's lists move on its
/// arrows and run on its Enter. So it is translated for the IME (what it
/// makes of it comes as `WM_IME_COMPOSITION`, told by winit as before) and
/// not dispatched: winit never sees it. Its release is told: a key pressed
/// before the IME took it is seen released.
pub fn ime_takes(msg: *const std::ffi::c_void) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{TranslateMessage, MSG};
    let msg = unsafe { &*(msg as *const MSG) };
    if !ime_took(msg.message, msg.wParam) {
        return false;
    }
    unsafe {
        TranslateMessage(msg);
    }
    true
}

/// Whether `message` (with `wparam`) is a key pressed that the IME took.
fn ime_took(message: u32, wparam: usize) -> bool {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::VK_PROCESSKEY;
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_KEYDOWN, WM_SYSKEYDOWN};
    (message == WM_KEYDOWN || message == WM_SYSKEYDOWN) && wparam == VK_PROCESSKEY as usize
}

/// A path the shell is not handed: a name in it ends in a dot or a space
/// (`fsutil::win32_alters`). The shell takes `x.` for `x`, with or without
/// `\\?\`: its menu, Properties, opening it, Explorer or a terminal there
/// would be of `x` (#592). Or a name in it is a device's alone (`CON`,
/// `nul`): the shell takes no item by it, Properties of `nul` are the
/// device NUL's, and a program opening `nul` opens that device (#608). The
/// name, as spelled there, to tell why (`fsutil::device_alone` tells which).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NotHanded(pub String);

/// Whether the shell may be handed every one of `paths`: else the first
/// name it would take for another (see `NotHanded`). Only the spelling is
/// looked along, nothing asked of the file system.
pub fn shell_takes<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Result<(), NotHanded> {
    match paths.into_iter().find_map(crate::fsutil::altered_name) {
        Some(name) => Err(NotHanded(name.to_string_lossy().into_owned())),
        None => Ok(()),
    }
}

/// Whether the shell may open `item`, show its Properties or start a
/// terminal in it, a program it starts starting in `start_in`: else the
/// first name it is not handed for (`fsutil::unopened_name`). Fewer than
/// `shell_takes` refuses: an item in a folder named as a device alone
/// (`CON\in.txt`, `AUX\in.cmd`) is, on Windows 11, opened and its
/// Properties shown as in any folder, and a program starts in such a
/// folder (#610). Not where Win32 takes such a name ending a path for the
/// device (see `devices_end_paths`): there, as `shell_takes`.
pub fn shell_opens(item: &Path, start_in: Option<&Path>) -> Result<(), NotHanded> {
    shell_opens_where(item, start_in, devices_end_paths())
}

/// `shell_opens`, Win32 taking a device's name ending a path for the
/// device or not (`devices_end`).
fn shell_opens_where(item: &Path, start_in: Option<&Path>, devices_end: bool) -> Result<(), NotHanded> {
    if devices_end {
        return shell_takes([item].into_iter().chain(start_in));
    }
    let name = crate::fsutil::unopened_name(item, true).or_else(|| start_in.and_then(|dir| crate::fsutil::unopened_name(dir, false)));
    match name {
        Some(name) => Err(NotHanded(name.to_string_lossy().into_owned())),
        None => Ok(()),
    }
}

/// Whether Win32 takes a device's name alone ending a path for the device
/// (`C:\a\CON` for `\\.\CON`), as Windows of before is told to by "Naming
/// Files, Paths, and Namespaces": a folder so named, the one an item opened
/// is in, would be the device (a serial port's, `COM3`) to start a program
/// in. Windows 11 takes `nul` alone so (#608), which `fsutil::unopened_name`
/// refuses in any case. Asked once, of the spelling alone:
/// `GetFullPathNameW` asks nothing of the file system.
pub(crate) fn devices_end_paths() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::Storage::FileSystem::GetFullPathNameW;
    static TAKEN: OnceLock<bool> = OnceLock::new();
    *TAKEN.get_or_init(|| {
        ["CON", "AUX", "PRN", "COM1", "LPT1", "CONIN$"].iter().any(|name| {
            let path = wide(format!(r"C:\a\{name}"));
            let mut buf = [0u16; 64];
            let n = unsafe { GetFullPathNameW(path.as_ptr(), buf.len() as u32, buf.as_mut_ptr(), null_mut()) } as usize;
            n > 0 && n < buf.len() && String::from_utf16_lossy(&buf[..n]).starts_with(r"\\.\")
        })
    })
}

/// Why a file was not opened (`shell_open`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Unopened {
    /// Not handed to the shell (see `NotHanded`).
    NotHanded(NotHanded),
    /// Nothing is there by the name given, one the shell would take for
    /// another (`C:\Work.` typed where `Work` is): not to be renamed first,
    /// and not handed to the shell to look for, as it would find `Work`
    /// (#596).
    Missing,
    /// The shell failed, or FileR is ending.
    Failed(String),
}

/// Opens a file with its associated application, with command-line
/// arguments `extra` (after a shortcut's own). A shortcut starts its
/// target directly: opening the .lnk itself makes the shell build the
/// target's context menu with every extension, and an ignored one can then
/// be loaded on a thread of the shell's own and hang (OrbisNeighborhoodx64.dll).
pub fn shell_open(path: &Path, extra: &str) -> Result<(), Unopened> {
    // A shell item that is not a file (a device in Network).
    if path.to_string_lossy().starts_with("::") {
        // Tests open items too (a double click): never start another
        // application.
        if cfg!(test) {
            return Ok(());
        }
        return crate::shell::open_item(path).map_err(Unopened::Failed);
    }
    // The shortcut, where it leads and the file are opened with the end of
    // the process held off (see `path_ask`): opened on a thread of FileR's,
    // a file on Google Drive's drive would leave FileR behind for good were
    // it closed meanwhile (#555). Not opened once FileR is ending.
    let ending = || Unopened::Failed("FileR is ending".to_string());
    let link = if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk")) {
        let _ask = path_ask(path).ok_or_else(ending)?;
        crate::shell::read_shortcut(path)
    } else {
        None
    };
    let link = link.filter(|l| path_ask(&l.target).is_some_and(|_ask| crate::fsutil::exact(&l.target).exists()));
    let (target, args, dir, show, verb) = match link {
        Some(l) => {
            let dir = l.directory.or_else(|| l.target.parent().map(Path::to_path_buf));
            (l.target, l.arguments, dir, l.show, if l.run_as_admin { "runas" } else { "open" })
        }
        None => (path.to_path_buf(), String::new(), path.parent().map(Path::to_path_buf), SW_SHOWNORMAL, "open"),
    };
    // What the shell is handed: the file, or where a shortcut leads and
    // the folder it starts in (the shortcut itself is read as it is named,
    // see `read_shortcut`). One it would not open is not (`shell_opens`);
    // nor looked for there when nothing is by that name, asked of such a
    // name alone.
    if let Err(n) = shell_opens(&target, dir.as_deref()) {
        let there = crate::fsutil::asked(&target, || std::fs::symlink_metadata(crate::fsutil::exact(&target)));
        return Err(match there {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Unopened::Missing,
            _ => Unopened::NotHanded(n),
        });
    }
    // Held while the shell opens them (the file's kind, where it came
    // from, the program for it, the folder it starts in).
    let held: Option<Vec<DriveAsk>> = [Some(path), Some(target.as_path()), dir.as_deref()].into_iter().flatten().map(path_ask).collect();
    let Some(_held) = held else { return Err(ending()) };
    // Tests open items too (a double click): never start another
    // application.
    if cfg!(test) {
        return Ok(());
    }
    let args = join_args(&args, extra);
    let file = wide(target);
    let verb = wide(verb);
    let args = (!args.is_empty()).then(|| wide(&args));
    let dir = dir.map(wide);
    let r = unsafe {
        ShellExecuteW(
            null_mut(),
            verb.as_ptr(),
            file.as_ptr(),
            args.as_ref().map_or(null(), |a| a.as_ptr()),
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            show,
        )
    };
    if (r as isize) <= 32 {
        Err(Unopened::Failed(format!("ShellExecute error {}", r as isize)))
    } else {
        Ok(())
    }
}

/// A shortcut's arguments followed by those given (either may be empty).
fn join_args(own: &str, extra: &str) -> String {
    match (own.trim(), extra.trim()) {
        ("", e) => e.to_string(),
        (o, "") => o.to_string(),
        (o, e) => format!("{o} {e}"),
    }
}

/// Shows the shell "Properties" dialog of a file or folder; not of one
/// the shell would take for another (see `NotHanded`, `shell_opens`).
pub fn show_properties(path: &Path) -> Result<(), NotHanded> {
    shell_opens(path, None)?;
    let file = wide(path);
    let verb = wide("properties");
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<SHELLEXECUTEINFOW>() as u32;
        info.fMask = SEE_MASK_INVOKEIDLIST;
        info.lpVerb = verb.as_ptr();
        info.lpFile = file.as_ptr();
        info.nShow = SW_SHOW;
        ShellExecuteExW(&mut info);
    }
    Ok(())
}

/// Opens `dir` in Explorer; not one it would take for another (see
/// `NotHanded`).
pub fn open_in_explorer(dir: &Path) -> Result<(), NotHanded> {
    shell_takes([dir])?;
    // Tests never start Explorer.
    if cfg!(test) {
        return Ok(());
    }
    let _ = Command::new("explorer.exe").arg(dir).spawn();
    Ok(())
}

/// Opens a terminal in `dir`; not in one Windows would take for another
/// (see `NotHanded`, `shell_opens`): it would start in `x` for `x.`.
pub fn open_terminal(dir: &Path) -> Result<(), NotHanded> {
    shell_opens(dir, None)?;
    // Tests never start a terminal.
    if cfg!(test) {
        return Ok(());
    }
    if Command::new("wt.exe").arg("-d").arg(dir).spawn().is_ok() {
        return Ok(());
    }
    let _ = Command::new("cmd.exe")
        .arg("/K")
        .current_dir(dir)
        .creation_flags(CREATE_NEW_CONSOLE)
        .spawn();
    Ok(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DriveKind {
    Fixed,
    Removable,
    Network,
    CdRom,
    Other,
}

#[derive(Clone, Debug)]
pub struct DriveInfo {
    pub root: PathBuf,
    pub letter: char,
    pub label: String,
    pub kind: DriveKind,
    pub total: u64,
    pub free: u64,
}

fn kind_of(t: u32) -> DriveKind {
    match t {
        DRIVE_FIXED => DriveKind::Fixed,
        DRIVE_REMOVABLE => DriveKind::Removable,
        DRIVE_REMOTE => DriveKind::Network,
        DRIVE_CDROM => DriveKind::CdRom,
        _ => DriveKind::Other,
    }
}

/// Drive type of a root such as `C:\`.
pub fn drive_kind(root: &str) -> DriveKind {
    let w = wide(root);
    kind_of(unsafe { GetDriveTypeW(w.as_ptr()) })
}

/// The shared folders of a server (`\\NAS`, `\\wsl.localhost`), as
/// `\\server\share`. Through the network providers (SMB, WSL's Plan 9...),
/// as Explorer lists them; may take a while on a slow network.
pub fn network_shares(server: &str) -> std::io::Result<Vec<PathBuf>> {
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::NetworkManagement::WNet::{
        WNetCloseEnum, WNetEnumResourceW, WNetOpenEnumW, NETRESOURCEW, RESOURCETYPE_DISK, RESOURCEUSAGE_CONTAINER, RESOURCE_GLOBALNET,
    };
    const ERROR_NO_MORE_ITEMS: u32 = 259;
    let mut name = wide(server);
    let mut nr: NETRESOURCEW = unsafe { std::mem::zeroed() };
    nr.dwScope = RESOURCE_GLOBALNET;
    nr.dwUsage = RESOURCEUSAGE_CONTAINER;
    nr.lpRemoteName = name.as_mut_ptr();
    let mut h: HANDLE = null_mut();
    let e = unsafe { WNetOpenEnumW(RESOURCE_GLOBALNET, RESOURCETYPE_DISK, 0, &nr, &mut h) };
    if e != 0 {
        return Err(std::io::Error::from_raw_os_error(e as i32));
    }
    let mut out = Vec::new();
    // Aligned for NETRESOURCEW (pointers).
    let mut buf = vec![0u64; 2048];
    loop {
        let mut count = u32::MAX;
        let mut size = (buf.len() * 8) as u32;
        let e = unsafe { WNetEnumResourceW(h, &mut count, buf.as_mut_ptr().cast(), &mut size) };
        if e != 0 {
            if e != ERROR_NO_MORE_ITEMS && out.is_empty() {
                unsafe { WNetCloseEnum(h) };
                return Err(std::io::Error::from_raw_os_error(e as i32));
            }
            break;
        }
        let items = buf.as_ptr() as *const NETRESOURCEW;
        for i in 0..count as usize {
            let r = unsafe { &*items.add(i) };
            if r.lpRemoteName.is_null() {
                continue;
            }
            let len = (0..).take_while(|&k| unsafe { *r.lpRemoteName.add(k) } != 0).count();
            let s = unsafe { std::slice::from_raw_parts(r.lpRemoteName, len) };
            out.push(PathBuf::from(OsString::from_wide(s)));
        }
    }
    unsafe { WNetCloseEnum(h) };
    Ok(out)
}

/// WSL has a distribution installed (Explorer's "Linux"). From the
/// registry, so no network is touched; looked up once.
pub fn wsl_installed() -> bool {
    use std::sync::OnceLock;
    use windows_sys::Win32::System::Registry::RegQueryInfoKeyW;
    static ON: OnceLock<bool> = OnceLock::new();
    *ON.get_or_init(|| {
        use windows::Win32::System::Registry::HKEY_CURRENT_USER;
        let Some(h) = crate::win::open_key(HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Lxss") else {
            return false;
        };
        let mut subkeys = 0u32;
        let ok = unsafe {
            RegQueryInfoKeyW((*h).0, null_mut(), null_mut(), null_mut(), &mut subkeys, null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut(), null_mut())
        } == 0;
        ok && subkeys > 0
    })
}

/// The volume a path is on (its mount point: `C:\`, a folder a drive is
/// mounted in, `\\server\share\`), lower-case without the last `\`. Asked
/// of the path whole when Win32 would take it for another (`fsutil::exact`):
/// one ending in `nul` it took for the device NUL, of the "volume"
/// `\\.\nul\`, and a drop of it or into it copied within a drive (#608).
/// The `\\?\` added then taken off the answer, told as of any other path.
pub fn volume_of(path: &Path) -> String {
    use windows_sys::Win32::Storage::FileSystem::GetVolumePathNameW;
    let exact = crate::fsutil::exact(path);
    let made_whole = matches!(exact, std::borrow::Cow::Owned(_));
    let w = wide(&*exact);
    let mut buf = [0u16; 1024];
    let ask = path_ask(path);
    let ok = ask.is_some() && unsafe { GetVolumePathNameW(w.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } != 0;
    drop(ask);
    let s = if ok {
        let s = String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]);
        match (made_whole, s.strip_prefix(r"\\?\UNC\"), s.strip_prefix(r"\\?\")) {
            (true, Some(share), _) => format!(r"\\{share}"),
            (true, None, Some(rest)) => rest.to_string(),
            _ => s,
        }
    } else {
        // Without an answer: the path's root (drive or share).
        path.components().take(2).collect::<PathBuf>().to_string_lossy().into_owned()
    };
    s.trim_end_matches(['\\', '/']).to_lowercase()
}

/// The drive a path is on is a disk of this PC (not a network share).
pub fn on_local_disk(path: &Path) -> bool {
    let s = path.to_string_lossy();
    if s.starts_with("\\\\") {
        return false;
    }
    let root: String = s.chars().take(2).collect::<String>() + "\\";
    !matches!(drive_kind(&root), DriveKind::Network)
}

/// Opens another FileR window (a new process) at `path`.
/// Indexes of `handles` from the front-most window to the back-most
/// (windows without a handle left out).
pub fn front_to_back(handles: &[isize]) -> Vec<usize> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindow, GetTopWindow, GW_HWNDNEXT};
    let mut out = Vec::new();
    unsafe {
        let mut h = GetTopWindow(std::ptr::null_mut());
        while !h.is_null() && out.len() < handles.len() {
            if let Some(i) = handles.iter().position(|x| *x != 0 && *x == h as isize) {
                out.push(i);
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    out
}

/// Stacks `handles` front first, the front one in the foreground.
pub fn stack_windows(handles: &[isize]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, HWND_TOP, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE};
    for h in handles.iter().rev() {
        unsafe {
            SetWindowPos(*h as _, HWND_TOP, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
        }
    }
    if let Some(front) = handles.first() {
        bring_to_front(*front);
    }
}

/// Brings `hwnd` to the foreground, restoring it when minimized.
pub fn bring_to_front(hwnd: isize) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, SetForegroundWindow, ShowWindow, SW_RESTORE};
    if hwnd == 0 {
        return;
    }
    unsafe {
        if IsIconic(hwnd as _) != 0 {
            ShowWindow(hwnd as _, SW_RESTORE);
        }
        SetForegroundWindow(hwnd as _);
    }
}

/// The roots of the drives ("C:\\"), without asking the drives anything
/// (a disconnected network drive would stall).
pub fn drive_roots() -> Vec<PathBuf> {
    let mask = unsafe { GetLogicalDrives() };
    (0..26u32).filter(|i| mask & (1 << i) != 0).map(|i| PathBuf::from(format!("{}:\\", (b'A' + i as u8) as char))).collect()
}

/// The drives being asked (their type, label, space or a name on them),
/// and whether the process is ending. Asking a drive opens it, and a
/// process cannot end while a drive's driver keeps such an open: Google
/// Drive's does not let go of one when the process ends, which leaves the
/// process behind for good, its exe locked, not even `Stop-Process -Force`
/// ending it (#494). So the process waits for the asks before it ends.
/// A file or folder on the drive is opened just the same when it is asked
/// (its kind, its items, its icon): those asks count too (see `path_ask`,
/// #548). So does work that must not be cut short (see `hold_exit`, #560).
pub struct DriveAsks {
    state: std::sync::Mutex<(usize, bool)>,
    done: std::sync::Condvar,
    /// Whether ending (`state.1`), for what looks at it often without
    /// asking (a job copying, between its writes, #555).
    ending: std::sync::atomic::AtomicBool,
}

/// One ask of the drives under way (see `drive_ask`); one of a name not on
/// a drive of this PC is not waited for (see `DriveAsks::start_on`).
pub struct DriveAsk<'a>(Option<&'a DriveAsks>);

impl Drop for DriveAsk<'_> {
    fn drop(&mut self) {
        let Some(asks) = self.0 else { return };
        let mut s = asks.state.lock().unwrap_or_else(|e| e.into_inner());
        s.0 -= 1;
        if s.0 == 0 {
            asks.done.notify_all();
        }
    }
}

impl DriveAsks {
    pub const fn new() -> Self {
        Self { state: std::sync::Mutex::new((0, false)), done: std::sync::Condvar::new(), ending: std::sync::atomic::AtomicBool::new(false) }
    }

    /// Whether the process is ending: no ask starts any more.
    pub fn ending(&self) -> bool {
        self.ending.load(std::sync::atomic::Ordering::SeqCst)
    }

    /// How many asks are under way (held off the end), in tests.
    #[cfg(test)]
    pub fn asking(&self) -> usize {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).0
    }

    /// An ask about to start, held until it ends; `None` once ending.
    pub fn start(&self) -> Option<DriveAsk<'_>> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.1 {
            return None;
        }
        s.0 += 1;
        Some(DriveAsk(Some(self)))
    }

    /// An ask of `path` about to start: held until it ends when `path` is on
    /// a drive of this PC (see `waited_for`); `None` once ending, wherever
    /// it is.
    #[cfg(test)]
    pub fn start_on(&self, path: &Path) -> Option<DriveAsk<'_>> {
        self.start_if(waited_for(path))
    }

    /// An ask about to start, held until it ends if `waited`; `None` once
    /// ending.
    fn start_if(&self, waited: bool) -> Option<DriveAsk<'_>> {
        if waited {
            return self.start();
        }
        let s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (!s.1).then_some(DriveAsk(None))
    }

    /// No ask starts any more; waits up to `timeout` for those under way.
    /// Whether they all ended.
    pub fn end(&self, timeout: std::time::Duration) -> bool {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.1 = true;
        self.ending.store(true, std::sync::atomic::Ordering::SeqCst);
        let (s, _) = self.done.wait_timeout_while(s, timeout, |s| s.0 > 0).unwrap_or_else(|e| e.into_inner());
        s.0 == 0
    }

    /// `end`, having first hidden the app's own windows (`hide`) if it is to
    /// wait (#560).
    pub fn end_hiding(&self, timeout: std::time::Duration, hide: impl FnOnce()) -> bool {
        let under_way = {
            let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
            s.1 = true;
            self.ending.store(true, std::sync::atomic::Ordering::SeqCst);
            s.0 > 0
        };
        if under_way {
            hide();
        }
        self.end(timeout)
    }
}

static DRIVE_ASKS: DriveAsks = DriveAsks::new();

/// How long the process, ending, waits for the drives being asked.
const DRIVE_ASKS_AT_EXIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The asks of the drives of the process. The first use has the process
/// wait for the asks when it ends: after `main` returns, while the other
/// threads still run (`ExitProcess` would stop them in the middle of their
/// asks). FileR's windows are hidden meanwhile: winit destroys them in its
/// event loop, over by then, and they would stay until the process ends,
/// answering nothing (#560).
fn drive_asks() -> &'static DriveAsks {
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_exit() {
        DRIVE_ASKS.end_hiding(DRIVE_ASKS_AT_EXIT, hide_thread_windows);
    }
    static AT_EXIT: std::sync::Once = std::sync::Once::new();
    AT_EXIT.call_once(|| unsafe {
        atexit(at_exit);
    });
    &DRIVE_ASKS
}

/// Holds off the end of the process while the drives of this PC are asked
/// (see `DriveAsks`); `None` once the process is ending: they are not
/// asked. One that may be on the network is asked with `path_ask`, which
/// does not wait for it (#555).
pub fn drive_ask() -> Option<DriveAsk<'static>> {
    drive_asks().start()
}

/// Holds off the end of the process, as an ask of a drive does (see
/// `DriveAsks`), while work runs that must not be cut short: an update
/// putting the new executable in place, there being none between its two
/// renames (#560). `None` once the process is ending: the work is not
/// started.
pub fn hold_exit() -> Option<DriveAsk<'static>> {
    drive_asks().start()
}

/// Holds off the end of the process while `path` is asked (opened: its
/// kind, its items, its icon), as `drive_ask` does for a drive: off the UI
/// thread, a file or folder on Google Drive's drive asked as the process
/// ends leaves it behind just the same (#548). `None` once the process is
/// ending: `path` is not asked.
pub fn path_ask(path: &Path) -> Option<DriveAsk<'static>> {
    PathAsks::new(path).ask()
}

/// The asks of `path` one after another (the items of a folder, the steps
/// of a walk), each as `path_ask`: its drive is looked at once.
#[derive(Clone)]
pub struct PathAsks {
    asks: &'static DriveAsks,
    waited: bool,
    #[cfg(test)]
    paths: Vec<PathBuf>,
}

impl PathAsks {
    pub fn new(path: &Path) -> Self {
        Self::of_any(std::iter::once(path))
    }

    /// The asks of what touches any of `paths` (a job reading its sources
    /// and writing its target, the menu of items, a drop), one after
    /// another: held off as `path_ask` holds them off when any is on a
    /// drive of this PC (#555). Each drive is looked at once.
    pub fn of_any<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Self {
        Self::of_any_in(drive_asks(), paths)
    }

    /// `of_any`, as asks of `asks` (in tests, those of a process of the
    /// test's own).
    pub fn of_any_in<'a>(asks: &'static DriveAsks, paths: impl IntoIterator<Item = &'a Path>) -> Self {
        let mut looked = 0u32;
        let mut waited = false;
        #[cfg(test)]
        let mut all = Vec::new();
        for p in paths {
            #[cfg(test)]
            all.push(p.to_path_buf());
            waited = waited
                || drive_letter(p).is_some_and(|l| {
                    let bit = 1 << (l - b'A');
                    let first = looked & bit == 0;
                    looked |= bit;
                    first && letter_waited_for(l)
                });
        }
        Self {
            asks,
            waited,
            #[cfg(test)]
            paths: all,
        }
    }

    /// The next ask (see `path_ask`).
    pub fn ask(&self) -> Option<DriveAsk<'static>> {
        let ask = self.asks.start_if(self.waited);
        #[cfg(test)]
        if ask.is_some() {
            for p in &self.paths {
                wait_while_ask_held(p);
            }
        }
        ask
    }

    /// Whether the process is ending: nothing is asked any more.
    pub fn ending(&self) -> bool {
        self.asks.ending()
    }
}

/// Whether the end of the process waits for an ask of `path`: one on a
/// drive of this PC (`G:\`, `\\?\G:\`, `\\.\G:\`; Google Drive's among
/// them). One on the network (a share, `\\?\UNC\...`, a network drive) is
/// not waited for: a server that does not answer takes about 20 seconds
/// (#474), and its asks do not keep the process from ending. Only the kind
/// of the drive is asked, which opens nothing.
#[cfg(test)]
fn waited_for(path: &Path) -> bool {
    drive_letter(path).is_some_and(letter_waited_for)
}

/// The letter (upper case) of the drive `path` is on (`G:\`, `\\?\G:\`,
/// `\\.\G:\`), if on one.
fn drive_letter(path: &Path) -> Option<u8> {
    use std::path::{Component, Prefix};
    let Some(Component::Prefix(prefix)) = path.components().next() else { return None };
    let letter = match prefix.kind() {
        Prefix::Disk(l) | Prefix::VerbatimDisk(l) => l,
        Prefix::DeviceNS(ns) => match ns.as_encoded_bytes() {
            [l, b':'] => *l,
            _ => return None,
        },
        _ => return None,
    };
    letter.is_ascii_alphabetic().then(|| letter.to_ascii_uppercase())
}

/// `waited_for`, for the drive of `letter` (upper case).
fn letter_waited_for(letter: u8) -> bool {
    let root = [u16::from(letter), u16::from(b':'), u16::from(b'\\'), 0];
    unsafe { GetDriveTypeW(root.as_ptr()) != DRIVE_REMOTE }
}

/// Names whose asks wait in `path_ask` (held off the end of the process,
/// under way) while listed here, in tests, with how many wait.
#[cfg(test)]
static HELD_ASKS: std::sync::Mutex<Vec<(PathBuf, usize)>> = std::sync::Mutex::new(Vec::new());

/// The asks of `path` wait in `path_ask` until `release_asks`, in tests.
#[cfg(test)]
pub fn hold_asks(path: &Path) {
    HELD_ASKS.lock().unwrap_or_else(|e| e.into_inner()).push((path.to_path_buf(), 0));
}

#[cfg(test)]
pub fn release_asks(path: &Path) {
    HELD_ASKS.lock().unwrap_or_else(|e| e.into_inner()).retain(|(p, _)| p != path);
}

/// How many asks of `path` (held) wait in `path_ask`, held off the end of
/// the process, in tests.
#[cfg(test)]
pub fn asks_held(path: &Path) -> usize {
    HELD_ASKS.lock().unwrap_or_else(|e| e.into_inner()).iter().find(|(p, _)| p == path).map_or(0, |(_, n)| *n)
}

/// Whether `ask`, run on a thread, asks `path` with the end of the process
/// held off (#548), its asks held until then (or 5 seconds); what it gave.
#[cfg(test)]
pub fn held_off<T: Send + 'static>(path: &Path, ask: impl FnOnce() -> T + Send + 'static) -> (bool, T) {
    use std::time::{Duration, Instant};
    hold_asks(path);
    let asking = std::thread::spawn(ask);
    let start = Instant::now();
    while asks_held(path) == 0 && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(5));
    }
    let held = asks_held(path) > 0;
    release_asks(path);
    (held, asking.join().unwrap())
}

#[cfg(test)]
fn wait_while_ask_held(path: &Path) {
    let held = |by: isize| {
        let mut h = HELD_ASKS.lock().unwrap_or_else(|e| e.into_inner());
        let Some(e) = h.iter_mut().find(|(p, _)| p == path) else { return false };
        e.1 = e.1.saturating_add_signed(by);
        true
    };
    if !held(1) {
        return;
    }
    while held(0) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Waits for the drives being asked (and the work held, `hold_exit`) before
/// the process ends without returning from `main` (`std::process::exit`
/// does not wait).
pub fn end_drive_asks() {
    DRIVE_ASKS.end(DRIVE_ASKS_AT_EXIT);
}

/// The drives, each asked (its label and space) as `path_ask` asks: one on
/// the network is not waited for as the process ends (#555); none is once
/// it is ending.
pub fn list_drives() -> Vec<DriveInfo> {
    let mask = unsafe { GetLogicalDrives() };
    let mut out = Vec::new();
    for i in 0..26u32 {
        if mask & (1 << i) == 0 {
            continue;
        }
        let letter = (b'A' + i as u8) as char;
        let root = format!("{letter}:\\");
        let Some(_ask) = path_ask(Path::new(&root)) else { return Vec::new() };
        let w = wide(&root);
        let kind = kind_of(unsafe { GetDriveTypeW(w.as_ptr()) });
        let mut label_buf = [0u16; 261];
        let ok = unsafe {
            GetVolumeInformationW(
                w.as_ptr(),
                label_buf.as_mut_ptr(),
                label_buf.len() as u32,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                0,
            )
        };
        let label = if ok != 0 {
            from_wide_buf(&label_buf)
        } else {
            String::new()
        };
        let (mut free, mut total) = (0u64, 0u64);
        unsafe {
            GetDiskFreeSpaceExW(w.as_ptr(), &mut free, &mut total, null_mut());
        }
        out.push(DriveInfo {
            root: PathBuf::from(root),
            letter,
            label,
            kind,
            total,
            free,
        });
    }
    out
}

/// True while the primary mouse button is physically held down (the right
/// one when the buttons are swapped).
/// Top-level windows of the calling thread made by winit (the app's own
/// windows): the visible ones, and the hidden ones too if `hidden`.
#[cfg_attr(test, allow(dead_code))]
pub fn thread_windows(hidden: bool) -> Vec<isize> {
    thread_windows_of_class("Window Class").into_iter().filter(|(_, visible)| hidden || *visible).map(|(h, _)| h).collect()
}

/// Top-level windows of the calling thread whose class is `class` (winit's
/// windows are "Window Class"), each with whether it is visible.
pub fn thread_windows_of_class(class: &str) -> Vec<(isize, bool)> {
    use windows_sys::Win32::System::Threading::GetCurrentThreadId;
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumThreadWindows, GetClassNameW, IsWindowVisible};
    struct Found<'a> {
        class: &'a str,
        windows: Vec<(isize, bool)>,
    }
    unsafe extern "system" fn each(h: windows_sys::Win32::Foundation::HWND, l: windows_sys::Win32::Foundation::LPARAM) -> i32 {
        let found = &mut *(l as *mut Found);
        let mut buf = [0u16; 64];
        let n = GetClassNameW(h, buf.as_mut_ptr(), 64);
        if String::from_utf16_lossy(&buf[..n.max(0) as usize]) == found.class {
            found.windows.push((h as isize, IsWindowVisible(h) != 0));
        }
        1
    }
    let mut found = Found { class, windows: Vec::new() };
    unsafe {
        EnumThreadWindows(GetCurrentThreadId(), Some(each), &mut found as *mut Found as isize);
    }
    found.windows
}

/// Hides the app's own windows (`thread_windows`), as when it ends while
/// it still has to wait.
pub fn hide_thread_windows() {
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_HIDE};
    for h in thread_windows(false) {
        unsafe {
            ShowWindow(h as _, SW_HIDE);
        }
    }
}

/// The top-most visible window at a screen point (physical pixels),
/// skipping `skip`; 0 when there is none.
#[cfg_attr(test, allow(dead_code))]
pub fn top_window_at(x: i32, y: i32, skip: isize) -> isize {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetTopWindow, GetWindow, GetWindowLongW, GetWindowRect, IsIconic, IsWindowVisible, GWL_EXSTYLE, GW_HWNDNEXT, WS_EX_TRANSPARENT};
    unsafe {
        let mut h = GetTopWindow(std::ptr::null_mut());
        while !h.is_null() {
            let mut cloaked: u32 = 0;
            DwmGetWindowAttribute(h, DWMWA_CLOAKED as u32, &mut cloaked as *mut _ as *mut _, 4);
            let ex = GetWindowLongW(h, GWL_EXSTYLE) as u32;
            if h as isize != skip && IsWindowVisible(h) != 0 && IsIconic(h) == 0 && cloaked == 0 && ex & WS_EX_TRANSPARENT == 0 {
                let mut r = RECT { left: 0, top: 0, right: 0, bottom: 0 };
                if GetWindowRect(h, &mut r) != 0 && x >= r.left && x < r.right && y >= r.top && y < r.bottom {
                    return h as isize;
                }
            }
            h = GetWindow(h, GW_HWNDNEXT);
        }
    }
    0
}

/// Whether a window has been made see-through (`set_window_alpha` below 255).
pub fn is_see_through(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetLayeredWindowAttributes, GetWindowLongW, GWL_EXSTYLE, WS_EX_LAYERED};
    unsafe {
        if GetWindowLongW(hwnd as _, GWL_EXSTYLE) as u32 & WS_EX_LAYERED == 0 {
            return false;
        }
        let mut alpha: u8 = 255;
        let mut flags = 0;
        GetLayeredWindowAttributes(hwnd as _, std::ptr::null_mut(), &mut alpha, &mut flags) != 0 && alpha < 255
    }
}

/// Sets how opaque a window is (0 = see-through, 255 = normal).
pub fn set_window_alpha(hwnd: isize, alpha: u8) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongW, SetLayeredWindowAttributes, SetWindowLongW, GWL_EXSTYLE, LWA_ALPHA, WS_EX_LAYERED};
    unsafe {
        let ex = GetWindowLongW(hwnd as _, GWL_EXSTYLE) as u32;
        if alpha == 255 {
            if ex & WS_EX_LAYERED != 0 {
                SetWindowLongW(hwnd as _, GWL_EXSTYLE, (ex & !WS_EX_LAYERED) as i32);
            }
        } else {
            if ex & WS_EX_LAYERED == 0 {
                SetWindowLongW(hwnd as _, GWL_EXSTYLE, (ex | WS_EX_LAYERED) as i32);
            }
            SetLayeredWindowAttributes(hwnd as _, 0, alpha, LWA_ALPHA);
        }
    }
}

/// A window's rectangle on the screen (physical pixels): left, top, right, bottom.
pub fn window_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    let mut r = windows_sys::Win32::Foundation::RECT { left: 0, top: 0, right: 0, bottom: 0 };
    (hwnd != 0 && unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetWindowRect(hwnd as _, &mut r) } != 0).then_some((r.left, r.top, r.right, r.bottom))
}

/// A screen point (physical pixels) in a window's client coordinates.
#[cfg_attr(test, allow(dead_code))]
pub fn screen_to_client(hwnd: isize, x: i32, y: i32) -> (i32, i32) {
    let mut p = POINT { x, y };
    unsafe {
        windows_sys::Win32::Graphics::Gdi::ScreenToClient(hwnd as _, &mut p);
    }
    (p.x, p.y)
}

/// Pixels per point of the primary monitor: what egui turns the position
/// of a window to create into pixels by.
pub fn primary_scale() -> f32 {
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTOPRIMARY};
    use windows_sys::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};
    let (mut x, mut y) = (96u32, 96u32);
    let ok = unsafe { GetDpiForMonitor(MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY), MDT_EFFECTIVE_DPI, &mut x, &mut y) } == 0;
    if ok && x > 0 {
        x as f32 / 96.0
    } else {
        1.0
    }
}

/// Whether a window at `pos` (pixels) with `size` (points) would show on a
/// monitor: the middle of its title bar must be on one.
pub fn on_a_monitor(pos: [i32; 2], size: [f32; 2]) -> bool {
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromPoint, MONITOR_DEFAULTTONULL};
    let scale = primary_scale();
    let x = pos[0] as f32 + size[0] / 2.0 * scale;
    let y = pos[1] as f32 + 10.0 * scale;
    unsafe { !MonitorFromPoint(POINT { x: x as i32, y: y as i32 }, MONITOR_DEFAULTTONULL).is_null() }
}

/// Where a window goes back to when neither maximized nor minimized (its
/// rectangle on the screen, physical pixels: left, top, right, bottom), and
/// whether it is maximized (or goes back to that from minimized).
pub fn normal_place(hwnd: isize) -> Option<((i32, i32, i32, i32), bool)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, IsIconic, IsZoomed, WINDOWPLACEMENT, WPF_RESTORETOMAXIMIZED};
    if hwnd == 0 {
        return None;
    }
    let (zoomed, iconic) = unsafe { (IsZoomed(hwnd as _) != 0, IsIconic(hwnd as _) != 0) };
    if !zoomed && !iconic {
        return window_rect(hwnd).map(|r| (r, false));
    }
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(hwnd as _, &mut wp) } == 0 {
        return None;
    }
    let (dx, dy) = workspace_offset(hwnd);
    let r = wp.rcNormalPosition;
    Some(((r.left + dx, r.top + dy, r.right + dx, r.bottom + dy), zoomed || wp.flags & WPF_RESTORETOMAXIMIZED != 0))
}

/// Puts a window where it goes back to (`rect`, as `normal_place` gives
/// it), maximized there if `maximized`: shown (from minimized too) and not
/// activated, unless maximized. Moved onto a monitor of another scale, the
/// window is resized for it (winit keeps its size in points): then it is
/// put there once more.
pub fn put_window(hwnd: isize, rect: (i32, i32, i32, i32), maximized: bool) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, SetWindowPlacement, ShowWindow, SW_MAXIMIZE, SW_SHOWNOACTIVATE, WINDOWPLACEMENT};
    if hwnd == 0 {
        return;
    }
    for _ in 0..2 {
        if normal_place(hwnd) == Some((rect, false)) {
            break;
        }
        let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if unsafe { GetWindowPlacement(hwnd as _, &mut wp) } == 0 {
            return;
        }
        let (dx, dy) = workspace_offset(hwnd);
        wp.rcNormalPosition = RECT { left: rect.0 - dx, top: rect.1 - dy, right: rect.2 - dx, bottom: rect.3 - dy };
        wp.showCmd = SW_SHOWNOACTIVATE as u32;
        wp.flags = 0;
        unsafe {
            SetWindowPlacement(hwnd as _, &wp);
        }
    }
    if maximized {
        unsafe {
            ShowWindow(hwnd as _, SW_MAXIMIZE);
        }
    }
}

/// Whether a window is at the size the user gave it: neither minimized,
/// maximized nor snapped beside others (snapped, it is of another size than
/// the one it goes back to; the places may differ by the taskbar's part).
pub fn sized_freely(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsZoomed};
    if hwnd == 0 || unsafe { IsZoomed(hwnd as _) != 0 || IsIconic(hwnd as _) != 0 } {
        return false;
    }
    let size = |r: (i32, i32, i32, i32)| (r.2 - r.0, r.3 - r.1);
    matches!((window_rect(hwnd), normal_rect(hwnd)), (Some(now), Some(back)) if size(now) == size(back))
}

/// Whether a window is maximized (not minimized from it).
pub fn is_maximized(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{IsIconic, IsZoomed};
    hwnd != 0 && unsafe { IsZoomed(hwnd as _) != 0 && IsIconic(hwnd as _) == 0 }
}

/// Changes where a window goes back to (`rect`, as `normal_place` gives
/// it) and nothing else: maximized, it stays so.
pub fn set_normal_rect(hwnd: isize, rect: (i32, i32, i32, i32)) {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, SetWindowPlacement, WINDOWPLACEMENT};
    if hwnd == 0 {
        return;
    }
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(hwnd as _, &mut wp) } == 0 {
        return;
    }
    let (dx, dy) = workspace_offset(hwnd);
    wp.rcNormalPosition = RECT { left: rect.0 - dx, top: rect.1 - dy, right: rect.2 - dx, bottom: rect.3 - dy };
    unsafe {
        SetWindowPlacement(hwnd as _, &wp);
    }
}

/// The work area (pixels: left, top, right, bottom) of the monitor a
/// window is mostly on: the monitor but the taskbar.
pub fn work_area(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    monitor_info(hwnd).map(|mi| (mi.rcWork.left, mi.rcWork.top, mi.rcWork.right, mi.rcWork.bottom))
}

fn monitor_info(hwnd: isize) -> Option<windows_sys::Win32::Graphics::Gdi::MONITORINFO> {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    if hwnd == 0 {
        return None;
    }
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    (unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST), &mut mi) } != 0).then_some(mi)
}

/// Moves and sizes a window to `rect` (pixels: left, top, right, bottom),
/// not activating it nor changing its place among the windows; then where
/// it is (Windows keeps it from going under its least size).
pub fn set_window_rect(hwnd: isize, rect: (i32, i32, i32, i32)) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};
    if hwnd == 0 {
        return None;
    }
    unsafe {
        SetWindowPos(hwnd as _, std::ptr::null_mut(), rect.0, rect.1, rect.2 - rect.0, rect.3 - rect.1, SWP_NOZORDER | SWP_NOACTIVATE);
    }
    window_rect(hwnd)
}

/// The rectangle of a window's placement (where it goes back to when
/// maximized, minimized or snapped beside others), on the screen.
fn normal_rect(hwnd: isize) -> Option<(i32, i32, i32, i32)> {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowPlacement, WINDOWPLACEMENT};
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(hwnd as _, &mut wp) } == 0 {
        return None;
    }
    let (dx, dy) = workspace_offset(hwnd);
    let r = wp.rcNormalPosition;
    Some((r.left + dx, r.top + dy, r.right + dx, r.bottom + dy))
}

/// What turns a window's workspace coordinates (those of its placement)
/// into screen ones: the part of its monitor taken by the taskbar on the
/// left or top.
fn workspace_offset(hwnd: isize) -> (i32, i32) {
    use windows_sys::Win32::Graphics::Gdi::{GetMonitorInfoW, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST};
    let mut mi: MONITORINFO = unsafe { std::mem::zeroed() };
    mi.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
    if unsafe { GetMonitorInfoW(MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONEAREST), &mut mi) } != 0 {
        (mi.rcWork.left - mi.rcMonitor.left, mi.rcWork.top - mi.rcMonitor.top)
    } else {
        (0, 0)
    }
}

/// Where a maximized window goes back to its own size to follow the
/// pointer `at`, with what was under the pointer still under it: the
/// pointer `from` (pixels, from the left of the maximized window's client
/// area, out of `width`) as far from its left as before (tabs are put from
/// the left, not by the width), and `down` from its top as before (within
/// it). Past its own width, as Windows puts one whose title bar is
/// dragged: as far across it, in proportion. The top-left corner (pixels)
/// for a window of `size` (pixels).
fn restored_under(at: (i32, i32), from: i32, width: i32, down: i32, size: (i32, i32)) -> (i32, i32) {
    let x = if (0..size.0).contains(&from) {
        from
    } else {
        ((from as f32 / width.max(1) as f32).clamp(0.0, 1.0) * size.0 as f32).round() as i32
    };
    (at.0 - x, at.1 - down.clamp(0, (size.1 - 1).max(0)))
}

/// Takes a maximized window, or one snapped beside others (neither
/// maximized nor where it goes back to), back to its own size to follow the
/// pointer `at` (pixels), as Windows does when its title bar is dragged,
/// with what was under the pointer still under it where it fits (see
/// `restored_under`); the pointer is then `grab` (points, as for
/// `follow_pointer`) from its top-left corner. None: neither (left as it
/// is).
pub fn restore_to_follow(hwnd: isize, at: (i32, i32), zoom: f32) -> Option<[f32; 2]> {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClientRect, GetWindowPlacement, IsIconic, IsZoomed, SetWindowPlacement, SW_SHOWNOACTIVATE, WINDOWPLACEMENT};
    if hwnd == 0 || unsafe { IsIconic(hwnd as _) } != 0 {
        return None;
    }
    let zoomed = unsafe { IsZoomed(hwnd as _) } != 0;
    // Snapped, it is of another size than the one it goes back to (the
    // sizes compared: the places may differ by the taskbar's part).
    let size = |r: (i32, i32, i32, i32)| (r.2 - r.0, r.3 - r.1);
    let goes_back = normal_rect(hwnd)?;
    if !zoomed && window_rect(hwnd).map(size) == Some(size(goes_back)) {
        return None;
    }
    // Where the pointer is in the maximized window's client area (what is
    // drawn: the window itself may reach past the monitor).
    let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
    let mut o = POINT { x: 0, y: 0 };
    if unsafe { GetClientRect(hwnd as _, &mut c) == 0 || ClientToScreen(hwnd as _, &mut o) == 0 } {
        return None;
    }
    let mut wp: WINDOWPLACEMENT = unsafe { std::mem::zeroed() };
    wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
    if unsafe { GetWindowPlacement(hwnd as _, &mut wp) } == 0 {
        return None;
    }
    // Put where it goes back to at once, so it is not seen there first.
    let r = wp.rcNormalPosition;
    let size = (r.right - r.left, r.bottom - r.top);
    let (left, top) = restored_under(at, at.0 - o.x, c.right - c.left, at.1 - o.y, size);
    let (dx, dy) = workspace_offset(hwnd);
    wp.rcNormalPosition = RECT { left: left - dx, top: top - dy, right: left - dx + size.0, bottom: top - dy + size.1 };
    // Not activated by it: it stays as it is (active, as pressed).
    wp.showCmd = SW_SHOWNOACTIVATE as u32;
    wp.flags = 0;
    unsafe {
        SetWindowPlacement(hwnd as _, &wp);
    }
    let (l, t, _, _) = window_rect(hwnd)?;
    let dpi = unsafe { GetDpiForWindow(hwnd as _) };
    let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 } * zoom;
    Some([(at.0 - l) as f32 / scale, (at.1 - t) as f32 / scale])
}

/// Maximizes a hidden window on the monitor it is on, and keeps it hidden
/// until `let_show`. Windows shows a hidden window it maximizes
/// (`ShowWindow(SW_MAXIMIZE)`), and winit, which hides it again at once,
/// does so to a maximized window each time it changes its flags while the
/// window is hidden: a moment on the screen before it has been drawn. Until
/// `let_show`, the window is kept from showing by taking the showing out of
/// each change of its place (`WM_WINDOWPOSCHANGING`).
pub fn maximize_hidden(hwnd: isize) {
    use windows_sys::Win32::UI::Shell::SetWindowSubclass;
    use windows_sys::Win32::UI::WindowsAndMessaging::{ShowWindow, SW_MAXIMIZE};
    if hwnd == 0 {
        return;
    }
    unsafe {
        if SetWindowSubclass(hwnd as _, Some(keep_hidden), KEEP_HIDDEN, 0) != 0 {
            ShowWindow(hwnd as _, SW_MAXIMIZE);
        }
    }
}

/// Lets a window kept hidden by `maximize_hidden` show again (nothing for
/// any other window).
pub fn let_show(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            windows_sys::Win32::UI::Shell::RemoveWindowSubclass(hwnd as _, Some(keep_hidden), KEEP_HIDDEN);
        }
    }
}

/// The id of `keep_hidden` among a window's subclasses.
const KEEP_HIDDEN: usize = 0x4652_4b48;

unsafe extern "system" fn keep_hidden(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SWP_SHOWWINDOW, WINDOWPOS, WM_WINDOWPOSCHANGING};
    if msg == WM_WINDOWPOSCHANGING && lparam != 0 {
        let pos = &mut *(lparam as *mut WINDOWPOS);
        pos.flags &= !SWP_SHOWWINDOW;
    }
    windows_sys::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Has a window other than the main one cancel a drag of the left button by
/// another button, as the main one does in `raw_input_hook` (eframe calls it
/// for the main window only): while `set_left_drag` says something is
/// dragged, another button pressed asks to cancel it (`take_drag_cancel`,
/// and in the window, `take_drag_cancel_in`) and is dropped, and so is its
/// release, or the window's egui would take them for a click on what is
/// under the pointer. Until the left button is let go, the other buttons
/// stay dropped. Escape cancels a drag FileR keeps itself (`ours`: a tab,
/// files over another window) and is dropped too. The window keeps the
/// mouse until the buttons dropped are let go: winit, not told of their
/// press, lets it go with the left button, and their release would go to
/// the window under the pointer, maybe another app's.
pub fn cancel_drags_by_buttons(hwnd: isize) {
    if hwnd != 0 {
        unsafe {
            windows_sys::Win32::UI::Shell::SetWindowSubclass(hwnd as _, Some(drop_other_buttons), DROP_OTHER_BUTTONS, 0);
        }
    }
}

/// What the left button drags, told each frame for `drop_other_buttons`:
/// anything (`live`), and a drag FileR keeps itself (`ours`).
pub fn set_left_drag(live: bool, ours: bool) {
    LEFT_DRAG.with(|d| d.set((live, ours)));
}

/// As last told by `set_left_drag`.
pub fn left_drag() -> (bool, bool) {
    LEFT_DRAG.with(|d| d.get())
}

/// Whether a window asked to cancel the drag since last asked.
pub fn take_drag_cancel() -> bool {
    DRAG_CANCEL.with(|c| c.replace(false))
}

/// Whether window `hwnd` asked to cancel the drag since last asked for it:
/// egui's drag is the window's, stopped only by the window's own context.
pub fn take_drag_cancel_in(hwnd: isize) -> bool {
    hwnd != 0 && DRAG_CANCEL_IN.with(|c| c.get() == hwnd && c.replace(0) == hwnd)
}

/// The id of `drop_other_buttons` among a window's subclasses.
const DROP_OTHER_BUTTONS: usize = 0x4652_4442;

thread_local! {
    static LEFT_DRAG: std::cell::Cell<(bool, bool)> = const { std::cell::Cell::new((false, false)) };
    static DRAG_CANCEL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The window that asked to cancel the drag.
    static DRAG_CANCEL_IN: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
    /// Cancelled with the left button still held.
    static DRAG_CANCELLED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The buttons whose press was dropped, so is their release.
    static DROPPED_BUTTONS: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

/// Asks to cancel the drag from window `hwnd` (`left`: the left button
/// still held), and has it drawn for that.
unsafe fn ask_drag_cancel(hwnd: windows_sys::Win32::Foundation::HWND, left: bool) {
    DRAG_CANCEL.with(|c| c.set(true));
    DRAG_CANCEL_IN.with(|c| c.set(hwnd as isize));
    DRAG_CANCELLED.with(|c| c.set(left));
    windows_sys::Win32::Graphics::Gdi::InvalidateRect(hwnd, std::ptr::null(), 0);
}

unsafe extern "system" fn drop_other_buttons(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, GetKeyState, ReleaseCapture, SetCapture, VK_ESCAPE, VK_LBUTTON};
    use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass};
    use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CAPTURECHANGED, WM_KEYDOWN, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDBLCLK, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_NCDESTROY, WM_RBUTTONDBLCLK, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDBLCLK, WM_XBUTTONDOWN, WM_XBUTTONUP, XBUTTON2};
    // In a mouse message's wparam: the left button held, and any button.
    const MK_LBUTTON: usize = 0x01;
    const MK_BUTTONS: usize = 0x01 | 0x02 | 0x10 | 0x20 | 0x40;
    let button = match msg {
        WM_RBUTTONDOWN | WM_RBUTTONDBLCLK | WM_RBUTTONUP => Some(1u8),
        WM_MBUTTONDOWN | WM_MBUTTONDBLCLK | WM_MBUTTONUP => Some(2),
        WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP => Some(if (wparam >> 16) & 0xffff == XBUTTON2 as usize { 8 } else { 4 }),
        _ => None,
    };
    // Dropped: XBUTTON messages are answered TRUE, the others 0.
    let dropped = if matches!(msg, WM_XBUTTONDOWN | WM_XBUTTONDBLCLK | WM_XBUTTONUP) { 1 } else { 0 };
    let (live, ours) = left_drag();
    match msg {
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(drop_other_buttons), DROP_OTHER_BUTTONS);
        }
        WM_LBUTTONDOWN => DRAG_CANCELLED.with(|c| c.set(false)),
        WM_LBUTTONUP => {
            DRAG_CANCELLED.with(|c| c.set(false));
            // winit lets the mouse go here, the buttons dropped still held.
            let r = DefSubclassProc(hwnd, msg, wparam, lparam);
            if DROPPED_BUTTONS.with(|d| d.get()) != 0 {
                SetCapture(hwnd);
            }
            return r;
        }
        // Taken by another window: the release goes there.
        WM_CAPTURECHANGED if lparam != 0 && lparam != hwnd as isize => DROPPED_BUTTONS.with(|d| d.set(0)),
        WM_KEYDOWN if wparam == VK_ESCAPE as usize && ours => {
            ask_drag_cancel(hwnd, GetKeyState(VK_LBUTTON as i32) < 0);
            return 0;
        }
        _ => {}
    }
    if let Some(bit) = button {
        let left = wparam & MK_LBUTTON != 0;
        let cancelled = DRAG_CANCELLED.with(|c| {
            if !left {
                c.set(false);
            }
            c.get()
        });
        let active = left && (live || cancelled);
        let pressed = !matches!(msg, WM_RBUTTONUP | WM_MBUTTONUP | WM_XBUTTONUP);
        if pressed && active {
            DROPPED_BUTTONS.with(|d| d.set(d.get() | bit));
            ask_drag_cancel(hwnd, left);
            return dropped;
        }
        if pressed {
            DROPPED_BUTTONS.with(|d| d.set(d.get() & !bit));
        } else if DROPPED_BUTTONS.with(|d| d.get() & bit != 0) {
            let rest = DROPPED_BUTTONS.with(|d| {
                d.set(d.get() & !bit);
                d.get()
            });
            // The last one let go, no button held: the mouse kept for it
            // is let go.
            if rest == 0 && wparam & MK_BUTTONS == 0 && GetCapture() == hwnd {
                ReleaseCapture();
            }
            return dropped;
        } else if active {
            // Held from before the drag: let go, it cancels the drag.
            ask_drag_cancel(hwnd, left);
        }
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Moves a hidden window's top-left corner to `at` (pixels), keeping it
/// hidden. Moved onto a monitor of another scale, the window is resized
/// for it (winit keeps its size in points), and may be moved again: then it
/// is moved once more.
pub fn place_hidden(hwnd: isize, at: [i32; 2]) {
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER};
    if hwnd == 0 {
        return;
    }
    for _ in 0..2 {
        if window_rect(hwnd).is_some_and(|(l, t, _, _)| [l, t] == at) {
            break;
        }
        unsafe {
            SetWindowPos(hwnd as _, std::ptr::null_mut(), at[0], at[1], 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// Moves a window so that the pointer is `grab` from its top-left corner:
/// `grab` in points, turned into pixels by `zoom` and the scale of the
/// monitor the window is on. A move onto a monitor of another scale changes
/// that scale, and winit then moves the window where Windows suggests (see
/// WM_DPICHANGED): the window is moved once more at once, by the new scale,
/// before it is drawn there.
pub fn follow_pointer(hwnd: isize, grab: [f32; 2], zoom: f32) {
    use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOSIZE, SWP_NOZORDER};
    if hwnd == 0 {
        return;
    }
    let (x, y) = cursor_pos();
    for _ in 0..2 {
        let dpi = unsafe { GetDpiForWindow(hwnd as _) };
        let scale = if dpi > 0 { dpi as f32 / 96.0 } else { 1.0 } * zoom;
        let at = [x - (grab[0] * scale).round() as i32, y - (grab[1] * scale).round() as i32];
        if window_rect(hwnd).is_some_and(|(l, t, _, _)| [l, t] == at) {
            break;
        }
        unsafe {
            SetWindowPos(hwnd as _, std::ptr::null_mut(), at[0], at[1], 0, 0, SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
}

/// The shell's name for a kind of file ("テキスト ドキュメント") by its
/// extension, or for folders. Taken from the registry by name only
/// (SHGFI_USEFILEATTRIBUTES): the file is not opened and no shell extension
/// is loaded. Remembered per extension.
pub fn shell_type_name(ext: &str, dir: bool) -> Option<String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_TYPENAME, SHGFI_USEFILEATTRIBUTES};
    static CACHE: OnceLock<Mutex<HashMap<(String, bool), Option<String>>>> = OnceLock::new();
    let key = (ext.to_lowercase(), dir);
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&key).cloned()) {
        return v;
    }
    let name = if dir { "folder".to_string() } else if ext.is_empty() { "file".to_string() } else { format!("file.{ext}") };
    let w = wide(&name);
    let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
    let attr = if dir { FILE_ATTRIBUTE_DIRECTORY } else { FILE_ATTRIBUTE_NORMAL };
    let ok = unsafe { SHGetFileInfoW(w.as_ptr(), attr, &mut info, std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_TYPENAME | SHGFI_USEFILEATTRIBUTES) } != 0;
    let t = &info.szTypeName;
    let text = String::from_utf16_lossy(&t[..t.iter().position(|c| *c == 0).unwrap_or(t.len())]);
    let v = (ok && !text.trim().is_empty()).then_some(text);
    if let Ok(mut c) = cache.lock() {
        c.insert(key, v.clone());
    }
    v
}

/// The cursor position on the screen, in physical pixels.
pub fn cursor_pos() -> (i32, i32) {
    let mut p = POINT { x: 0, y: 0 };
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::GetCursorPos(&mut p);
    }
    (p.x, p.y)
}

/// Sends the mouse input to the window until the button is released
/// (also outside it).
pub fn capture_mouse(hwnd: isize) {
    unsafe {
        windows_sys::Win32::UI::Input::KeyboardAndMouse::SetCapture(hwnd as _);
    }
}

/// Lets the left button go in window `hwnd` as its egui sees it, when the
/// release went elsewhere (Windows' drag and drop takes it): for a window
/// other than the main one, whose input FileR cannot touch (eframe gives
/// `raw_input_hook` for the main window only). Posted to the window for
/// winit to pass on, after a move to where the pointer is now: winit hands
/// a button to egui only at a known position, and the pointer may have
/// left the window. Moved there by way of a point next to it: winit passes
/// on no move to where it last saw the pointer, which egui may have
/// forgotten since (the pointer left the window).
pub fn post_left_release(hwnd: isize) {
    use windows_sys::Win32::Graphics::Gdi::ScreenToClient;
    use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_LBUTTONUP, WM_MOUSEMOVE};
    if hwnd == 0 {
        return;
    }
    let (x, y) = cursor_pos();
    let mut p = POINT { x, y };
    unsafe {
        ScreenToClient(hwnd as _, &mut p);
    }
    let at = |x: i32| ((p.y as u16 as u32) << 16 | x as u16 as u32) as isize;
    unsafe {
        PostMessageW(hwnd as _, WM_MOUSEMOVE, 0, at(p.x + 1));
        PostMessageW(hwnd as _, WM_MOUSEMOVE, 0, at(p.x));
        PostMessageW(hwnd as _, WM_LBUTTONUP, 0, at(p.x));
    }
}

#[cfg(test)]
thread_local! {
    /// The left button as a test holds it (`None`: as the mouse does), for
    /// a drag that leaves the window, which goes on only with the button
    /// held, carried on without pressing the user's mouse.
    pub static TEST_PRIMARY_DOWN: std::cell::Cell<Option<bool>> = const { std::cell::Cell::new(None) };
}

pub fn primary_button_down() -> bool {
    #[cfg(test)]
    if let Some(down) = TEST_PRIMARY_DOWN.with(std::cell::Cell::get) {
        return down;
    }
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};
    let swapped = unsafe { GetSystemMetrics(SM_SWAPBUTTON) } != 0;
    key_down(if swapped { 0x02 } else { 0x01 })
}

/// True while the given virtual key is physically held down.
pub fn key_down(vk: i32) -> bool {
    (unsafe { GetAsyncKeyState(vk) } as u16) & 0x8000 != 0
}

/// Hands `bytes` to the open clipboard as `format`. The clipboard owns the
/// memory once it has taken it; memory it refused is freed here.
unsafe fn put_on_clipboard(format: u32, bytes: &[u8]) -> bool {
    let Some(h) = crate::win::global_from_bytes(bytes) else { return false };
    if SetClipboardData(format, (*h).0).is_null() {
        return false;
    }
    crate::win::hand_over(h);
    true
}

fn drop_effect_format() -> u32 {
    let name = wide("Preferred DropEffect");
    unsafe { RegisterClipboardFormatW(name.as_ptr()) }
}

#[cfg(test)]
thread_local! {
    /// The system clipboard as a test sees it: the files on it and whether
    /// they were cut. Its own, so that tests neither read the user's nor
    /// write over it as they run.
    pub static TEST_CLIPBOARD: std::cell::RefCell<Option<(Vec<PathBuf>, bool)>> = const { std::cell::RefCell::new(None) };
}

/// `change` made to the test's clipboard (see `TEST_CLIPBOARD`): what it
/// gives is what the call on the system clipboard returns.
#[cfg(test)]
fn on_test_clipboard<T>(change: impl FnOnce(&mut Option<(Vec<PathBuf>, bool)>) -> T) -> Option<T> {
    Some(TEST_CLIPBOARD.with(|c| change(&mut c.borrow_mut())))
}

/// Puts files on the system clipboard (CF_HDROP) so they can be pasted in
/// Explorer and other apps. `cut` marks them as a move. False: the files
/// are not on it (another app holds the clipboard, or it refused them).
pub fn clipboard_set_files(paths: &[PathBuf], cut: bool) -> bool {
    #[cfg(test)]
    if let Some(put) = on_test_clipboard(|c| *c = Some((paths.to_vec(), cut))).map(|()| true) {
        return put;
    }
    let mut list: Vec<u16> = Vec::new();
    for p in paths {
        list.extend(p.as_os_str().encode_wide());
        list.push(0);
    }
    list.push(0);

    let header = std::mem::size_of::<DROPFILES>();
    let mut hdrop = vec![0u8; header + list.len() * 2];
    let df = DROPFILES {
        pFiles: header as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: 0,
        fWide: 1,
    };
    unsafe {
        std::ptr::write_unaligned(hdrop.as_mut_ptr() as *mut DROPFILES, df);
        std::ptr::copy_nonoverlapping(
            list.as_ptr() as *const u8,
            hdrop.as_mut_ptr().add(header),
            list.len() * 2,
        );
    }

    let effect: u32 = if cut { 2 } else { 5 };
    let text: Vec<u16> = paths
        .iter()
        .map(|p| p.display().to_string())
        .collect::<Vec<_>>()
        .join("\r\n")
        .encode_utf16()
        .chain(Some(0))
        .collect();
    let text_bytes: Vec<u8> = text.iter().flat_map(|c| c.to_le_bytes()).collect();

    unsafe {
        if !open_clipboard() {
            return false;
        }
        let ok = EmptyClipboard() != 0
            && put_on_clipboard(CF_HDROP as u32, &hdrop)
            && put_on_clipboard(drop_effect_format(), &effect.to_le_bytes());
        if ok {
            put_on_clipboard(CF_UNICODETEXT as u32, &text_bytes);
        }
        CloseClipboard();
        ok
    }
}

/// Opens the clipboard, which another app may hold for a moment: tried
/// for up to about 200 ms. True: it is open, to be closed by the caller.
unsafe fn open_clipboard() -> bool {
    for _ in 0..10 {
        if OpenClipboard(null_mut()) != 0 {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    false
}

/// Empties the system clipboard: what was copied before is pasted no more
/// in FileR nor elsewhere. False: another app holds it.
pub fn clipboard_clear() -> bool {
    #[cfg(test)]
    if let Some(cleared) = on_test_clipboard(|c| *c = None).map(|()| true) {
        return cleared;
    }
    unsafe {
        if !open_clipboard() {
            return false;
        }
        let ok = EmptyClipboard() != 0;
        CloseClipboard();
        ok
    }
}

/// Text on the system clipboard.
pub fn clipboard_get_text() -> Option<String> {
    unsafe {
        if IsClipboardFormatAvailable(CF_UNICODETEXT) == 0 || OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_UNICODETEXT);
        let text = Locked::new(windows::Win32::Foundation::HGLOBAL(h)).map(|l| text_of(l.bytes()));
        CloseClipboard();
        text
    }
}

/// The text in clipboard memory: up to its nul, or its end when another
/// program put it there without one.
fn text_of(bytes: &[u8]) -> String {
    let units: Vec<u16> = (0..bytes.len() / 2).map(|i| u16::from_le_bytes([bytes[2 * i], bytes[2 * i + 1]])).take_while(|c| *c != 0).collect();
    String::from_utf16_lossy(&units)
}

/// Whether a "Preferred DropEffect" marks the files as cut (moved, not
/// copied); not when it is too short to hold one.
fn cut_of(bytes: &[u8]) -> bool {
    let Some(v) = bytes.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) else { return false };
    v & 2 != 0 && v & 1 == 0
}

/// Files currently on the system clipboard and whether they were cut.
pub fn clipboard_get_files() -> Option<(Vec<PathBuf>, bool)> {
    #[cfg(test)]
    if let Some(on) = on_test_clipboard(|c| c.clone()) {
        return on;
    }
    unsafe {
        if IsClipboardFormatAvailable(CF_HDROP) == 0 {
            return None;
        }
        if OpenClipboard(null_mut()) == 0 {
            return None;
        }
        let h = GetClipboardData(CF_HDROP);
        if h.is_null() {
            CloseClipboard();
            return None;
        }
        let count = DragQueryFileW(h, u32::MAX, null_mut(), 0);
        let mut paths = Vec::with_capacity(count as usize);
        for i in 0..count {
            let len = DragQueryFileW(h, i, null_mut(), 0);
            let mut buf = vec![0u16; len as usize + 1];
            DragQueryFileW(h, i, buf.as_mut_ptr(), len + 1);
            paths.push(PathBuf::from(OsString::from_wide(&buf[..len as usize])));
        }
        let mut cut = false;
        let he = GetClipboardData(drop_effect_format());
        if let Some(l) = Locked::new(windows::Win32::Foundation::HGLOBAL(he)) {
            cut = cut_of(l.bytes());
        }
        CloseClipboard();
        Some((paths, cut))
    }
}

/// A hidden window dropping the other buttons as FileR's windows other than
/// the main one do (`cancel_drags_by_buttons`), for tests: `send` tells
/// whether a message got past it, to the window behind.
#[cfg(test)]
pub struct ButtonTestWindow(pub isize);

#[cfg(test)]
impl ButtonTestWindow {
    pub fn new() -> Self {
        use windows_sys::Win32::UI::Shell::SetWindowSubclass;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_OVERLAPPEDWINDOW};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe { CreateWindowExW(0, class.as_ptr(), null(), WS_OVERLAPPEDWINDOW, 120, 80, 640, 400, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        unsafe {
            SetWindowSubclass(hwnd as _, Some(Self::behind), 1, 0);
        }
        cancel_drags_by_buttons(hwnd);
        Self(hwnd)
    }

    /// Sends `msg` (`left`: with the left button held), true if it got
    /// past.
    pub fn send(&self, msg: u32, left: bool) -> bool {
        self.send_raw(msg, left as usize, 0)
    }

    /// Sends `msg` as it is, true if it got past (not counting the
    /// messages it brings about).
    pub fn send_raw(&self, msg: u32, wparam: usize, lparam: isize) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::SendMessageW;
        BEHIND.with(|b| b.set(None));
        unsafe {
            SendMessageW(self.0 as _, msg, wparam, lparam);
        }
        BEHIND.with(|b| b.get()) == Some(msg)
    }

    /// Sends an X button's message (`second`: the second X button).
    pub fn send_x(&self, msg: u32, second: bool, left: bool) -> bool {
        let x = if second { 2usize } else { 1 };
        self.send_raw(msg, (x << 16) | left as usize, 0)
    }

    unsafe extern "system" fn behind(hwnd: windows_sys::Win32::Foundation::HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::WM_NCDESTROY;
        if msg == WM_NCDESTROY {
            windows_sys::Win32::UI::Shell::RemoveWindowSubclass(hwnd, Some(Self::behind), 1);
        }
        // The first to get there: the one sent.
        BEHIND.with(|b| {
            if b.get().is_none() {
                b.set(Some(msg));
            }
        });
        windows_sys::Win32::UI::Shell::DefSubclassProc(hwnd, msg, wparam, lparam)
    }
}

#[cfg(test)]
impl Drop for ButtonTestWindow {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(self.0 as _);
        }
        set_left_drag(false, false);
        take_drag_cancel();
    }
}

#[cfg(test)]
thread_local! {
    static BEHIND: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Only a key pressed that the IME took is its alone (#646): the keys
    /// it did not take, its keys' releases and the characters are told.
    #[test]
    fn only_the_keys_the_ime_took_are_kept_from_winit() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{VK_DOWN, VK_PROCESSKEY, VK_RETURN};
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CHAR, WM_KEYDOWN, WM_KEYUP, WM_SYSKEYDOWN};
        let process = VK_PROCESSKEY as usize;
        assert!(ime_took(WM_KEYDOWN, process));
        assert!(ime_took(WM_SYSKEYDOWN, process));
        assert!(!ime_took(WM_KEYUP, process), "its release is told");
        assert!(!ime_took(WM_KEYDOWN, VK_RETURN as usize), "an Enter it did not take is told");
        assert!(!ime_took(WM_KEYDOWN, VK_DOWN as usize));
        assert!(!ime_took(WM_CHAR, process));
        let msg = |message, wparam| windows_sys::Win32::UI::WindowsAndMessaging::MSG { hwnd: std::ptr::null_mut(), message, wParam: wparam, lParam: 0, time: 0, pt: windows_sys::Win32::Foundation::POINT { x: 0, y: 0 } };
        let taken = msg(WM_KEYDOWN, process);
        assert!(ime_takes(&taken as *const _ as *const std::ffi::c_void));
        let told = msg(WM_KEYDOWN, VK_RETURN as usize);
        assert!(!ime_takes(&told as *const _ as *const std::ffi::c_void));
    }

    /// Ending waits for the drives being asked, and no ask starts after
    /// (#494).
    #[test]
    fn ending_waits_for_the_drives_being_asked() {
        use std::time::{Duration, Instant};
        static ASKS: DriveAsks = DriveAsks::new();
        let ask = ASKS.start().unwrap();
        let start = Instant::now();
        let hidden = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ending = {
            let hidden = hidden.clone();
            std::thread::spawn(move || (ASKS.end_hiding(Duration::from_secs(20), move || hidden.store(true, std::sync::atomic::Ordering::SeqCst)), start.elapsed()))
        };
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ending.is_finished(), "ended with an ask under way");
        assert!(hidden.load(std::sync::atomic::Ordering::SeqCst), "the app's windows not hidden while waiting (#560)");
        drop(ask);
        let (all, took) = ending.join().unwrap();
        assert!(all);
        assert!(took >= Duration::from_millis(250) && took < Duration::from_secs(10), "took {took:?}");
        assert!(ASKS.start().is_none(), "asked while ending");
        // One that never ends holds the end up no longer than asked.
        static STUCK: DriveAsks = DriveAsks::new();
        let _stuck = STUCK.start().unwrap();
        let start = Instant::now();
        assert!(!STUCK.end(Duration::from_millis(200)));
        assert!(start.elapsed() < Duration::from_secs(5));
        // None under way: the windows are left to winit.
        static NONE: DriveAsks = DriveAsks::new();
        assert!(NONE.end_hiding(Duration::from_secs(20), || panic!("hid the windows, none under way")));
    }

    /// The asks of names on the drives of this PC are waited for as those
    /// of the drives are; those of the network are not (a server that does
    /// not answer would hold the end up), and none starts once ending
    /// (#548).
    #[test]
    fn ending_waits_for_the_names_being_asked_on_the_drives_of_this_pc() {
        use std::time::{Duration, Instant};
        // The system drive: a drive of this PC on any PC, in every way a
        // name on it is written.
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let low = sys.to_lowercase();
        for p in [format!(r"{sys}\Windows"), low.clone(), format!(r"{low}\windows\a.txt"), format!(r"\\?\{sys}\Windows"), format!(r"\\.\{sys}\Windows")] {
            assert!(waited_for(Path::new(&p)), "{p}");
        }
        for p in [r"\\nas\share\a.txt", r"\\nas", r"\\?\UNC\nas\share\a.txt", r"\\.\PhysicalDrive0", "::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", "", "a.txt", "1:\\x"] {
            assert!(!waited_for(Path::new(p)), "{p}");
        }
        static ASKS: DriveAsks = DriveAsks::new();
        let on_share = ASKS.start_on(Path::new(r"\\nas\share\a.txt")).unwrap();
        let on_drive = ASKS.start_on(&std::env::temp_dir()).unwrap();
        let start = Instant::now();
        let ending = std::thread::spawn(move || (ASKS.end(Duration::from_secs(20)), start.elapsed()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ending.is_finished(), "ended with a name on a drive being asked");
        drop(on_drive);
        let (all, took) = ending.join().unwrap();
        assert!(all, "waited for the one on the share");
        assert!(took >= Duration::from_millis(250) && took < Duration::from_secs(10), "took {took:?}");
        drop(on_share);
        assert!(ASKS.start_on(&std::env::temp_dir()).is_none(), "asked while ending");
        assert!(ASKS.start_on(Path::new(r"\\nas\share\a.txt")).is_none(), "asked while ending");
    }

    /// What asks several places at once (a job, a drop, a menu) is waited
    /// for when any is on a drive of this PC, not when all are on the
    /// network; none starts once ending, which is told (#555).
    #[test]
    fn the_asks_of_places_are_waited_for_when_one_is_on_a_drive_of_this_pc() {
        use std::time::{Duration, Instant};
        static ASKS: DriveAsks = DriveAsks::new();
        let (share, unc) = (Path::new(r"\\nas\share\a.txt"), Path::new(r"\\?\UNC\nas\share\b.txt"));
        let temp = std::env::temp_dir();
        assert!(!PathAsks::of_any_in(&ASKS, [share, unc]).waited, "all on the network");
        assert!(!PathAsks::of_any_in(&ASKS, std::iter::empty()).waited, "none");
        assert!(PathAsks::of_any_in(&ASKS, [share, temp.as_path()]).waited, "one on a drive of this PC");
        assert!(PathAsks::of_any_in(&ASKS, [temp.as_path(), share]).waited, "first");
        let asks = PathAsks::of_any_in(&ASKS, [share, temp.as_path()]);
        let ask = asks.ask().unwrap();
        assert!(!asks.ending());
        let start = Instant::now();
        let ending = std::thread::spawn(move || (ASKS.end(Duration::from_secs(20)), start.elapsed()));
        std::thread::sleep(Duration::from_millis(300));
        assert!(!ending.is_finished(), "ended with a place on a drive being asked");
        assert!(asks.ending(), "not told it is ending");
        drop(ask);
        let (all, took) = ending.join().unwrap();
        assert!(all);
        assert!(took >= Duration::from_millis(250) && took < Duration::from_secs(10), "took {took:?}");
        assert!(asks.ask().is_none(), "asked while ending");
        assert!(PathAsks::of_any_in(&ASKS, [share]).ask().is_none(), "asked while ending");
    }

    /// The drives listed and the volume of a name are asked as names are
    /// (`path_ask`): those of this PC with the end of the process held off,
    /// those of the network not (a server that does not answer would hold
    /// it up, #555).
    #[test]
    fn the_drives_and_volumes_are_asked_as_names_are() {
        let sys = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".into());
        let root = PathBuf::from(format!(r"{sys}\"));
        let (held, drives) = held_off(&root, list_drives);
        assert!(held, "the drives listed");
        assert!(drives.iter().any(|d| d.root == root));
        let dir = std::env::temp_dir().join(format!("filer_volume_held_off_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let d = dir.clone();
        let (held, volume) = held_off(&dir, move || volume_of(&d));
        assert!(held, "the volume of a name");
        assert_eq!(volume, volume_of(&std::env::temp_dir()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// The volume of a path ending in a device's name (`nul`, `nul `, with
    /// an extension too) is that of the folder it is in: Win32 took `nul`
    /// for the device NUL, its volume `\\.\nul\` (#608). Asked of the path
    /// whole, it is told as of any other path, without `\\?\`. Only names
    /// are asked: nothing is made.
    #[test]
    fn the_volume_of_a_name_kept_for_a_device_is_its_folders() {
        let dir = std::env::temp_dir();
        let volume = volume_of(&dir);
        assert!(!volume.is_empty() && !volume.starts_with(r"\\"), "{volume}");
        for name in ["nul", "NUL", "nul ", "CON.txt", r"q\nul", r"nul\in.txt", "x."] {
            assert_eq!(volume_of(&dir.join(name)), volume, "{name}");
        }
    }

    /// What a file is opened with is asked with the end of the process held
    /// off: the file, a shortcut read and where it leads. Opened on a thread
    /// of FileR's, one on Google Drive's drive would leave FileR behind for
    /// good were it closed meanwhile (#555). (No program starts in tests.)
    #[test]
    fn files_are_opened_with_the_end_of_the_process_held_off() {
        let dir = std::env::temp_dir().join(format!("filer_open_held_off_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (file, lnk) = (dir.join("a.txt"), dir.join("to a.lnk"));
        std::fs::write(&file, "x").unwrap();
        crate::shell::com_init();
        crate::shell::create_shortcut(&file, &lnk).unwrap();
        // Where it leads as it is read (the temporary folder may come in its
        // short form, the shortcut's target in its long one).
        let target = crate::shell::read_shortcut(&lnk).expect("a shortcut").target;
        let f = file.clone();
        assert_eq!(held_off(&file, move || shell_open(&f, "")), (true, Ok(())), "a file");
        for (held, what) in [(&lnk, "a shortcut read"), (&target, "where it leads")] {
            let l = lnk.clone();
            let opened = held_off(held, move || {
                crate::shell::com_init();
                shell_open(&l, "")
            });
            assert_eq!(opened, (true, Ok(())), "{what}");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// What hands paths to the shell refuses one it would take for another
    /// (`x` for `x.`, #592), whoever calls it (#596): Properties, Explorer,
    /// a terminal, opening. Refused before anything is shown or started
    /// (and Explorer, terminals and programs are not started in tests).
    /// Opening tells apart a name that is not there at all (`w.` where `w`
    /// is), not one to rename first.
    #[test]
    fn the_shell_is_handed_no_name_it_would_take_for_another() {
        let dir = std::env::temp_dir().join(format!("filer_not_handed_{}", std::process::id()));
        let exactly = |p: &Path| crate::fsutil::verbatim(p).into_owned();
        let _ = std::fs::remove_dir_all(exactly(&dir));
        for sub in ["x", "x.", "w"] {
            std::fs::create_dir_all(exactly(&dir.join(sub))).unwrap();
        }
        for file in ["f.txt", "f.txt.", "x.\\in.txt", "x\\in.txt"] {
            std::fs::write(exactly(&dir.join(file)), file).unwrap();
        }
        let x_dot = dir.join("x.");
        let refused = |name: &str| Err(NotHanded(name.to_string()));
        assert_eq!(show_properties(&x_dot), refused("x."));
        assert_eq!(show_properties(&x_dot.join("in.txt")), refused("x."));
        assert_eq!(open_in_explorer(&x_dot), refused("x."));
        assert_eq!(open_in_explorer(&dir.join("y ")), refused("y "));
        assert_eq!(open_terminal(&x_dot), refused("x."));
        assert_eq!(shell_open(&dir.join("f.txt."), ""), Err(Unopened::NotHanded(NotHanded("f.txt.".into()))));
        assert_eq!(shell_open(&x_dot.join("in.txt"), ""), Err(Unopened::NotHanded(NotHanded("x.".into()))));
        assert_eq!(shell_open(&dir.join("w."), ""), Err(Unopened::Missing), "w. where w is");
        assert_eq!(shell_open(&x_dot.join("none.txt"), ""), Err(Unopened::Missing));
        // Those without the dot as before.
        let x = dir.join("x");
        assert_eq!(open_in_explorer(&x), Ok(()));
        assert_eq!(open_terminal(&x), Ok(()));
        assert_eq!(shell_open(&dir.join("f.txt"), ""), Ok(()));
        std::fs::remove_dir_all(exactly(&dir)).unwrap();
    }

    /// Nor one named as a device alone (`CON`, `nul`, an item in `CON`):
    /// the shell takes no item by it (ERROR_BAD_DEVICE), and Properties of
    /// `nul` showed the device's, 0 bytes and no dates (#608). Explorer
    /// and the terminal are refused first, so that nothing is shown where
    /// they are not. Opening tells apart a name that is not there. With an
    /// extension (`CON.txt`), the shell takes the item (Windows 11): handed.
    /// An item in `CON` is opened, and a terminal started in a folder in
    /// it, where Win32 takes `nul` alone ending a path for a device
    /// (Windows 11, #610). Properties are not shown here: they would be.
    #[test]
    fn the_shell_is_handed_no_name_kept_for_a_device_alone() {
        let dir = std::env::temp_dir().join(format!("filer_device_not_handed_{}", std::process::id()));
        let exactly = |p: &Path| crate::fsutil::verbatim(p).into_owned();
        let _ = std::fs::remove_dir_all(exactly(&dir));
        for sub in ["CON\\sub", "e", "nul.d"] {
            std::fs::create_dir_all(exactly(&dir.join(sub))).unwrap();
        }
        for file in ["nul", "CON.txt", "CON\\in.txt"] {
            std::fs::write(exactly(&dir.join(file)), file).unwrap();
        }
        let con = dir.join("CON");
        let refused = |name: &str| Err(NotHanded(name.to_string()));
        assert_eq!(open_in_explorer(&con), refused("CON"));
        assert_eq!(open_terminal(&con), refused("CON"));
        assert_eq!(show_properties(&dir.join("nul")), refused("nul"));
        assert_eq!(shell_open(&dir.join("nul"), ""), Err(Unopened::NotHanded(NotHanded("nul".into()))));
        assert_eq!(shell_open(&dir.join("e").join("nul"), ""), Err(Unopened::Missing), "no nul in e");
        let in_con = con.join("in.txt");
        if devices_end_paths() {
            assert_eq!(shell_opens(&in_con, None), refused("CON"));
            assert_eq!(shell_open(&in_con, ""), Err(Unopened::NotHanded(NotHanded("CON".into()))));
            assert_eq!(open_terminal(&con.join("sub")), refused("CON"));
        } else {
            assert_eq!(shell_opens(&in_con, None), Ok(()), "Properties");
            assert_eq!(shell_open(&in_con, ""), Ok(()));
            assert_eq!(open_terminal(&con.join("sub")), Ok(()));
        }
        assert_eq!(shell_takes([in_con.as_path()]), refused("CON"), "its menu");
        // With an extension, as before.
        assert_eq!(shell_takes([dir.join("CON.txt").as_path(), dir.join("nul.d").as_path()]), Ok(()));
        assert_eq!(open_in_explorer(&dir.join("nul.d")), Ok(()));
        assert_eq!(shell_open(&dir.join("CON.txt"), ""), Ok(()));
        std::fs::remove_dir_all(exactly(&dir)).unwrap();
    }

    /// Opening, Properties and a terminal are refused fewer names than the
    /// rest (#610) where Win32 takes no device's name alone but `nul` ending
    /// a path for the device (Windows 11): an item in `AUX` is opened, a
    /// program starts in `AUX`. Not `AUX` itself, nor an item in `nul`, nor
    /// in one ending in a dot. Where Win32 takes each ending a path for the
    /// device (Windows of before), as the rest. Spelling alone: nothing is
    /// made.
    #[test]
    fn opening_is_refused_fewer_names_where_win32_takes_nul_alone_for_a_device() {
        let at = |p: &str| PathBuf::from(p);
        let refused = |name: &str| Err(NotHanded(name.to_string()));
        let (aux, in_aux) = (at(r"C:\a\AUX"), at(r"C:\a\AUX\in.cmd"));
        assert_eq!(shell_opens_where(&in_aux, Some(&aux), false), Ok(()));
        assert_eq!(shell_opens_where(&in_aux, Some(&aux), true), refused("AUX"));
        assert_eq!(shell_opens_where(&at(r"C:\a\com3\b\in.txt"), Some(&at(r"C:\a\com3\b")), false), Ok(()));
        assert_eq!(shell_opens_where(&aux, None, false), refused("AUX"), "AUX itself");
        assert_eq!(shell_opens_where(&at(r"C:\a\q\nul\in.txt"), Some(&at(r"C:\a\q\nul")), false), refused("nul"));
        assert_eq!(shell_opens_where(&at(r"C:\a\x.\in.txt"), Some(&at(r"C:\a\x.")), false), refused("x."));
        // A shortcut's: where it leads, and the folder it starts in.
        let b = at(r"C:\a\b.txt");
        assert_eq!(shell_opens_where(&b, Some(&at(r"C:\a\CON")), false), Ok(()), "starting in CON");
        assert_eq!(shell_opens_where(&b, Some(&at(r"C:\a\CON")), true), refused("CON"));
        assert_eq!(shell_opens_where(&b, Some(&at(r"C:\a\Nul")), false), refused("Nul"));
        assert_eq!(shell_opens_where(&b, Some(&at(r"C:\a\d ")), false), refused("d "));
        assert_eq!(shell_takes([in_aux.as_path()]), refused("AUX"), "the menus and the rest, as before");
    }

    /// A shortcut in a folder whose name ends in a dot (`d.`) is read
    /// itself, from its bytes, not the one of its name in `d` (#592 read
    /// neither, #596); opened, where it leads starts (not in tests), as no
    /// name the shell would take for another is handed to it. One to a
    /// folder goes there.
    #[test]
    fn a_shortcut_in_a_folder_named_with_a_dot_at_its_end_is_read_itself() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        crate::shell::com_init();
        let dir = std::env::temp_dir().join(format!("filer_link_in_dot_{}", std::process::id()));
        let exactly = |p: &Path| crate::fsutil::verbatim(p).into_owned();
        let _ = std::fs::remove_dir_all(exactly(&dir));
        for sub in ["d", "d.", "to"] {
            std::fs::create_dir_all(exactly(&dir.join(sub))).unwrap();
        }
        for file in ["a.txt", "b.txt"] {
            std::fs::write(dir.join(file), file).unwrap();
        }
        let d_dot = dir.join("d.");
        crate::shell::create_shortcut(&dir.join("a.txt"), &dir.join("d").join("to.lnk")).unwrap();
        for (target, name) in [("b.txt", "to.lnk"), ("to", "folder.lnk")] {
            let made = dir.join(name);
            crate::shell::create_shortcut(&dir.join(target), &made).unwrap();
            std::fs::rename(exactly(&made), exactly(&d_dot.join(name))).unwrap();
        }
        let leads = |lnk: &Path| crate::shell::read_shortcut(lnk).map(|l| l.target.file_name().unwrap().to_string_lossy().into_owned());
        assert_eq!(leads(&dir.join("d").join("to.lnk")).as_deref(), Some("a.txt"));
        assert_eq!(leads(&d_dot.join("to.lnk")).as_deref(), Some("b.txt"), "read the one in d");
        assert_eq!(shell_open(&d_dot.join("to.lnk"), ""), Ok(()));
        let folder = crate::fsutil::folder_shortcut(&d_dot.join("folder.lnk"));
        assert_eq!(folder.as_deref().and_then(Path::file_name), Some(std::ffi::OsStr::new("to")));
        std::fs::remove_dir_all(exactly(&dir)).unwrap();
    }

    #[test]
    fn clipboard_memory_is_read_no_further_than_it_goes() {
        let bytes = |s: &[u16]| -> Vec<u8> { s.iter().flat_map(|c| c.to_le_bytes()).collect() };
        assert_eq!(text_of(&bytes(&[b'a' as u16, b'b' as u16, 0, b'c' as u16])), "ab");
        // Put there without a nul (or with an odd byte): its end.
        assert_eq!(text_of(&bytes(&[b'a' as u16, b'b' as u16])), "ab");
        assert_eq!(text_of(&[b'a', 0, b'b']), "a");
        assert!(cut_of(&2u32.to_le_bytes()));
        assert!(!cut_of(&5u32.to_le_bytes()));
        assert!(!cut_of(&[2, 0]), "too short to hold a drop effect");
    }

    #[test]
    fn a_hidden_window_is_maximized_without_showing_and_keeps_where_it_goes_back_to() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, IsWindowVisible, IsZoomed, ShowWindow, SW_HIDE, SW_MAXIMIZE, WS_OVERLAPPEDWINDOW};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe { CreateWindowExW(0, class.as_ptr(), null(), WS_OVERLAPPEDWINDOW, 120, 80, 640, 400, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        let normal = window_rect(hwnd).expect("a rectangle");
        assert_eq!(normal_place(hwnd), Some((normal, false)));
        maximize_hidden(hwnd);
        unsafe {
            assert_eq!(IsZoomed(hwnd as _), 1);
            assert_eq!(IsWindowVisible(hwnd as _), 0);
            // As winit does to a maximized window when it changes its flags.
            ShowWindow(hwnd as _, SW_MAXIMIZE);
            assert_eq!(IsWindowVisible(hwnd as _), 0);
            ShowWindow(hwnd as _, SW_HIDE);
        }
        assert_ne!(window_rect(hwnd), Some(normal));
        assert_eq!(normal_place(hwnd), Some((normal, true)));
        let_show(hwnd);
        unsafe {
            DestroyWindow(hwnd as _);
        }
    }

    #[test]
    fn another_button_is_dropped_by_a_window_while_the_left_one_drags() {
        use windows_sys::Win32::UI::Input::KeyboardAndMouse::{GetCapture, ReleaseCapture};
        use windows_sys::Win32::UI::WindowsAndMessaging::{WM_CAPTURECHANGED, WM_KEYDOWN, WM_KEYUP, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP, WM_MOUSEMOVE, WM_RBUTTONDOWN, WM_RBUTTONUP, WM_XBUTTONDOWN, WM_XBUTTONUP};
        let w = ButtonTestWindow::new();
        let captured = || unsafe { GetCapture() } as isize == w.0;
        let escape = |msg: u32| w.send_raw(msg, 0x1b, 0);
        // Nothing dragged: all gets through, nothing is cancelled.
        for (down, up) in [(WM_RBUTTONDOWN, WM_RBUTTONUP), (WM_MBUTTONDOWN, WM_MBUTTONUP)] {
            assert!(w.send(down, true) && w.send(up, true));
        }
        assert!(escape(WM_KEYDOWN) && escape(WM_KEYUP));
        assert!(!take_drag_cancel());
        // Dragged: pressed, it cancels and is dropped with its release, even
        // one let go after the left button.
        set_left_drag(true, false);
        assert!(w.send(WM_MOUSEMOVE, true), "a move dropped");
        assert!(!w.send(WM_MBUTTONDOWN, true), "pressed: got through");
        assert!(take_drag_cancel(), "not cancelled");
        assert!(take_drag_cancel_in(w.0) && !take_drag_cancel_in(w.0), "not asked in the window");
        assert!(!take_drag_cancel_in(0));
        set_left_drag(false, false);
        // Cancelled, the left button still held: the others stay dropped.
        assert!(!w.send(WM_RBUTTONDOWN, true) && !w.send(WM_RBUTTONUP, true), "pressed again: got through");
        assert!(take_drag_cancel());
        // The left button let go: the mouse kept until the middle one is.
        assert!(w.send(WM_LBUTTONUP, false));
        assert!(captured(), "the mouse let go with a button dropped held");
        assert!(!w.send(WM_MBUTTONUP, false), "let go after the left button: got through");
        assert!(!captured(), "the mouse kept");
        assert!(!take_drag_cancel());
        // Kept, then taken by another window: its release is not waited for.
        set_left_drag(true, false);
        assert!(!w.send(WM_MBUTTONDOWN, true));
        set_left_drag(false, false);
        assert!(w.send(WM_LBUTTONUP, false) && captured());
        w.send_raw(WM_CAPTURECHANGED, 0, 1);
        unsafe {
            ReleaseCapture();
        }
        assert!(w.send(WM_MBUTTONUP, false), "let go elsewhere: still dropped");
        assert!(take_drag_cancel());
        // Then all gets through again.
        assert!(w.send(WM_MBUTTONDOWN, false) && w.send(WM_MBUTTONUP, false));
        // Without the left button held, nothing is dropped.
        set_left_drag(true, false);
        assert!(w.send(WM_MBUTTONDOWN, false) && w.send(WM_MBUTTONUP, false));
        assert!(!take_drag_cancel());
        // The X buttons, each on its own.
        assert!(!w.send_x(WM_XBUTTONDOWN, true, true));
        assert!(w.send_x(WM_XBUTTONDOWN, false, false) && w.send_x(WM_XBUTTONUP, false, false), "the first X button taken for the second");
        assert!(!w.send_x(WM_XBUTTONUP, true, false), "the second X button let go: got through");
        assert!(take_drag_cancel());
        assert!(w.send(WM_LBUTTONUP, false));
        // Held from before the drag: let go, it cancels it and gets through.
        assert!(w.send(WM_MBUTTONDOWN, false));
        assert!(w.send(WM_MBUTTONUP, true));
        assert!(take_drag_cancel(), "let go: not cancelled");
        // Cancelled so, the left button still held: the others stay dropped.
        set_left_drag(false, false);
        assert!(!w.send(WM_RBUTTONDOWN, true) && !w.send(WM_RBUTTONUP, true), "pressed after the cancel: got through");
        assert!(take_drag_cancel());
        assert!(w.send(WM_LBUTTONUP, false));
        // Escape cancels only a drag FileR keeps itself, and is dropped.
        assert!(escape(WM_KEYDOWN) && escape(WM_KEYUP));
        assert!(!take_drag_cancel());
        set_left_drag(true, true);
        assert!(!escape(WM_KEYDOWN), "Escape got through");
        assert!(escape(WM_KEYUP));
        assert!(take_drag_cancel());
    }

    #[test]
    fn a_window_is_put_where_it_goes_back_to_from_minimized_and_maximized() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, IsIconic, IsZoomed, ShowWindow, SW_SHOWMINNOACTIVE, WS_EX_APPWINDOW, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_OVERLAPPEDWINDOW};
        // See-through and never activated: shown, it stays out of sight
        // and out of the way. With a taskbar button, as FileR's windows:
        // one without is minimized to the desktop's corner, not off it.
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe { CreateWindowExW(WS_EX_APPWINDOW | WS_EX_LAYERED | WS_EX_NOACTIVATE, class.as_ptr(), null(), WS_OVERLAPPEDWINDOW, 120, 80, 640, 400, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        set_window_alpha(hwnd, 0);
        unsafe {
            ShowWindow(hwnd as _, SW_SHOWMINNOACTIVE);
        }
        assert!(window_rect(hwnd).is_some_and(|(l, ..)| l < -10000), "minimized: off the screen {:?}", window_rect(hwnd));
        let (a, b) = ((200, 150, 840, 550), (260, 180, 960, 640));
        put_window(hwnd, a, false);
        unsafe {
            assert_eq!((IsIconic(hwnd as _), IsZoomed(hwnd as _)), (0, 0));
        }
        assert_eq!(window_rect(hwnd), Some(a));
        assert_eq!(normal_place(hwnd), Some((a, false)));
        put_window(hwnd, b, true);
        unsafe {
            assert_eq!(IsZoomed(hwnd as _), 1);
        }
        assert_eq!(normal_place(hwnd), Some((b, true)), "maximized, going back to b");
        put_window(hwnd, a, false);
        unsafe {
            assert_eq!(IsZoomed(hwnd as _), 0);
        }
        assert_eq!(normal_place(hwnd), Some((a, false)));
        unsafe {
            DestroyWindow(hwnd as _);
        }
    }

    #[test]
    fn a_restored_window_keeps_what_was_under_the_pointer_under_it() {
        // Within its own width: as far from its left as before (the tab
        // pressed stays under the pointer).
        assert_eq!(restored_under((312, 42), 312, 1920, 42, (1200, 700)), (0, 0));
        assert_eq!(restored_under((1312, 42), 312, 1920, 42, (1200, 700)), (1000, 0));
        assert_eq!(restored_under((1199, 20), 1199, 1920, 20, (1200, 700)), (0, 0));
        // Past it: as far across in proportion, as Windows does.
        assert_eq!(restored_under((960, 20), 960, 1920, 20, (800, 600)), (560, 0));
        assert_eq!(restored_under((1900, 20), 1900, 1920, 20, (800, 600)), (1900 - 792, 0));
        // Off the window (or below its height): kept on it.
        assert_eq!(restored_under((100, 900), -960, 1920, 900, (800, 600)), (100, 301));
        assert_eq!(restored_under((100, 5), 2880, 1920, -3, (800, 600)), (-700, 5));
    }

    #[test]
    fn a_maximized_window_dragged_goes_back_to_its_size_under_the_pointer() {
        use windows_sys::Win32::Foundation::RECT;
        use windows_sys::Win32::Graphics::Gdi::ClientToScreen;
        use windows_sys::Win32::UI::HiDpi::GetDpiForWindow;
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, GetClientRect, IsWindowVisible, IsZoomed, ShowWindow, SW_MAXIMIZE, WS_OVERLAPPEDWINDOW};
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe { CreateWindowExW(0, class.as_ptr(), null(), WS_OVERLAPPEDWINDOW, 120, 80, 640, 400, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        let normal = window_rect(hwnd).expect("a rectangle");
        assert_eq!(restore_to_follow(hwnd, (300, 300), 1.0), None, "not maximized: left as it is");
        assert_eq!(window_rect(hwnd), Some(normal));
        maximize_hidden(hwnd);
        let mut c = RECT { left: 0, top: 0, right: 0, bottom: 0 };
        let mut o = POINT { x: 0, y: 0 };
        unsafe {
            assert_eq!(IsZoomed(hwnd as _), 1);
            GetClientRect(hwnd as _, &mut c);
            ClientToScreen(hwnd as _, &mut o);
        }
        // Three quarters across the maximized window (past the width it
        // goes back to), 12 down from its top.
        let at = (o.x + (c.right - c.left) * 3 / 4, o.y + 12);
        assert!(at.0 - o.x >= normal.2 - normal.0, "past its own width: {at:?}");
        let grab = restore_to_follow(hwnd, at, 1.0).expect("maximized");
        unsafe {
            assert_eq!(IsZoomed(hwnd as _), 0, "no longer maximized");
            assert_eq!(IsWindowVisible(hwnd as _), 0, "still kept hidden");
        }
        let (l, t, r, b) = window_rect(hwnd).expect("a rectangle");
        assert_eq!((r - l, b - t), (normal.2 - normal.0, normal.3 - normal.1), "its own size");
        assert_eq!(((at.0 - l) as f32 / (r - l) as f32 * 4.0).round(), 3.0, "as far across in proportion: {l}");
        assert_eq!(at.1 - t, 12, "as far down");
        let scale = unsafe { GetDpiForWindow(hwnd as _) } as f32 / 96.0;
        assert!((grab[0] * scale - (at.0 - l) as f32).abs() < 0.5 && (grab[1] * scale - 12.0).abs() < 0.5, "{grab:?}");
        assert_eq!(normal_place(hwnd), Some(((l, t, r, b), false)));
        // Within the width it goes back to: as far from its left as before.
        unsafe {
            ShowWindow(hwnd as _, SW_MAXIMIZE);
            assert_eq!(IsZoomed(hwnd as _), 1);
            GetClientRect(hwnd as _, &mut c);
            o = POINT { x: 0, y: 0 };
            ClientToScreen(hwnd as _, &mut o);
        }
        let at = (o.x + 100, o.y + 12);
        restore_to_follow(hwnd, at, 1.0).expect("maximized");
        let (l, t, r, _) = window_rect(hwnd).expect("a rectangle");
        assert_eq!((at.0 - l, at.1 - t, r - l), (100, 12, normal.2 - normal.0));
        unsafe {
            assert_eq!(IsWindowVisible(hwnd as _), 0, "still kept hidden");
        }
        let_show(hwnd);
        unsafe {
            DestroyWindow(hwnd as _);
        }
    }
}
