//! One FileR per user session, as in a web browser. Starting FileR again
//! (the executable, a middle click on the taskbar, a folder opened with it)
//! hands the request to the running one over a named pipe, which opens a new
//! window, instead of a second process restoring the same session.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crate::win::wide;

/// Waits for that process to end first (the FileR restarting after an update).
pub const WAIT_PID_ARG: &str = "--wait-pid";

/// The pipe of the FileR restarting after an update is handed over: its
/// handle, in this process, comes on the standard input (`handed_pipe`),
/// and is taken once that FileR has ended (`take_over`). FileR's own, for
/// the version it starts: later versions must still read it, or the
/// handle, not known of, would keep the pipe there for as long as they
/// run, serving no one (the FileRs started then waiting on it in vain).
pub const PIPE_ARG: &str = "--pipe";

#[derive(Clone, Debug, PartialEq)]
pub enum Request {
    /// Open a window at the place chosen in the options.
    NewWindow,
    /// Open a window on this folder.
    Open(PathBuf),
}

impl Request {
    fn encode(&self) -> Vec<u8> {
        let text: OsString = match self {
            Request::NewWindow => "new-window".into(),
            Request::Open(p) => {
                let mut s = OsString::from("open\n");
                s.push(p.as_os_str());
                s
            }
        };
        text.encode_wide().flat_map(u16::to_le_bytes).collect()
    }

    fn decode(bytes: &[u8]) -> Option<Self> {
        let wide: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        let nl = wide.iter().position(|&c| c == u16::from(b'\n')).unwrap_or(wide.len());
        let head = String::from_utf16(&wide[..nl]).ok()?;
        match head.as_str() {
            "new-window" => Some(Request::NewWindow),
            "open" if nl + 1 < wide.len() => Some(Request::Open(PathBuf::from(OsString::from_wide(&wide[nl + 1..])))),
            _ => None,
        }
    }
}

/// A request handed over, with the way to tell the FileR that sent it that
/// it was handled.
pub struct Asked {
    pub request: Request,
    answer: Sender<()>,
}

impl Asked {
    pub fn done(self) {
        let _ = self.answer.send(());
    }

    /// `request` as the pipe hands it over, with what its sender is told:
    /// handled (`Ok`), or refused (the answer dropped: `Disconnected`).
    #[cfg(test)]
    pub fn sent(request: Request) -> (Self, std::sync::mpsc::Receiver<()>) {
        let (answer, told) = channel();
        (Self { request, answer }, told)
    }
}

/// How long the running FileR's UI may take to handle a request before the
/// sender is told it was taken anyway (the UI is busy, and handles it later).
const HANDLED_WITHIN: Duration = Duration::from_secs(5);

/// How long the running FileR waits for a request once connected to: one
/// that does not send it in time is let go of (it would keep the pipe, which
/// takes one at a time, from the FileRs started after it).
const SENT_WITHIN: Duration = Duration::from_secs(2);

/// The answer of the running FileR: handled (or taken), or not (its UI is
/// gone: the FileR is closing).
const TAKEN: u8 = 1;
const REFUSED: u8 = 0;

/// What the sender of a request is told, by how its UI answered.
fn answer_of(r: Result<(), RecvTimeoutError>) -> u8 {
    match r {
        Ok(()) | Err(RecvTimeoutError::Timeout) => TAKEN,
        Err(RecvTimeoutError::Disconnected) => REFUSED,
    }
}

/// A request as sent: its length, then the request.
fn frame(req: &Request) -> Vec<u8> {
    let body = req.encode();
    let mut out = (body.len() as u32).to_le_bytes().to_vec();
    out.extend(body);
    out
}

/// The request of a whole frame (None while incomplete or malformed).
fn unframe(bytes: &[u8]) -> Option<Option<Request>> {
    let len = u32::from_le_bytes(bytes.get(..4)?.try_into().ok()?) as usize;
    if len > MAX_REQUEST {
        return Some(None);
    }
    let body = bytes.get(4..4 + len)?;
    Some(Request::decode(body))
}

const MAX_REQUEST: usize = 256 * 1024;

/// What the command line asks, the process to wait for first, and whether
/// the pipe is handed over (see `PIPE_ARG`). `is_folder` decides whether an
/// argument is a folder to open: one it does not tell in time (a share that
/// does not answer) is opened, its listing telling (see
/// `persist::checked_within`).
pub fn parse_args(args: &[OsString], is_folder: impl Fn(&std::path::Path) -> bool + Send + Sync + 'static) -> (Request, Option<u32>, bool) {
    parse_args_within(args, crate::persist::CHECK_WITHIN, is_folder)
}

fn parse_args_within(args: &[OsString], within: Duration, is_folder: impl Fn(&std::path::Path) -> bool + Send + Sync + 'static) -> (Request, Option<u32>, bool) {
    let mut paths = Vec::new();
    let mut wait = None;
    let mut pipe = false;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == WAIT_PID_ARG {
            wait = it.next().and_then(|p| p.to_str()).and_then(|p| p.parse().ok());
        } else if a == PIPE_ARG {
            pipe = true;
        } else {
            paths.push(folder_arg(a));
        }
    }
    let found = crate::persist::checked_within(&paths, within, is_folder);
    let req = paths.into_iter().zip(found).find(|(_, f)| *f != Some(false)).map_or(Request::NewWindow, |(p, _)| Request::Open(p));
    (req, wait, pipe)
}

/// A folder given on the command line. The shell's `"%V"` for a drive is
/// `"C:\"`, read as `C:"` (a backslash before a quote escapes it).
fn folder_arg(a: &OsStr) -> PathBuf {
    let mut w: Vec<u16> = a.encode_wide().collect();
    if w.last() == Some(&u16::from(b'"')) {
        w.pop();
        if w.len() == 2 && w[1] == u16::from(b':') {
            w.push(u16::from(b'\\'));
        }
    }
    PathBuf::from(OsString::from_wide(&w))
}

/// Per user and logon session: other users and sessions run their own.
fn pipe_name() -> String {
    use windows_sys::Win32::System::RemoteDesktop::ProcessIdToSessionId;
    use windows_sys::Win32::System::Threading::GetCurrentProcessId;
    let mut session = 0u32;
    unsafe {
        ProcessIdToSessionId(GetCurrentProcessId(), &mut session);
    }
    let user = std::env::var("USERNAME").unwrap_or_default().replace('\\', "_");
    format!(r"\\.\pipe\FileR-{session}-{user}")
}

/// A string Windows allocated with `LocalAlloc`, freed once read.
unsafe fn local_string(s: *mut u16) -> String {
    if s.is_null() {
        return String::new();
    }
    let mut len = 0;
    while *s.add(len) != 0 {
        len += 1;
    }
    let text = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
    windows_sys::Win32::Foundation::LocalFree(s as _);
    text
}

/// A SID of a process's token (`TokenUser`: its user, `TokenIntegrityLevel`:
/// its integrity level), as a string ("S-1-5-21-...").
fn token_sid(process: windows_sys::Win32::Foundation::HANDLE, class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows_sys::Win32::Security::{GetTokenInformation, SID_AND_ATTRIBUTES, TOKEN_QUERY};
    use windows_sys::Win32::System::Threading::OpenProcessToken;
    unsafe {
        let mut token = std::ptr::null_mut();
        if OpenProcessToken(process, TOKEN_QUERY, &mut token) == 0 {
            return None;
        }
        // TOKEN_USER and TOKEN_MANDATORY_LABEL both are a SID_AND_ATTRIBUTES.
        let mut buf = vec![0u64; 64];
        let mut len = 0u32;
        let ok = GetTokenInformation(token, class, buf.as_mut_ptr() as _, (buf.len() * 8) as u32, &mut len) != 0;
        CloseHandle(token);
        if !ok {
            return None;
        }
        let sid = (*(buf.as_ptr() as *const SID_AND_ATTRIBUTES)).Sid;
        let mut s = std::ptr::null_mut();
        if ConvertSidToStringSidW(sid, &mut s) == 0 {
            return None;
        }
        Some(local_string(s))
    }
}

/// A SID of this process's token (see `token_sid`).
fn own_sid(class: windows_sys::Win32::Security::TOKEN_INFORMATION_CLASS) -> Option<String> {
    token_sid(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() }, class)
}

/// Whether process `pid` runs as this user: a pipe of the name taken by
/// another user's program is not handed requests.
fn same_user(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::Security::TokenUser;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION};
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if h.is_null() {
            return false;
        }
        let theirs = token_sid(h, TokenUser);
        CloseHandle(h);
        theirs.is_some() && theirs == own_sid(TokenUser)
    }
}

/// The pipe's security: only this user may open it (by default everyone
/// may read it, enough to connect and keep it busy), and only from programs
/// of this one's integrity level or higher (as by default an elevated FileR
/// takes no requests from one that is not).
struct PipeSecurity(windows_sys::Win32::Security::PSECURITY_DESCRIPTOR);

impl PipeSecurity {
    fn new() -> Option<Self> {
        use windows_sys::Win32::Security::Authorization::{ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1};
        use windows_sys::Win32::Security::{TokenIntegrityLevel, TokenUser};
        let sddl = format!("D:P(A;;FA;;;{})S:(ML;;NW;;;{})", own_sid(TokenUser)?, own_sid(TokenIntegrityLevel)?);
        let w = wide(&sddl);
        let mut sd = std::ptr::null_mut();
        (unsafe { ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()) } != 0).then_some(Self(sd))
    }
}

impl Drop for PipeSecurity {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::LocalFree(self.0) };
    }
}

/// The pipe of the running FileR, which this one became.
pub struct Server(isize);

/// Becomes the running FileR, unless another one already is.
pub fn claim() -> Option<Server> {
    claim_pipe(&pipe_name())
}

fn claim_pipe(pipe: &str) -> Option<Server> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
    use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
    use windows_sys::Win32::Security::SECURITY_ATTRIBUTES;
    let name = wide(pipe);
    // Without it (not expected), the default security.
    let security = PipeSecurity::new();
    let attributes = security.as_ref().map(|s| SECURITY_ATTRIBUTES { nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32, lpSecurityDescriptor: s.0, bInheritHandle: 0 });
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            64,
            64 * 1024,
            0,
            attributes.as_ref().map_or(std::ptr::null(), |a| a as *const _),
        )
    };
    (h != INVALID_HANDLE_VALUE).then_some(Server(h as isize))
}

/// The pipe a running FileR serves (see `Server::serve`), to hand it over
/// to the new version as an update restarts FileR (`start_taking_over`).
pub struct Serving {
    /// The pipe, until closed (the UI gone): duplicated under the lock, not
    /// once closed (its handle may be another's then).
    pipe: Arc<Mutex<Option<isize>>>,
    /// Another FileR is connected, its request read or being answered.
    busy: Arc<AtomicBool>,
}

impl Server {
    /// Takes the requests of FileRs started later, on a thread of its own:
    /// each goes to `tx`, then `wake` (a repaint) has the UI handle it. Each
    /// sender is told whether the UI took it. Once the UI is gone (the
    /// FileR is closing), the pipe is closed, so that the next FileR started
    /// becomes the running one instead of waiting on it.
    pub fn serve(self, tx: Sender<Asked>, wake: impl Fn() + Send + 'static) -> Serving {
        use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_CONNECTED};
        use windows_sys::Win32::Storage::FileSystem::{FlushFileBuffers, ReadFile, WriteFile};
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe, PeekNamedPipe};
        let h = self.0;
        let serving = Serving { pipe: Arc::new(Mutex::new(Some(h))), busy: Arc::new(AtomicBool::new(false)) };
        let (open, busy) = (serving.pipe.clone(), serving.busy.clone());
        std::thread::spawn(move || loop {
            let pipe = h as windows_sys::Win32::Foundation::HANDLE;
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED };
            let mut gone = false;
            if connected {
                busy.store(true, Ordering::SeqCst);
                let mut msg = Vec::new();
                let mut buf = [0u8; 4096];
                let since = std::time::Instant::now();
                let req = loop {
                    if let Some(req) = unframe(&msg) {
                        break req;
                    }
                    // Read only what came: one that sends nothing (or not
                    // all of it) is let go of after a while.
                    let mut ready = 0u32;
                    if unsafe { PeekNamedPipe(pipe, std::ptr::null_mut(), 0, std::ptr::null_mut(), &mut ready, std::ptr::null_mut()) } == 0 {
                        break None;
                    }
                    if ready == 0 {
                        if since.elapsed() > SENT_WITHIN {
                            break None;
                        }
                        std::thread::sleep(Duration::from_millis(10));
                        continue;
                    }
                    let mut n = 0u32;
                    let ok = unsafe { ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) } != 0;
                    if !ok || n == 0 {
                        break None;
                    }
                    msg.extend_from_slice(&buf[..n as usize]);
                };
                if let Some(request) = req {
                    let (answer, handled) = channel();
                    let reply = if tx.send(Asked { request, answer }).is_ok() {
                        wake();
                        answer_of(handled.recv_timeout(HANDLED_WITHIN))
                    } else {
                        REFUSED
                    };
                    gone = reply == REFUSED;
                    let mut n = 0u32;
                    unsafe {
                        WriteFile(pipe, &reply, 1, &mut n, std::ptr::null_mut());
                        FlushFileBuffers(pipe);
                    }
                }
            }
            unsafe {
                DisconnectNamedPipe(pipe);
                if gone {
                    let mut open = open.lock().unwrap_or_else(|e| e.into_inner());
                    CloseHandle(pipe);
                    *open = None;
                }
            }
            busy.store(false, Ordering::SeqCst);
            if gone {
                return;
            }
        });
        serving
    }
}

impl Serving {
    /// Waits (at most `within`) for the FileR connected, if any, to be told
    /// what came of its request.
    pub fn wait_idle(&self, within: Duration) {
        let start = std::time::Instant::now();
        while self.busy.load(Ordering::SeqCst) && start.elapsed() < within {
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// Starts `new`, the FileR taking over from this one, handing it the
    /// pipe: the handle, put in its process, is written to its standard
    /// input (`handed_pipe`). Not inheritable, it goes to nothing else
    /// started meanwhile. Held by it from the start, the pipe is there all
    /// along: a FileR started as this one ends does not find it gone and
    /// become the running one first, the new version handing it its
    /// request instead (a new window, its session not opened then), nor is
    /// one refused as this one ends opening its window by itself; they
    /// wait for the new version (#578).
    fn hand_over(&self, new: &mut std::process::Command) -> std::io::Result<std::process::Child> {
        use std::io::Write;
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Foundation::{DuplicateHandle, DUPLICATE_CLOSE_SOURCE, DUPLICATE_SAME_ACCESS};
        use windows_sys::Win32::System::Threading::GetCurrentProcess;
        let mut child = new.stdin(std::process::Stdio::piped()).spawn()?;
        let process = child.as_raw_handle() as windows_sys::Win32::Foundation::HANDLE;
        let handed = {
            let open = self.pipe.lock().unwrap_or_else(|e| e.into_inner());
            open.and_then(|h| {
                let mut dup = std::ptr::null_mut();
                (unsafe { DuplicateHandle(GetCurrentProcess(), h as _, process, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) } != 0).then_some(dup)
            })
        };
        if let Some(dup) = handed {
            let told = child.stdin.take().is_some_and(|mut input| writeln!(input, "{}", dup as isize).is_ok());
            if !told {
                // Not to keep the pipe there in a FileR that does not know of it.
                unsafe { DuplicateHandle(process, dup, std::ptr::null_mut(), std::ptr::null_mut(), 0, 0, DUPLICATE_CLOSE_SOURCE) };
            }
        }
        Ok(child)
    }
}

/// Starts `exe`, the new version an update put in place, to take over from
/// this FileR once it has ended: it waits for it (`WAIT_PID_ARG`), then
/// takes the pipe handed over (`PIPE_ARG`, see `Serving::hand_over`).
pub fn start_taking_over(exe: &std::path::Path, serving: Option<&Serving>) -> std::io::Result<()> {
    let mut new = std::process::Command::new(exe);
    new.arg(WAIT_PID_ARG).arg(std::process::id().to_string());
    match serving {
        Some(s) => s.hand_over(new.arg(PIPE_ARG)).map(drop),
        None => new.spawn().map(drop),
    }
}

/// The handle of the pipe handed over (see `Serving::hand_over`), read from
/// the standard input: none if that is not a pipe (FileR started from a
/// console), or the FileR handing it over ended first. The input is let go
/// of then: a command prompt FileR starts would get it, read its end, and
/// close at once.
pub fn handed_pipe() -> Option<isize> {
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{GetFileType, FILE_TYPE_PIPE};
    const STD_INPUT_HANDLE: u32 = -10i32 as u32;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(which: u32) -> HANDLE;
        fn SetStdHandle(which: u32, handle: HANDLE) -> i32;
    }
    let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
    if unsafe { GetFileType(input) } != FILE_TYPE_PIPE {
        return None;
    }
    let mut line = String::new();
    let read = std::io::stdin().read_line(&mut line);
    unsafe {
        SetStdHandle(STD_INPUT_HANDLE, std::ptr::null_mut());
        CloseHandle(input);
    }
    read.ok()?;
    line.trim().parse().ok()
}

/// The pipe handed over by the FileR that restarted for an update (see
/// `PIPE_ARG`), once it has ended (`ended`): served by this one, which
/// becomes the running FileR. One not ended (waited for too long) is let
/// go of, this one becoming the running FileR as it would have before;
/// though not before the old FileR stops waiting for another to connect
/// (one does, or it ends): the pipe, opened for synchronous use, is the
/// old FileR's too, and asking about it (`is_server_of`) waits for that.
/// A handle that is not this user's pipe is left alone.
pub fn take_over(handle: isize, ended: bool) -> Option<Server> {
    take_over_pipe(handle, &pipe_name(), ended)
}

fn take_over_pipe(handle: isize, pipe: &str, ended: bool) -> Option<Server> {
    use windows_sys::Win32::Foundation::CloseHandle;
    if !is_server_of(handle, pipe) {
        return None;
    }
    if !ended {
        unsafe { CloseHandle(handle as _) };
        return None;
    }
    Some(Server(handle))
}

/// Whether `handle` is the server end of the pipe `pipe` (`\\.\pipe\...`).
fn is_server_of(handle: isize, pipe: &str) -> bool {
    use windows_sys::Win32::Storage::FileSystem::{FileNameInfo, GetFileInformationByHandleEx, GetFileType, FILE_TYPE_PIPE};
    use windows_sys::Win32::System::Pipes::{GetNamedPipeInfo, PIPE_SERVER_END};
    let h = handle as windows_sys::Win32::Foundation::HANDLE;
    if handle == 0 || unsafe { GetFileType(h) } != FILE_TYPE_PIPE {
        return false;
    }
    let mut flags = 0u32;
    if unsafe { GetNamedPipeInfo(h, &mut flags, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut()) } == 0 || flags & PIPE_SERVER_END == 0 {
        return false;
    }
    // FILE_NAME_INFO: the length in bytes, then the name ("\FileR-...").
    let mut buf = [0u32; 260];
    if unsafe { GetFileInformationByHandleEx(h, FileNameInfo, buf.as_mut_ptr().cast(), std::mem::size_of_val(&buf) as u32) } == 0 {
        return false;
    }
    let len = (buf[0] as usize / 2).min((buf.len() - 1) * 2);
    let name: &[u16] = unsafe { std::slice::from_raw_parts(buf.as_ptr().add(1).cast(), len) };
    let want: Vec<u16> = pipe.trim_start_matches(r"\\.\pipe").encode_utf16().collect();
    String::from_utf16_lossy(name).eq_ignore_ascii_case(&String::from_utf16_lossy(&want))
}

/// Hands `req` to the running FileR, letting it come to the foreground.
/// False when no FileR is running, or it did not take the request (it is
/// closing, or does not answer).
pub fn forward(req: &Request) -> bool {
    forward_to(&pipe_name(), req)
}

fn forward_to(pipe: &str, req: &Request) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_BUSY, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, ReadFile, WriteFile, OPEN_EXISTING};
    use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    let name = wide(pipe);
    for _ in 0..10 {
        let h = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        if h == INVALID_HANDLE_VALUE {
            if unsafe { GetLastError() } != ERROR_PIPE_BUSY {
                return false;
            }
            unsafe {
                WaitNamedPipeW(name.as_ptr(), 500);
            }
            continue;
        }
        let mut pid = 0u32;
        // Another user's program holding the name gets nothing.
        if unsafe { GetNamedPipeServerProcessId(h, &mut pid) } == 0 || !same_user(pid) {
            unsafe {
                CloseHandle(h);
            }
            return false;
        }
        unsafe {
            AllowSetForegroundWindow(pid);
        }
        let bytes = frame(req);
        let mut sent = 0usize;
        while sent < bytes.len() {
            let mut n = 0u32;
            let ok = unsafe { WriteFile(h, bytes[sent..].as_ptr(), (bytes.len() - sent) as u32, &mut n, std::ptr::null_mut()) } != 0;
            if !ok || n == 0 {
                break;
            }
            sent += n as usize;
        }
        // The answer comes once the UI handled the request (or within
        // `HANDLED_WITHIN`); a FileR ending meanwhile breaks the pipe.
        let mut reply = REFUSED;
        if sent == bytes.len() {
            let mut n = 0u32;
            let ok = unsafe { ReadFile(h, &mut reply, 1, &mut n, std::ptr::null_mut()) } != 0;
            if !ok || n != 1 {
                reply = REFUSED;
            }
        }
        unsafe {
            CloseHandle(h);
        }
        return reply == TAKEN;
    }
    false
}

/// Waits (at most `ms`) for process `pid` to end. Whether it has (or is
/// not there).
pub fn wait_for_exit(pid: u32, ms: u32) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if h.is_null() {
            return true;
        }
        let ended = WaitForSingleObject(h, ms) == WAIT_OBJECT_0;
        CloseHandle(h);
        ended
    }
}

mod taskbar {
    use windows::core::{Interface, HSTRING, PROPVARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, CoTaskMemAlloc, CLSCTX_INPROC_SERVER};
    use windows::Win32::UI::Shell::Common::{IObjectArray, IObjectCollection};
    use windows::Win32::UI::Shell::PropertiesSystem::{IPropertyStore, PROPERTYKEY};
    use windows::Win32::UI::Shell::{DestinationList, EnumerableObjectCollection, ICustomDestinationList, IShellLinkW, ShellLink};

    const PKEY_TITLE: PROPERTYKEY = PROPERTYKEY { fmtid: windows::core::GUID::from_u128(0xf29f85e0_4ff9_1068_ab91_08002b27b3d9), pid: 2 };

    /// A VT_LPWSTR value (what the shell reads; a BSTR is not taken).
    fn lpwstr(s: &str) -> PROPVARIANT {
        let w: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let p = CoTaskMemAlloc(w.len() * 2) as *mut u16;
            if p.is_null() {
                return PROPVARIANT::new();
            }
            std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
            let mut raw: windows_core::imp::PROPVARIANT = std::mem::zeroed();
            raw.Anonymous.Anonymous.vt = 31;
            raw.Anonymous.Anonymous.Anonymous.pwszVal = p;
            PROPVARIANT::from_raw(raw)
        }
    }

    /// The task opening a new window in the taskbar button's menu, titled
    /// `title`.
    pub fn set_jump_list(title: String) {
        // On a thread with COM that is kept (see `shell::on_sta`).
        crate::shell::spawn_sta(std::time::Duration::ZERO, move || unsafe {
            let _ = (|| -> windows::core::Result<()> {
                let exe = std::env::current_exe().map_err(|_| windows::core::Error::empty())?;
                let list: ICustomDestinationList = CoCreateInstance(&DestinationList, None, CLSCTX_INPROC_SERVER)?;
                let mut slots = 0u32;
                let _removed: IObjectArray = list.BeginList(&mut slots)?;
                let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
                link.SetPath(&HSTRING::from(exe.as_os_str()))?;
                link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
                let props: IPropertyStore = link.cast()?;
                props.SetValue(&PKEY_TITLE, &lpwstr(&title))?;
                props.Commit()?;
                let tasks: IObjectCollection = CoCreateInstance(&EnumerableObjectCollection, None, CLSCTX_INPROC_SERVER)?;
                tasks.AddObject(&link)?;
                list.AddUserTasks(&tasks.cast::<IObjectArray>()?)?;
                list.CommitList()
            })();
        });
    }
}

pub use taskbar::set_jump_list;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_request_is_read_once_it_has_all_come() {
        let req = Request::Open(PathBuf::from(r"C:\Work"));
        let bytes = frame(&req);
        assert_eq!(unframe(&bytes[..3]), None);
        assert_eq!(unframe(&bytes[..bytes.len() - 1]), None);
        assert_eq!(unframe(&bytes), Some(Some(req)));
        // Too long to be a request: read no further.
        assert_eq!(unframe(&u32::MAX.to_le_bytes()), Some(None));
    }

    #[test]
    fn a_request_is_answered_once_handled_and_refused_once_the_ui_is_gone() {
        let pipe = format!(r"\\.\pipe\FileR-test-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        assert!(claim_pipe(&pipe).is_none(), "one running FileR");
        let (tx, rx) = channel();
        server.serve(tx, || {});
        let ui = std::thread::spawn(move || {
            let a: Asked = rx.recv().unwrap();
            let req = a.request.clone();
            a.done();
            req
        });
        let req = Request::Open(PathBuf::from(r"C:\Work"));
        assert!(forward_to(&pipe, &req), "handled");
        // The UI is gone now (its receiver dropped).
        assert_eq!(ui.join().unwrap(), req);
        assert!(!forward_to(&pipe, &Request::NewWindow), "refused");
        // The pipe is closed: the next FileR becomes the running one.
        let start = std::time::Instant::now();
        let mut next = None;
        while next.is_none() && start.elapsed() < Duration::from_secs(5) {
            next = claim_pipe(&pipe);
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(next.is_some(), "the pipe is let go of");
    }

    /// A FileR whose UI does not decide within `HANDLED_WITHIN` (its frames
    /// held up: a context menu open, files dragged out of it) tells the
    /// sender the request was taken (the UI takes it once back), and lets
    /// go of the pipe, which takes one at a time: the FileRs started
    /// meanwhile are not kept waiting until they give up and start on
    /// their own, a second FileR with the same session (#578).
    #[test]
    fn a_request_the_ui_does_not_decide_in_time_is_taken_and_lets_go_of_the_pipe() {
        let pipe = format!(r"\\.\pipe\FileR-test-busy-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        let (tx, rx) = channel();
        server.serve(tx, || {});
        let start = std::time::Instant::now();
        assert!(forward_to(&pipe, &Request::NewWindow), "taken");
        assert!(start.elapsed() >= HANDLED_WITHIN, "told before the UI decided, or the time passed");
        // The next one comes, the UI still not back.
        let next = {
            let pipe = pipe.clone();
            std::thread::spawn(move || forward_to(&pipe, &Request::Open(PathBuf::from(r"C:\Work"))))
        };
        let first: Asked = rx.recv_timeout(Duration::from_secs(10)).expect("the first request");
        let second: Asked = rx.recv_timeout(Duration::from_secs(10)).expect("the next request came");
        assert_eq!(first.request, Request::NewWindow);
        assert_eq!(second.request, Request::Open(PathBuf::from(r"C:\Work")));
        second.done();
        first.done();
        assert!(next.join().unwrap(), "the next one taken");
    }

    /// A request waiting to be taken as the UI stops taking any (FileR
    /// restarting for an update drops what it has not taken) is refused at
    /// once, not told taken once `HANDLED_WITHIN` has passed: its sender
    /// asks again, the new version then (#578).
    #[test]
    fn a_request_waiting_as_the_ui_stops_taking_any_is_refused_at_once() {
        let pipe = format!(r"\\.\pipe\FileR-test-dropped-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        let (tx, rx) = channel::<Asked>();
        let (came_tx, came) = channel();
        server.serve(tx, move || {
            let _ = came_tx.send(());
        });
        let sender = {
            let pipe = pipe.clone();
            std::thread::spawn(move || {
                let start = std::time::Instant::now();
                (forward_to(&pipe, &Request::NewWindow), start.elapsed())
            })
        };
        came.recv_timeout(Duration::from_secs(10)).expect("the request came");
        drop(rx);
        let (taken, took) = sender.join().unwrap();
        assert!(!taken, "refused");
        assert!(took < HANDLED_WITHIN, "told after {took:?}");
    }

    /// The pipe handed over as an update restarts FileR (#578): held by the
    /// new version from its start, it is there all along. A FileR started
    /// as the old version ends (refused by it, or once it ended) does not
    /// take it first, which would open its window on its own as the new
    /// version starts, and hand it the new version's request (a new window,
    /// the session not opened): asking as `main` does, it is answered by
    /// the new version, which takes the pipe once the old one has ended.
    /// The old and the new versions are this test's process started again
    /// (`old_version_restarting`, `new_version_taking_over`); the old one
    /// ends as `App::poll_update` has it, waiting for a request (#569), or
    /// having refused one.
    #[test]
    fn the_pipe_is_handed_over_to_the_new_version() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        for refused_first in [false, true] {
            let tag = format!("{}-{refused_first}", std::process::id());
            let pipe = format!(r"\\.\pipe\FileR-test-handover-{tag}");
            let dir = std::env::temp_dir().join(format!("filer_handover_{tag}"));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let read = |name: &str| std::fs::read_to_string(dir.join(name)).unwrap_or_default();
            let wait_for = |name: &str, has: &str| {
                let start = std::time::Instant::now();
                while !dir.join(name).exists() || !read(name).contains(has) {
                    assert!(start.elapsed() < Duration::from_secs(60), "{name}: {}{}", read("old.out"), read("new.out"));
                    std::thread::sleep(Duration::from_millis(5));
                }
            };
            let out = std::fs::File::create(dir.join("old.out")).unwrap();
            // No handle to the old version kept, as none is by the FileR
            // asking: its process gone, it may not be asked about.
            let old = std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--ignored", "--exact", "instance::tests::old_version_restarting", "--nocapture", "--test-threads=1"])
                .env("FILER_RESTARTING", format!("{pipe}|{}", dir.display()))
                .stdout(out.try_clone().unwrap())
                .stderr(out)
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .unwrap()
                .id();
            wait_for("handed", "");
            let req = Request::Open(PathBuf::from(r"C:\Asked"));
            let mut tries = 0;
            if refused_first {
                assert!(!forward_to(&pipe, &req), "taken by the old version, its UI gone");
                tries += 1;
            }
            std::fs::write(dir.join("end"), "").unwrap();
            if !refused_first {
                assert!(wait_for_exit(old, 60_000), "the old version did not end");
            }
            // As `main` asks.
            let mut taken = false;
            while !taken && tries < 5 {
                assert!(claim_pipe(&pipe).is_none(), "taken first by a FileR started as FileR restarts");
                taken = forward_to(&pipe, &req);
                tries += 1;
                if !taken {
                    std::thread::sleep(Duration::from_millis(100));
                }
            }
            assert!(wait_for_exit(old, 60_000), "the old version did not end");
            wait_for("new.out", "test result:");
            let (old_out, new) = (read("old.out"), read("new.out"));
            let _ = std::fs::remove_dir_all(&dir);
            assert!(!old_out.contains("panicked"), "{old_out}");
            assert!(taken, "not answered by the new version: {new}");
            assert!(new.contains("1 passed"), "{new}");
        }
    }

    /// The old version of `the_pipe_is_handed_over_to_the_new_version`, in a
    /// process of its own (`FILER_RESTARTING`: the pipe, and the folder of
    /// the files telling what happens): it starts the new version, handing
    /// it the pipe, then takes no more requests, and ends once told to, as
    /// `App::poll_update` has it.
    #[test]
    #[ignore]
    fn old_version_restarting() {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let Ok(given) = std::env::var("FILER_RESTARTING") else { return };
        let (pipe, dir) = given.split_once('|').unwrap();
        let dir = PathBuf::from(dir);
        let server = claim_pipe(pipe).expect("the pipe");
        let (tx, rx) = channel::<Asked>();
        let serving = server.serve(tx, || {});
        let out = std::fs::File::create(dir.join("new.out")).unwrap();
        let mut new = std::process::Command::new(std::env::current_exe().unwrap());
        new.args(["--ignored", "--exact", "instance::tests::new_version_taking_over", "--nocapture", "--test-threads=1"])
            .env("FILER_TAKING_OVER", format!("{pipe}|{}|{}", std::process::id(), dir.display()))
            .stdout(out.try_clone().unwrap())
            .stderr(out)
            .creation_flags(CREATE_NO_WINDOW);
        serving.hand_over(&mut new).expect("the new version started");
        drop(rx);
        std::fs::write(dir.join("handed"), "").unwrap();
        let start = std::time::Instant::now();
        while !dir.join("end").exists() {
            assert!(start.elapsed() < Duration::from_secs(60), "not told to end");
            std::thread::sleep(Duration::from_millis(5));
        }
        serving.wait_idle(Duration::from_secs(1));
        std::process::exit(0);
    }

    /// The new version of `the_pipe_is_handed_over_to_the_new_version`, in a
    /// process of its own (`FILER_TAKING_OVER`: the pipe, the old version's
    /// process, and the folder of the files telling what happens), as `main`
    /// has it.
    #[test]
    #[ignore]
    fn new_version_taking_over() {
        let Ok(given) = std::env::var("FILER_TAKING_OVER") else { return };
        let mut parts = given.splitn(3, '|');
        let pipe = parts.next().unwrap().to_string();
        let old: u32 = parts.next().unwrap().parse().unwrap();
        let handed = handed_pipe().expect("the pipe handed over");
        assert!(take_over_pipe(handed, r"\\.\pipe\FileR-test-another", true).is_none(), "another pipe taken");
        let ended = wait_for_exit(old, 60_000);
        assert!(ended, "the old version did not end");
        let server = take_over_pipe(handed, &pipe, ended).expect("the pipe handed over");
        let (tx, rx) = channel();
        let serving = server.serve(tx, || {});
        let asked: Asked = rx.recv_timeout(Duration::from_secs(60)).expect("asked");
        assert_eq!(asked.request, Request::Open(PathBuf::from(r"C:\Asked")));
        asked.done();
        serving.wait_idle(Duration::from_secs(10));
    }

    /// A handle given as the pipe handed over (`PIPE_ARG`) is taken only if
    /// it is the server end of this user's pipe: not one of another pipe,
    /// or not a pipe, which is left alone. Given as the old FileR has not
    /// ended (it took too long), it is let go of: the old FileR gone, the
    /// next one may become the running FileR (#578).
    #[test]
    fn only_this_users_pipe_handed_over_is_taken_once_the_old_filer_ended() {
        use windows_sys::Win32::Foundation::{CloseHandle, DuplicateHandle, GetHandleInformation, DUPLICATE_SAME_ACCESS, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
        use windows_sys::Win32::System::Threading::{CreateEventW, GetCurrentProcess};
        let pipe = format!(r"\\.\pipe\FileR-test-taken-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        let dup = || -> isize {
            let mut d = std::ptr::null_mut();
            let me = unsafe { GetCurrentProcess() };
            assert_ne!(unsafe { DuplicateHandle(me, server.0 as _, me, &mut d, 0, 0, DUPLICATE_SAME_ACCESS) }, 0);
            d as isize
        };
        assert!(take_over_pipe(0, &pipe, true).is_none(), "no handle");
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        assert!(take_over_pipe(event as isize, &pipe, true).is_none(), "not a pipe");
        let mut flags = 0u32;
        assert_ne!(unsafe { GetHandleInformation(event, &mut flags) }, 0, "not a pipe: left open");
        unsafe { CloseHandle(event) };
        let other = dup();
        assert!(take_over_pipe(other, r"\\.\pipe\FileR-test-another", true).is_none(), "another pipe");
        let name = wide(&pipe);
        let client = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        assert_ne!(client, INVALID_HANDLE_VALUE);
        assert!(take_over_pipe(client as isize, &pipe, true).is_none(), "the client's end");
        unsafe { CloseHandle(client) };
        let taken = take_over_pipe(dup(), &pipe, true).expect("taken");
        unsafe { CloseHandle(taken.0 as _) };
        // Not ended: let go of. With the other handles closed, the pipe is
        // gone: the next FileR becomes the running one.
        assert!(take_over_pipe(dup(), &pipe, false).is_none(), "taken as the old FileR runs");
        unsafe {
            CloseHandle(other as _);
            CloseHandle(server.0 as _);
        }
        assert!(claim_pipe(&pipe).is_some(), "kept as the old FileR runs");
    }

    #[test]
    fn only_this_user_may_open_the_pipe() {
        use windows_sys::Win32::Foundation::{CloseHandle, LocalFree};
        use windows_sys::Win32::Security::Authorization::{ConvertSecurityDescriptorToStringSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1, SE_KERNEL_OBJECT};
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, LABEL_SECURITY_INFORMATION};
        let pipe = format!(r"\\.\pipe\FileR-test-acl-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        let info = DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION;
        let sddl = unsafe {
            let mut sd = std::ptr::null_mut();
            use std::ptr::null_mut;
            assert_eq!(GetSecurityInfo(server.0 as _, SE_KERNEL_OBJECT, info, null_mut(), null_mut(), null_mut(), null_mut(), &mut sd), 0);
            let mut s = std::ptr::null_mut();
            assert_ne!(ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, info, &mut s, std::ptr::null_mut()), 0);
            let text = local_string(s);
            LocalFree(sd);
            CloseHandle(server.0 as _);
            text
        };
        // As written back: some accounts come back as an alias (the built-in
        // Administrator, which GitHub's runners use, as "LA").
        let only_user = unsafe {
            let user = own_sid(windows_sys::Win32::Security::TokenUser).unwrap();
            let w = wide(&format!("D:P(A;;FA;;;{user})"));
            let mut sd = std::ptr::null_mut();
            assert_ne!(windows_sys::Win32::Security::Authorization::ConvertStringSecurityDescriptorToSecurityDescriptorW(w.as_ptr(), SDDL_REVISION_1, &mut sd, std::ptr::null_mut()), 0);
            let mut s = std::ptr::null_mut();
            assert_ne!(ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, SDDL_REVISION_1, DACL_SECURITY_INFORMATION, &mut s, std::ptr::null_mut()), 0);
            LocalFree(sd);
            local_string(s)
        };
        // The default lets everyone and anonymous users read it.
        assert!(sddl.starts_with(&only_user), "{sddl} (expected {only_user})");
        assert!(!sddl.contains(";;;WD)") && !sddl.contains(";;;AN)"), "{sddl}");
        assert!(sddl.contains("(ML;;NW;;;"), "{sddl}");
    }

    #[test]
    fn a_filer_that_connects_and_sends_nothing_does_not_keep_the_others_waiting() {
        use windows_sys::Win32::Foundation::{CloseHandle, GENERIC_READ, GENERIC_WRITE, INVALID_HANDLE_VALUE};
        use windows_sys::Win32::Storage::FileSystem::{CreateFileW, OPEN_EXISTING};
        let pipe = format!(r"\\.\pipe\FileR-test-silent-{}", std::process::id());
        let server = claim_pipe(&pipe).unwrap();
        let (tx, rx) = channel();
        server.serve(tx, || {});
        let ui = std::thread::spawn(move || {
            let a: Asked = rx.recv().unwrap();
            let req = a.request.clone();
            a.done();
            req
        });
        // Connects, and sends nothing.
        let name = wide(&pipe);
        let silent = unsafe { CreateFileW(name.as_ptr(), GENERIC_READ | GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
        assert_ne!(silent, INVALID_HANDLE_VALUE);
        assert!(forward_to(&pipe, &Request::NewWindow), "taken once the silent one is let go of");
        assert_eq!(ui.join().unwrap(), Request::NewWindow);
        unsafe { CloseHandle(silent) };
        // The UI is gone: the pipe closes.
        assert!(!forward_to(&pipe, &Request::NewWindow));
    }

    #[test]
    fn the_running_filer_is_of_this_user() {
        assert!(same_user(std::process::id()));
        assert!(!same_user(0), "no such process");
    }

    #[test]
    fn a_filer_whose_ui_is_gone_refuses_requests() {
        assert_eq!(answer_of(Ok(())), TAKEN);
        // Busy: the UI takes it later.
        assert_eq!(answer_of(Err(RecvTimeoutError::Timeout)), TAKEN);
        assert_eq!(answer_of(Err(RecvTimeoutError::Disconnected)), REFUSED);
    }

    #[test]
    fn a_request_reads_back_as_sent() {
        for req in [Request::NewWindow, Request::Open(PathBuf::from(r"D:\YoutubeDL\【テラリア⧸Terraria】"))] {
            assert_eq!(Request::decode(&req.encode()), Some(req));
        }
        assert_eq!(Request::decode(b"o\0p\0"), None);
    }

    /// Checks that answer at once are told within this, even on a machine
    /// under load (which may take longer than `CHECK_WITHIN` to run them).
    const ANSWERED_WITHIN: Duration = Duration::from_secs(2);

    /// A check that does not answer (a share) is held until let go of (its
    /// `let_go` dropped), or this has passed.
    const HELD_FOR: Duration = Duration::from_secs(30);

    #[test]
    fn the_command_line_tells_what_to_ask_the_running_filer() {
        let args = |a: &[&str]| -> Vec<OsString> { std::iter::once("FileR.exe").chain(a.iter().copied()).map(OsString::from).collect() };
        let folder = |p: &std::path::Path| p.as_os_str() == r"C:\Work";
        // As `parse_args`, waiting long enough for the folders to answer:
        // `CHECK_WITHIN` may pass first on a machine under load.
        let parse = |a: &[&str]| parse_args_within(&args(a), ANSWERED_WITHIN, folder);
        assert_eq!(parse(&[]), (Request::NewWindow, None, false));
        assert_eq!(parse(&[r"C:\Work"]), (Request::Open(PathBuf::from(r"C:\Work")), None, false));
        assert_eq!(parse(&[r"C:\nothing.txt"]), (Request::NewWindow, None, false));
        assert_eq!(parse(&["--wait-pid", "1234"]), (Request::NewWindow, Some(1234), false));
        // Restarting after an update, the pipe handed over.
        assert_eq!(parse(&["--wait-pid", "1234", "--pipe"]), (Request::NewWindow, Some(1234), true));
    }

    #[test]
    fn a_folder_on_the_command_line_that_does_not_answer_is_opened_without_waiting() {
        let args = |a: &[&str]| -> Vec<OsString> { std::iter::once("FileR.exe").chain(a.iter().copied()).map(OsString::from).collect() };
        // Like a share that does not answer: told (not a folder) only once
        // let go of, after the command line is read.
        let (let_go, held) = channel::<()>();
        let held = std::sync::Mutex::new(held);
        let slow = move |_: &std::path::Path| {
            let _ = held.lock().unwrap().recv_timeout(HELD_FOR);
            false
        };
        let started = std::time::Instant::now();
        let got = parse_args(&args(&[r"\\server\slow", "--wait-pid", "7"]), slow);
        let took = started.elapsed();
        drop(let_go);
        assert!(took < HELD_FOR, "waited {took:?} on the share");
        assert_eq!(got, (Request::Open(PathBuf::from(r"\\server\slow")), Some(7), false));
        // A file told in time is passed over for the folder after it.
        let folder = |p: &std::path::Path| p.as_os_str() == r"C:\Work";
        assert_eq!(parse_args_within(&args(&[r"C:\nothing.txt", r"C:\Work"]), ANSWERED_WITHIN, folder), (Request::Open(PathBuf::from(r"C:\Work")), None, false));
    }

    #[test]
    fn a_drive_from_the_shell_menu_reads_as_its_root() {
        assert_eq!(folder_arg(OsStr::new("C:\"")), PathBuf::from(r"C:\"));
        assert_eq!(folder_arg(OsStr::new(r"D:\Work")), PathBuf::from(r"D:\Work"));
    }
}
