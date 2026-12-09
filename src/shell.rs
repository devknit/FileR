//! Windows Shell integration through COM: file icons and thumbnails, and the
//! system context menu (enumerated so it can be drawn with our own UI).

mod dnd;
mod drop_target;
mod image;
mod link;
mod menu;
mod network;
mod overlay;
mod process_ref;

pub use dnd::{common_parent, drag_out, drop_on, has_drop_handler};
#[cfg(test)]
pub use drop_target::{fake, file_id, test_drop, test_step, test_target, Step};
pub use drop_target::{accept_drops, ole_init, remove_held_leftovers, Allowed, DropInbox, Held, OsDrop, OsDragFrame};
pub use image::{item_image, kind_image, Image};
pub use link::{create_shortcut, read_shortcut};
pub use menu::{invoke_error, MenuItem, ShellMenu};
pub use network::{network_items, network_items_with, open_item, NetItem, NETWORK};
pub use overlay::Overlays;
pub use process_ref::{keep_process, process_held, wait_for_the_shell};

use std::path::Path;

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{ILFindLastID, ILFree, IShellFolder, SHBindToParent, SHParseDisplayName};

use crate::win::wide;

/// Dispatches pending window messages of the calling thread (shell
/// extensions living on an STA thread rely on it).
pub fn pump_messages() {
    use windows::Win32::UI::WindowsAndMessaging::{DispatchMessageW, PeekMessageW, TranslateMessage, MSG, PM_REMOVE};
    unsafe {
        let mut msg = MSG::default();
        while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}

/// When this thread put data on the clipboard through OLE (for example the
/// "Copy as path" command), renders it so it outlives the thread.
pub fn flush_own_clipboard() {
    use windows::Win32::System::Threading::GetCurrentThreadId;
    use windows::Win32::UI::WindowsAndMessaging::GetWindowThreadProcessId;
    unsafe {
        let Ok(owner) = windows::Win32::System::DataExchange::GetClipboardOwner() else { return };
        if !owner.is_invalid() && GetWindowThreadProcessId(owner, None) == GetCurrentThreadId() {
            let _ = windows::Win32::System::Ole::OleFlushClipboard();
        }
    }
}

/// Initializes COM for the calling thread (single-threaded apartment).
pub fn com_init() {
    #[cfg(test)]
    pin_loaded_dlls();
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    // Ignored shell extensions are kept out of every thread that talks to the shell.
    crate::shell_block::register_on_this_thread();
}

/// Tests pin every DLL loaded from now on, so that none is unloaded. A
/// thread with COM ends after each test, and with it COM unloads the shell
/// extensions it loaded, while threads of their own still run in them
/// (TortoiseGit's): the process crashes, or hangs while Windows reports it.
#[cfg(test)]
fn pin_loaded_dlls() {
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        #[repr(C)]
        struct Loaded {
            flags: u32,
            full_name: *const core::ffi::c_void,
            base_name: *const core::ffi::c_void,
            base: *const u8,
            size: u32,
        }
        type Notify = unsafe extern "system" fn(u32, *const Loaded, *mut core::ffi::c_void);
        type Register = unsafe extern "system" fn(u32, Notify, *mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32;
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetModuleHandleExW(flags: u32, address: *const u8, module: *mut isize) -> i32;
            fn GetModuleHandleW(name: *const u16) -> isize;
            fn GetProcAddress(module: isize, name: *const u8) -> *const core::ffi::c_void;
        }
        const LOADED: u32 = 1;
        const PIN_FROM_ADDRESS: u32 = 0x1 | 0x4;
        unsafe extern "system" fn notify(reason: u32, data: *const Loaded, _: *mut core::ffi::c_void) {
            if reason == LOADED {
                let mut module = 0isize;
                unsafe { GetModuleHandleExW(PIN_FROM_ADDRESS, (*data).base, &mut module) };
            }
        }
        let ntdll = unsafe { GetModuleHandleW(wide("ntdll.dll").as_ptr()) };
        let register = unsafe { GetProcAddress(ntdll, c"LdrRegisterDllNotification".as_ptr().cast()) };
        assert!(!register.is_null(), "LdrRegisterDllNotification");
        let register: Register = unsafe { std::mem::transmute(register) };
        let mut cookie = std::ptr::null_mut();
        unsafe { register(0, notify, std::ptr::null_mut(), &mut cookie) };
    });
}

/// Runs `work` on a thread with COM that no other work is using. Then keeps
/// dispatching the thread's messages for `linger`: shell extensions may
/// finish their work through them.
/// The thread is one of `on_sta`: it never ends, and takes the next work.
pub fn spawn_sta(linger: std::time::Duration, work: impl FnOnce() + Send + 'static) {
    on_sta(None, move || {
        work();
        let until = std::time::Instant::now() + linger;
        move || match until.saturating_duration_since(std::time::Instant::now()) {
            left if !left.is_zero() => Next::Wait(Some(left)),
            _ => Next::Done,
        }
    });
}

/// What work on a thread of `on_sta` asks for next.
pub enum Next {
    /// To be called again once its `Wake` wakes, a message arrives, or this
    /// long has passed (`None`: no limit).
    Wait(Option<std::time::Duration>),
    /// It is over: the thread takes the next work.
    Done,
}

/// Wakes the threads running work of `on_sta` given it, once for each call.
#[derive(Clone)]
pub struct Wake(std::sync::Arc<Semaphore>);

struct Semaphore(isize);

impl Drop for Semaphore {
    fn drop(&mut self) {
        unsafe { windows_sys::Win32::Foundation::CloseHandle(self.0 as _) };
    }
}

impl Default for Wake {
    fn default() -> Self {
        let h = unsafe { windows_sys::Win32::System::Threading::CreateSemaphoreW(std::ptr::null(), 0, i32::MAX, std::ptr::null()) };
        Self(std::sync::Arc::new(Semaphore(h as isize)))
    }
}

impl Wake {
    pub fn wake(&self) {
        unsafe { windows_sys::Win32::System::Threading::ReleaseSemaphore(self.0 .0 as _, 1, std::ptr::null_mut()) };
    }
}

/// Runs `start` on a thread with COM (single-threaded apartment), then the
/// work it returns (made on the thread: it may hold COM objects), calling it
/// at first and then each time `wake` wakes, a message arrives, or the time
/// it asked for has passed, until it returns `Next::Done`. In between, the
/// thread dispatches its messages: shell extensions living on it rely on
/// them, and some finish their work through them.
/// The threads never end: one free takes the next work. When a thread with
/// COM ends, COM unloads the shell extensions it loaded, while threads of
/// their own may still run in them (#279, #294).
pub fn on_sta<W: FnMut() -> Next + 'static>(wake: Option<Wake>, start: impl FnOnce() -> W + Send + 'static) {
    let job: StaJob = (Box::new(move || Box::new(start()) as Box<dyn FnMut() -> Next>), wake);
    if let Some((_, sta)) = FREE_STA.lock().unwrap_or_else(|e| e.into_inner()).pop() {
        *sta.job.lock().unwrap_or_else(|e| e.into_inner()) = Some(job);
        sta.wake.wake();
        return;
    }
    let sta = std::sync::Arc::new(Sta { wake: Wake::default(), job: std::sync::Mutex::new(Some(job)) });
    #[cfg(test)]
    STA_STARTED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let _ = std::thread::Builder::new().name("shell-sta".into()).spawn(move || {
        com_init();
        loop {
            let (start, wake) = loop {
                if let Some(job) = sta.job.lock().unwrap_or_else(|e| e.into_inner()).take() {
                    break job;
                }
                pump_messages();
                wait_for(Some(&sta.wake), None);
            };
            // Work that panics is dropped (its askers told by what it held
            // being dropped: channels closing, `EndRead`), and the thread
            // goes on: it must not end (see above).
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut work = start();
                loop {
                    pump_messages();
                    match work() {
                        Next::Done => break,
                        Next::Wait(timeout) => {
                            pump_messages();
                            wait_for(wake.as_ref(), timeout);
                        }
                    }
                }
            }));
            drop(wake);
            FREE_STA.lock().unwrap_or_else(|e| e.into_inner()).push((std::thread::current().id(), sta.clone()));
        }
    });
}

/// Waits until `wake` wakes, a message arrives, or `timeout` passes.
fn wait_for(wake: Option<&Wake>, timeout: Option<std::time::Duration>) {
    use windows_sys::Win32::System::Threading::INFINITE;
    use windows_sys::Win32::UI::WindowsAndMessaging::{MsgWaitForMultipleObjectsEx, MWMO_INPUTAVAILABLE, QS_ALLINPUT};
    let ms = timeout.map_or(INFINITE, |t| t.as_micros().div_ceil(1000).min(INFINITE as u128 - 1) as u32);
    let handles: Vec<windows_sys::Win32::Foundation::HANDLE> = wake.map(|w| w.0 .0 as _).into_iter().collect();
    unsafe { MsgWaitForMultipleObjectsEx(handles.len() as u32, handles.as_ptr(), ms, QS_ALLINPUT, MWMO_INPUTAVAILABLE) };
}

type StaJob = (Box<dyn FnOnce() -> Box<dyn FnMut() -> Next> + Send>, Option<Wake>);

/// A thread of `on_sta`, and the work handed to it.
struct Sta {
    wake: Wake,
    job: std::sync::Mutex<Option<StaJob>>,
}

/// Threads of `on_sta` waiting for work.
static FREE_STA: std::sync::Mutex<Vec<(std::thread::ThreadId, std::sync::Arc<Sta>)>> = std::sync::Mutex::new(Vec::new());

/// Threads of `on_sta` started.
#[cfg(test)]
static STA_STARTED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether the thread `id` of `on_sta` waits for work.
#[cfg(test)]
pub fn sta_is_free(id: std::thread::ThreadId) -> bool {
    FREE_STA.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|(t, _)| *t == id)
}

struct Pidls(Vec<*mut ITEMIDLIST>);

impl Pidls {
    /// The item IDs of `paths`; those already made are freed when one fails.
    fn parse<'a>(paths: impl IntoIterator<Item = &'a Path>) -> windows::core::Result<Self> {
        let mut pidls = Pidls(Vec::new());
        for p in paths {
            pidls.0.push(parse(p)?);
        }
        Ok(pidls)
    }
}

impl Drop for Pidls {
    fn drop(&mut self) {
        for p in &self.0 {
            unsafe { ILFree(Some(*p as *const _)) };
        }
    }
}

/// What the shell is not given a path for: one with a name ending in a dot
/// or a space (`fsutil::win32_alters`). It takes `x.` for `x`, and `\\?\`
/// it refuses: a menu, a drag or a drop of it would act on `x`, the menu
/// of its empty area make or paste in `x` (#583, #592). Nor one with a
/// device's name alone (`CON`, `nul`), which it takes no item by: refused
/// as the others, before it fails with ERROR_BAD_DEVICE (#608).
fn invalid_name() -> windows::core::Error {
    windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_INVALID_NAME.0).into()
}

/// The shell's `T` for `paths` (a context menu, a data object, a drop
/// target), asked of the first one's folder, after their item IDs: kept
/// until the object is released. The others must be in the same folder, or
/// the folder takes them for its own items of the same names.
unsafe fn ui_object<T: Interface>(hwnd: HWND, paths: &[&Path]) -> windows::core::Result<(Pidls, T)> {
    let pidls = Pidls::parse(paths.iter().copied())?;
    let first = *pidls.0.first().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
    let parent: IShellFolder = SHBindToParent(first, None)?;
    let children: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|p| ILFindLastID(*p) as *const _).collect();
    let object = parent.GetUIObjectOf(hwnd, &children, None)?;
    Ok((pidls, object))
}

/// The item ID of `path`. One the shell would take for another item is
/// refused as a name it does not take (see `invalid_name`).
fn parse(path: &Path) -> windows::core::Result<*mut ITEMIDLIST> {
    if crate::fsutil::win32_alters(path) {
        return Err(invalid_name());
    }
    let w = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)? };
    Ok(pidl)
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Foundation::{LPARAM, WPARAM};

    #[test]
    fn com_threads_are_kept_and_take_the_next_work() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let run = |linger: u64| {
            let (tx, rx) = std::sync::mpsc::channel();
            spawn_sta(std::time::Duration::from_millis(linger), move || {
                let _ = tx.send(std::thread::current().id());
            });
            rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the work ran")
        };
        // Back among the free threads once the work is over: not ended.
        let wait_free = |id: std::thread::ThreadId| {
            let start = std::time::Instant::now();
            while !sta_is_free(id) {
                assert!(start.elapsed() < std::time::Duration::from_secs(30), "the thread did not wait for work again");
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let first = run(0);
        wait_free(first);
        // Threads given back by earlier tests only add to the free ones.
        let started = STA_STARTED.load(std::sync::atomic::Ordering::SeqCst);
        for _ in 0..3 {
            let t = run(0);
            wait_free(t);
        }
        assert_eq!(STA_STARTED.load(std::sync::atomic::Ordering::SeqCst), started, "free threads took the work");
        // A thread still busy (here lingering) is not handed more work.
        let lingering = run(3000);
        let other = run(0);
        assert_ne!(other, lingering, "another thread took it");
        wait_free(other);
        wait_free(lingering);
    }

    #[test]
    fn work_on_a_kept_thread_is_woken_and_handed_its_messages() {
        use windows::Win32::System::Threading::GetCurrentThreadId;
        use windows::Win32::UI::WindowsAndMessaging::{PostThreadMessageW, WM_APP};
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let wake = Wake::default();
        let (tx, rx) = std::sync::mpsc::channel();
        let (go, calls) = (std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0)), std::sync::mpsc::channel::<usize>());
        let (asked, calls_tx) = (go.clone(), calls.0);
        on_sta(Some(wake.clone()), move || {
            let _ = tx.send((std::thread::current().id(), unsafe { GetCurrentThreadId() }));
            move || {
                let n = asked.load(std::sync::atomic::Ordering::SeqCst);
                let _ = calls_tx.send(n);
                if n == 2 {
                    Next::Done
                } else {
                    Next::Wait(None)
                }
            }
        });
        // Called again for other messages too: the call that saw `n`.
        let called_with = |n: usize| loop {
            let got = calls.1.recv_timeout(std::time::Duration::from_secs(5)).expect("not called within 5 s");
            if got == n {
                break;
            }
            assert!(got < n, "called with {got}");
        };
        let (id, os_id) = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the work ran");
        called_with(0);
        // Woken with no time limit: through its `Wake`...
        go.store(1, std::sync::atomic::Ordering::SeqCst);
        wake.wake();
        called_with(1);
        // ... and by a message to the thread.
        go.store(2, std::sync::atomic::Ordering::SeqCst);
        unsafe { PostThreadMessageW(os_id, WM_APP, WPARAM(0), LPARAM(0)) }.unwrap();
        called_with(2);
        // Over: the thread waits for the next work.
        let start = std::time::Instant::now();
        while !sta_is_free(id) {
            assert!(start.elapsed() < std::time::Duration::from_secs(30), "the thread did not wait for work again");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn dlls_loaded_in_tests_stay_loaded() {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn LoadLibraryW(name: *const u16) -> isize;
            fn FreeLibrary(module: isize) -> i32;
            fn GetModuleHandleW(name: *const u16) -> isize;
        }
        com_init();
        let name = wide("pdh.dll");
        let module = unsafe { LoadLibraryW(name.as_ptr()) };
        assert_ne!(module, 0);
        unsafe { FreeLibrary(module) };
        assert_ne!(unsafe { GetModuleHandleW(name.as_ptr()) }, 0, "still loaded");
    }
}
