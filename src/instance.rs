//! One FileR per user session, as in a web browser. Starting FileR again
//! (the executable, a middle click on the taskbar, a folder opened with it)
//! hands the request to the running one over a named pipe, which opens a new
//! window, instead of a second process restoring the same session.

use std::ffi::{OsStr, OsString};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::mpsc::Sender;

/// Waits for that process to end first (the FileR restarting after an update).
pub const WAIT_PID_ARG: &str = "--wait-pid";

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

/// What the command line asks, and the process to wait for first.
/// `is_folder` decides whether an argument is a folder to open.
pub fn parse_args(args: &[OsString], is_folder: impl Fn(&std::path::Path) -> bool) -> (Request, Option<u32>) {
    let mut req = Request::NewWindow;
    let mut wait = None;
    let mut it = args.iter().skip(1);
    while let Some(a) = it.next() {
        if a == WAIT_PID_ARG {
            wait = it.next().and_then(|p| p.to_str()).and_then(|p| p.parse().ok());
        } else if req == Request::NewWindow {
            let p = folder_arg(a);
            if is_folder(&p) {
                req = Request::Open(p);
            }
        }
    }
    (req, wait)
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

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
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

/// The pipe of the running FileR, which this one became.
pub struct Server(isize);

/// Becomes the running FileR, unless another one already is.
pub fn claim() -> Option<Server> {
    use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
    use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND};
    use windows_sys::Win32::System::Pipes::{CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT};
    let name = wide(&pipe_name());
    let h = unsafe {
        CreateNamedPipeW(
            name.as_ptr(),
            PIPE_ACCESS_INBOUND | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            0,
            64 * 1024,
            0,
            std::ptr::null(),
        )
    };
    (h != INVALID_HANDLE_VALUE).then_some(Server(h as isize))
}

impl Server {
    /// Takes the requests of FileRs started later, on a thread of its own:
    /// each goes to `tx`, then `wake` (a repaint) has the UI handle it.
    pub fn serve(self, tx: Sender<Request>, wake: impl Fn() + Send + 'static) {
        use windows_sys::Win32::Foundation::{GetLastError, ERROR_PIPE_CONNECTED};
        use windows_sys::Win32::Storage::FileSystem::ReadFile;
        use windows_sys::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe};
        let h = self.0;
        std::thread::spawn(move || loop {
            let pipe = h as windows_sys::Win32::Foundation::HANDLE;
            let connected = unsafe { ConnectNamedPipe(pipe, std::ptr::null_mut()) != 0 || GetLastError() == ERROR_PIPE_CONNECTED };
            if connected {
                let mut msg = Vec::new();
                let mut buf = [0u8; 4096];
                loop {
                    let mut n = 0u32;
                    let ok = unsafe { ReadFile(pipe, buf.as_mut_ptr(), buf.len() as u32, &mut n, std::ptr::null_mut()) } != 0;
                    if !ok || n == 0 || msg.len() > 256 * 1024 {
                        break;
                    }
                    msg.extend_from_slice(&buf[..n as usize]);
                }
                if let Some(req) = Request::decode(&msg) {
                    if tx.send(req).is_err() {
                        return;
                    }
                    wake();
                }
            }
            unsafe {
                DisconnectNamedPipe(pipe);
            }
        });
    }
}

/// Hands `req` to the running FileR, letting it come to the foreground.
/// False when no FileR is running (or it does not answer).
pub fn forward(req: &Request) -> bool {
    use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, ERROR_PIPE_BUSY, GENERIC_WRITE, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::Storage::FileSystem::{CreateFileW, WriteFile, OPEN_EXISTING};
    use windows_sys::Win32::System::Pipes::{GetNamedPipeServerProcessId, WaitNamedPipeW};
    use windows_sys::Win32::UI::WindowsAndMessaging::AllowSetForegroundWindow;
    let name = wide(&pipe_name());
    for _ in 0..10 {
        let h = unsafe { CreateFileW(name.as_ptr(), GENERIC_WRITE, 0, std::ptr::null(), OPEN_EXISTING, 0, std::ptr::null_mut()) };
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
        unsafe {
            if GetNamedPipeServerProcessId(h, &mut pid) != 0 {
                AllowSetForegroundWindow(pid);
            }
        }
        let bytes = req.encode();
        let mut sent = 0usize;
        while sent < bytes.len() {
            let mut n = 0u32;
            let ok = unsafe { WriteFile(h, bytes[sent..].as_ptr(), (bytes.len() - sent) as u32, &mut n, std::ptr::null_mut()) } != 0;
            if !ok || n == 0 {
                break;
            }
            sent += n as usize;
        }
        unsafe {
            CloseHandle(h);
        }
        return sent == bytes.len();
    }
    false
}

/// Waits (at most `ms`) for process `pid` to end.
pub fn wait_for_exit(pid: u32, ms: u32) {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
    unsafe {
        let h = OpenProcess(PROCESS_SYNCHRONIZE, 0, pid);
        if !h.is_null() {
            WaitForSingleObject(h, ms);
            CloseHandle(h);
        }
    }
}

mod taskbar {
    use windows::core::{Interface, HSTRING, PROPVARIANT};
    use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CoTaskMemAlloc, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED};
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
        std::thread::spawn(move || unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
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
    fn a_request_reads_back_as_sent() {
        for req in [Request::NewWindow, Request::Open(PathBuf::from(r"D:\YoutubeDL\【テラリア⧸Terraria】"))] {
            assert_eq!(Request::decode(&req.encode()), Some(req));
        }
        assert_eq!(Request::decode(b"o\0p\0"), None);
    }

    #[test]
    fn the_command_line_tells_what_to_ask_the_running_filer() {
        let args = |a: &[&str]| -> Vec<OsString> { std::iter::once("FileR.exe").chain(a.iter().copied()).map(OsString::from).collect() };
        let folder = |p: &std::path::Path| p.as_os_str() == r"C:\Work";
        assert_eq!(parse_args(&args(&[]), folder), (Request::NewWindow, None));
        assert_eq!(parse_args(&args(&[r"C:\Work"]), folder), (Request::Open(PathBuf::from(r"C:\Work")), None));
        assert_eq!(parse_args(&args(&[r"C:\nothing.txt"]), folder), (Request::NewWindow, None));
        assert_eq!(parse_args(&args(&["--wait-pid", "1234"]), folder), (Request::NewWindow, Some(1234)));
    }

    #[test]
    fn a_drive_from_the_shell_menu_reads_as_its_root() {
        assert_eq!(folder_arg(OsStr::new("C:\"")), PathBuf::from(r"C:\"));
        assert_eq!(folder_arg(OsStr::new(r"D:\Work")), PathBuf::from(r"D:\Work"));
    }
}
