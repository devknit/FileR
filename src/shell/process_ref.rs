//! What keeps FileR's process from ending while the shell works for it in
//! the background (#560).
//!
//! A command of a context menu that FileR does not run itself runs in its
//! process (`ShellMenu::invoke`), and some go on on threads of their own
//! once `InvokeCommand` returned, writing files. Measured: Send to >
//! Compressed (zipped) folder returned within 10 ms, then wrote the zip for
//! about 10 s (384 MB), showing its progress dialog; the process ended 3 s
//! in, the zip was left cut short (147 MB) under the name it is to have,
//! not a zip any more. The shell has its host keep the process for such
//! work, as Explorer does: the host hands it an object
//! (`SHSetInstanceExplorer`), which the work holds while it runs
//! (`SHGetInstanceExplorer`, `SHCreateThread` with `CTF_PROCESS_REF`), and
//! the host does not end while it is held. Measured: the zip's work holds
//! it from its first milliseconds until the zip is written. FileR hands it
//! one as it starts (`keep_process`), and waits for it to be let go as it
//! ends, its own windows hidden.
//!
//! Properties (a property sheet) hold it too, as long as they are open, and
//! a folder's size goes on being counted until they close. Those go with
//! FileR, as they did before (#555): asked to close as it ends, their work
//! is given a while to let go (see `Looking`).

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use windows::core::{IUnknown, Interface, GUID, HRESULT};
use windows::Win32::Foundation::{E_NOINTERFACE, E_POINTER, S_OK};
use windows::Win32::System::Com::IAgileObject;
use windows::Win32::UI::Shell::SHSetInstanceExplorer;

/// How long the end of the process waits for the work holding it while no
/// window of the work is shown but property sheets, asked to close: some
/// shows none, and one that never lets go must not keep the process for
/// good. While one is shown (a progress dialog, which the user sees and may
/// cancel), the work is waited for as long as it takes.
const UNSEEN: Duration = Duration::from_secs(5);

/// How often the end of the process looks whether the work shows a window.
const LOOK_AGAIN: Duration = Duration::from_millis(100);

/// The references the shell's work holds on the process (on the object
/// handed to it).
pub struct Holds {
    count: Mutex<usize>,
    released: Condvar,
    /// How many times it was taken, in tests.
    #[cfg(test)]
    taken: std::sync::atomic::AtomicUsize,
}

impl Holds {
    pub const fn new() -> Self {
        Self {
            count: Mutex::new(0),
            released: Condvar::new(),
            #[cfg(test)]
            taken: std::sync::atomic::AtomicUsize::new(0),
        }
    }

    fn add(&self) -> u32 {
        #[cfg(test)]
        self.taken.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let mut n = self.count.lock().unwrap_or_else(|e| e.into_inner());
        *n += 1;
        *n as u32
    }

    fn release(&self) -> u32 {
        let mut n = self.count.lock().unwrap_or_else(|e| e.into_inner());
        *n = n.saturating_sub(1);
        if *n == 0 {
            self.released.notify_all();
        }
        *n as u32
    }

    /// Whether the work holds the process.
    pub fn held(&self) -> bool {
        *self.count.lock().unwrap_or_else(|e| e.into_inner()) > 0
    }

    /// Waits up to `timeout` for the work to let go of the process: whether
    /// it did.
    pub fn wait(&self, timeout: Duration) -> bool {
        let n = self.count.lock().unwrap_or_else(|e| e.into_inner());
        let (n, _) = self.released.wait_timeout_while(n, timeout, |n| *n > 0).unwrap_or_else(|e| e.into_inner());
        *n == 0
    }

    /// The process ends: waits for the work holding it, as long as it shows
    /// a window (`look`, which also closes those that are to go), and
    /// `unseen` more once it shows none, having first hidden the app's own
    /// windows (`hide`) if it is to wait. Whether it let go.
    fn end(&self, hide: impl FnOnce(), mut look: impl FnMut() -> bool, unseen: Duration) -> bool {
        if !self.held() {
            return true;
        }
        hide();
        let mut seen = Instant::now();
        loop {
            if look() {
                seen = Instant::now();
            } else if seen.elapsed() >= unseen {
                return self.wait(Duration::ZERO);
            }
            if self.wait(unseen.saturating_sub(seen.elapsed()).min(LOOK_AGAIN)) {
                return true;
            }
        }
    }
}

/// The object handed to the shell: an `IUnknown` (agile, free-threaded as
/// the shell asks), static, its references counted in `holds`.
#[repr(C)]
struct Object {
    vtbl: &'static Vtbl,
    holds: &'static Holds,
}

#[repr(C)]
struct Vtbl {
    query_interface: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> HRESULT,
    add_ref: unsafe extern "system" fn(*mut c_void) -> u32,
    release: unsafe extern "system" fn(*mut c_void) -> u32,
}

static VTBL: Vtbl = Vtbl { query_interface, add_ref, release };

unsafe extern "system" fn query_interface(this: *mut c_void, iid: *const GUID, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if !iid.is_null() && (*iid == IUnknown::IID || *iid == IAgileObject::IID) {
        add_ref(this);
        *out = this;
        return S_OK;
    }
    *out = std::ptr::null_mut();
    E_NOINTERFACE
}

unsafe extern "system" fn add_ref(this: *mut c_void) -> u32 {
    (*(this as *const Object)).holds.add()
}

unsafe extern "system" fn release(this: *mut c_void) -> u32 {
    (*(this as *const Object)).holds.release()
}

impl Object {
    const fn new(holds: &'static Holds) -> Self {
        Self { vtbl: &VTBL, holds }
    }

    /// Hands `object` to the shell for its work to hold (`None`: takes the
    /// one handed back, the work holding it still holding it).
    fn hand_over(object: Option<&'static Self>) {
        let raw = object.map_or(std::ptr::null_mut(), |o| o as *const Self as *mut c_void);
        unsafe { SHSetInstanceExplorer(IUnknown::from_raw_borrowed(&raw)) };
    }
}

static HOLDS: Holds = Holds::new();
static OBJECT: Object = Object::new(&HOLDS);

/// FileR's UI thread: the one that handed the object over (`keep_process`),
/// whose windows are FileR's own. 0: none handed over.
static UI_THREAD: AtomicU32 = AtomicU32::new(0);

/// Hands the shell the object its work holds to keep the process (see the
/// module), once, from FileR's UI thread. The process then waits for the
/// work as it ends, after `main` returns.
pub fn keep_process() {
    unsafe extern "C" {
        fn atexit(f: extern "C" fn()) -> i32;
    }
    extern "C" fn at_exit() {
        end_process();
    }
    static ONCE: std::sync::Once = std::sync::Once::new();
    ONCE.call_once(|| {
        UI_THREAD.store(unsafe { windows_sys::Win32::System::Threading::GetCurrentThreadId() }, Ordering::SeqCst);
        Object::hand_over(Some(&OBJECT));
        unsafe {
            atexit(at_exit);
        }
    });
}

/// The process ends: the shell is given nothing more to hold it with, and
/// the work holding it is waited for (see `UNSEEN`), Properties closed (see
/// `Looking`). FileR's windows are hidden meanwhile: winit destroys them in
/// its event loop, over by then, and they would stay until the process
/// ends, answering nothing (measured: the main window stayed 7 s after it
/// was closed, the zip being written). Whether it let go.
fn end_process() -> bool {
    Object::hand_over(None);
    let mut looking = Looking::new(false);
    HOLDS.end(crate::platform::hide_thread_windows, || looking.look(), UNSEEN)
}

/// Whether the shell's work holds the process (see the module).
pub fn process_held() -> bool {
    HOLDS.held()
}

/// Waits for the shell's work to let go of the process as its end does
/// (see `end_process`), FileR going on meanwhile: before an update
/// restarts it, which ends the process at once (#560). Properties are
/// closed only once nothing else of the work is shown, and once (see
/// `Looking`). Whether it let go.
pub fn wait_for_the_shell() -> bool {
    let mut looking = Looking::new(true);
    HOLDS.end(|| {}, || looking.look(), UNSEEN)
}

/// What is done with the windows the shell's work shows, as its end is
/// waited for (`look`).
struct Looking {
    /// FileR goes on meanwhile (an update's restart waits): property sheets
    /// are closed only once nothing else is shown (a zip done), and once:
    /// Properties the user opens as a zip is being written stay while it
    /// is. Otherwise (FileR ends) each is closed as soon as it is seen, as
    /// they go with FileR (#555).
    going_on: bool,
    /// The property sheets asked to close, each once.
    asked: Vec<isize>,
    /// They were (`going_on`).
    closed: bool,
}

impl Looking {
    fn new(going_on: bool) -> Self {
        Self { going_on, asked: Vec::new(), closed: false }
    }

    /// Looks at the windows the shell's work shows (`work_windows`),
    /// property sheets (Properties) asked to close as told; their work, a
    /// folder's size being counted, then lets go, or is given `UNSEEN` to.
    /// Whether another one is shown (the progress of a zip being written,
    /// which closing would call off), the work then waited for as long as
    /// it is.
    fn look(&mut self) -> bool {
        use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE};
        let windows = work_windows(&self.asked);
        let shown = windows.iter().any(|&(_, sheet)| !sheet);
        if !self.going_on || !(shown || self.closed) {
            self.closed = true;
            for (hwnd, _) in windows.into_iter().filter(|&(_, sheet)| sheet) {
                if !self.asked.contains(&hwnd) {
                    self.asked.push(hwnd);
                    unsafe {
                        PostMessageW(hwnd as _, WM_CLOSE, 0, 0);
                    }
                }
            }
        }
        shown
    }
}

/// The top-level windows of the process shown by threads other than
/// FileR's UI thread (the calling one if none was told, see `UI_THREAD`),
/// each with whether it is a property sheet: those `asked` to close are
/// taken for ones still, not asked again (one whose thread does not answer,
/// busy closing or stuck, would be taken for a progress dialog, and waited
/// for as long as it is shown). Others only if they can be seen (`seen`).
fn work_windows(asked: &[isize]) -> Vec<(isize, bool)> {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::System::Threading::{GetCurrentProcessId, GetCurrentThreadId};
    use windows_sys::Win32::UI::WindowsAndMessaging::{EnumWindows, GetWindowThreadProcessId, IsWindowVisible};
    struct Found {
        ui: u32,
        windows: Vec<isize>,
    }
    unsafe extern "system" fn each(hwnd: HWND, found: LPARAM) -> BOOL {
        let found = &mut *(found as *mut Found);
        let mut pid = 0;
        let thread = GetWindowThreadProcessId(hwnd, &mut pid);
        if pid == GetCurrentProcessId() && thread != found.ui && IsWindowVisible(hwnd) != 0 {
            found.windows.push(hwnd as isize);
        }
        1
    }
    let ui = match UI_THREAD.load(Ordering::SeqCst) {
        0 => unsafe { GetCurrentThreadId() },
        t => t,
    };
    let mut found = Found { ui, windows: Vec::new() };
    unsafe {
        EnumWindows(Some(each), &mut found as *mut Found as LPARAM);
    }
    found
        .windows
        .into_iter()
        .filter_map(|h| if asked.contains(&h) || is_property_sheet(h) { Some((h, true)) } else { seen(h).then_some((h, false)) })
        .collect()
}

/// Whether `hwnd`, a visible window, can be seen, or brought back to be:
/// minimized, or on another virtual desktop (cloaked by the shell), it can.
/// Not if it has no size, is off every monitor, or is cloaked by its app
/// and not by the shell: nothing would close it, the work it is of waited
/// for for good. Cloaked otherwise (only as its owner is), it counts: the
/// work, a zip being written, is not to be cut short for a guess.
fn seen(hwnd: isize) -> bool {
    use windows_sys::Win32::Foundation::RECT;
    use windows_sys::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows_sys::Win32::Graphics::Gdi::{MonitorFromWindow, MONITOR_DEFAULTTONULL};
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, IsIconic};
    let mut cloaked = 0u32;
    let got = unsafe { DwmGetWindowAttribute(hwnd as _, DWMWA_CLOAKED as _, &mut cloaked as *mut u32 as _, 4) } == 0;
    if got && cloaked_for_good(cloaked) {
        return false;
    }
    if unsafe { IsIconic(hwnd as _) } != 0 {
        return true;
    }
    let mut rect: RECT = unsafe { std::mem::zeroed() };
    let placed = unsafe { GetWindowRect(hwnd as _, &mut rect) } != 0;
    placed && rect.right > rect.left && rect.bottom > rect.top && !unsafe { MonitorFromWindow(hwnd as _, MONITOR_DEFAULTTONULL) }.is_null()
}

/// Whether a window cloaked so (`DWMWA_CLOAKED`) is not to be seen, nor
/// brought back to be: cloaked by its app (`DWM_CLOAKED_APP`), not by the
/// shell (on another virtual desktop). Only as its owner is
/// (`DWM_CLOAKED_INHERITED`), it may be.
fn cloaked_for_good(cloaked: u32) -> bool {
    const DWM_CLOAKED_APP: u32 = 1;
    const DWM_CLOAKED_SHELL: u32 = 2;
    cloaked & DWM_CLOAKED_APP != 0 && cloaked & DWM_CLOAKED_SHELL == 0
}

/// Whether `hwnd` is a property sheet (Properties): it answers
/// `PSM_GETTABCONTROL` with a tab control of its own. Another dialog (the
/// progress of a zip being written) does not.
fn is_property_sheet(hwnd: isize) -> bool {
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetClassNameW, IsChild, SendMessageTimeoutW, SMTO_ABORTIFHUNG, WM_USER};
    const PSM_GETTABCONTROL: u32 = WM_USER + 116;
    let mut tab = 0usize;
    let answered = unsafe { SendMessageTimeoutW(hwnd as _, PSM_GETTABCONTROL, 0, 0, SMTO_ABORTIFHUNG, 500, &mut tab) } != 0;
    if !answered || tab == 0 || unsafe { IsChild(hwnd as _, tab as _) } == 0 {
        return false;
    }
    let mut class = [0u16; 32];
    let n = unsafe { GetClassNameW(tab as _, class.as_mut_ptr(), class.len() as i32) };
    String::from_utf16_lossy(&class[..n.max(0) as usize]) == "SysTabControl32"
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Arc;

    impl Object {
        /// As the `IUnknown` it is, holding no reference of its own.
        fn unknown(&'static self) -> std::mem::ManuallyDrop<IUnknown> {
            std::mem::ManuallyDrop::new(unsafe { IUnknown::from_raw(self as *const Self as *mut c_void) })
        }
    }

    /// Taken through `QueryInterface` (as the shell's work does), the object
    /// holds the process until let go. Ending waits for it while its work
    /// shows a window, `unseen` longer than that while it shows none, and
    /// not at all once none holds it; the app's windows are hidden first if
    /// it waits (#560).
    #[test]
    fn ending_waits_for_the_work_as_long_as_it_shows_a_window() {
        static HOLDS: Holds = Holds::new();
        static OBJECT: Object = Object::new(&HOLDS);
        let start = Instant::now();
        assert!(HOLDS.end(|| panic!("hid the windows, none holding"), || false, Duration::from_secs(20)), "none held");
        assert!(start.elapsed() < Duration::from_secs(1), "waited {:?} with none held", start.elapsed());
        let held: IUnknown = OBJECT.unknown().cast().unwrap();
        assert!(HOLDS.held());
        let shown = Arc::new(AtomicBool::new(true));
        let hidden = Arc::new(AtomicBool::new(false));
        let start = Instant::now();
        let ending = {
            let (shown, hidden) = (shown.clone(), hidden.clone());
            std::thread::spawn(move || (HOLDS.end(move || hidden.store(true, Ordering::SeqCst), move || shown.load(Ordering::SeqCst), Duration::from_millis(300)), start.elapsed()))
        };
        std::thread::sleep(Duration::from_millis(1000));
        let ended_while_shown = ending.is_finished();
        let hidden_while_waiting = hidden.load(Ordering::SeqCst);
        drop(held);
        let (all, took) = ending.join().unwrap();
        assert!(!ended_while_shown, "gave up on work showing a window");
        assert!(hidden_while_waiting, "the app's windows not hidden while waiting");
        assert!(all && took >= Duration::from_millis(900) && took < Duration::from_secs(10), "{all} {took:?}");
        assert!(!HOLDS.held());
        // Held, showing nothing: given up `unseen` after.
        let stuck: IAgileObject = OBJECT.unknown().cast().unwrap();
        let start = Instant::now();
        assert!(!HOLDS.end(|| {}, || false, Duration::from_millis(300)));
        let took = start.elapsed();
        assert!(took >= Duration::from_millis(300) && took < Duration::from_secs(5), "{took:?}");
        // Once shown, the wait starts again from there.
        shown.store(false, Ordering::SeqCst);
        let looks = std::sync::atomic::AtomicUsize::new(0);
        let start = Instant::now();
        assert!(!HOLDS.end(|| {}, || looks.fetch_add(1, Ordering::SeqCst) < 3, Duration::from_millis(300)));
        assert!(start.elapsed() >= Duration::from_millis(500), "{:?}", start.elapsed());
        drop(stuck);
        assert!(!HOLDS.held());
        assert_eq!(unsafe { OBJECT.unknown().query(&GUID::from_u128(0x1234), &mut std::ptr::null_mut()) }, E_NOINTERFACE);
        assert!(!HOLDS.held());
    }

    /// The object handed to the shell is the one its work gets
    /// (`SHGetInstanceExplorer`), held until let go; taken back, the work
    /// gets none.
    #[test]
    fn the_shell_hands_its_work_the_object() {
        use windows::Win32::UI::Shell::SHGetInstanceExplorer;
        static HOLDS: Holds = Holds::new();
        static OBJECT: Object = Object::new(&HOLDS);
        let _guard = crate::test_lock();
        Object::hand_over(Some(&OBJECT));
        let got = unsafe { SHGetInstanceExplorer() };
        Object::hand_over(None);
        let got = got.unwrap();
        assert_eq!(got.as_raw(), &OBJECT as *const Object as *mut c_void);
        assert!(HOLDS.held());
        drop(got);
        assert!(!HOLDS.held());
        assert!(unsafe { SHGetInstanceExplorer() }.is_err(), "taken back");
    }

    #[link(name = "user32")]
    extern "system" {
        fn CreateDesktopW(name: *const u16, device: *const u16, mode: *const c_void, flags: u32, access: u32, attributes: *const c_void) -> isize;
        fn CloseDesktop(desktop: isize) -> i32;
        fn SetThreadDesktop(desktop: isize) -> i32;
    }

    /// A desktop of its own, for the windows a test shows not to be seen,
    /// nor to take the foreground (from the user, or from another test);
    /// closed as dropped, once no thread is on it.
    struct Desktop {
        handle: isize,
        name: Vec<u16>,
    }

    impl Desktop {
        /// `None` if none can be made: what would show windows is then not
        /// tried.
        fn new() -> Option<Self> {
            const GENERIC_ALL: u32 = 0x1000_0000;
            static MADE: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let name = crate::win::wide(format!("filer-test-{}-{}", std::process::id(), MADE.fetch_add(1, Ordering::SeqCst)));
            let handle = unsafe { CreateDesktopW(name.as_ptr(), std::ptr::null(), std::ptr::null(), 0, GENERIC_ALL, std::ptr::null()) };
            if handle == 0 {
                eprintln!("no desktop of its own ({}): not tried", std::io::Error::last_os_error());
                return None;
            }
            Some(Self { handle, name })
        }

        /// Runs `work` on a thread of its own, on the desktop: the windows
        /// it shows are there, and those it looks for.
        fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> std::thread::JoinHandle<T> {
            let handle = self.handle;
            std::thread::spawn(move || {
                assert_ne!(unsafe { SetThreadDesktop(handle) }, 0, "not on the desktop: {}", std::io::Error::last_os_error());
                work()
            })
        }
    }

    impl Drop for Desktop {
        fn drop(&mut self) {
            unsafe {
                CloseDesktop(self.handle);
            }
        }
    }

    /// A window of class `class` on the calling thread, at `x`, `y`, `w` ×
    /// `h`, `style` (`WS_VISIBLE`: shown), not taking the foreground.
    fn make_window(class: &str, style: u32, (x, y, w, h): (i32, i32, i32, i32)) -> isize {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP};
        let class = crate::win::wide(class);
        unsafe { CreateWindowExW(WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW, class.as_ptr(), std::ptr::null(), WS_POPUP | style, x, y, w, h, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) as isize }
    }

    /// Dispatches the calling thread's messages until told to stop, as the
    /// work's threads do.
    fn pump_until(stop: &std::sync::mpsc::Receiver<()>) {
        while stop.try_recv().is_err() {
            crate::shell::pump_messages();
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// The windows the shell's work shows, told apart: one that can be seen
    /// counts as the work's, waited for, not closed (a dialog, as the
    /// progress of a zip being written is, not taken for a property sheet).
    /// Not one hidden, of no size, off every monitor, or cloaked by its app:
    /// nothing would close it, the work waited for for good. One asked to
    /// close is taken for a property sheet still, not asked again (#560).
    #[test]
    fn the_windows_of_the_work_are_told_apart() {
        use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CLOAK};
        use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, IsWindow, ShowWindow, SW_SHOWNOACTIVATE, WS_VISIBLE};
        let Some(desktop) = Desktop::new() else { return };
        let (tx, rx) = std::sync::mpsc::channel();
        let (done, done_rx) = std::sync::mpsc::channel::<()>();
        let other = desktop.run(move || {
            let shown = make_window("#32770", WS_VISIBLE, (0, 0, 40, 20));
            let hidden = make_window("#32770", 0, (0, 0, 40, 20));
            let off = make_window("STATIC", WS_VISIBLE, (-32000, -32000, 40, 20));
            let flat = make_window("STATIC", WS_VISIBLE, (0, 0, 0, 0));
            let cloaked = make_window("STATIC", 0, (0, 0, 40, 20));
            let on = 1i32;
            let cloak = unsafe { DwmSetWindowAttribute(cloaked as _, DWMWA_CLOAK as _, &on as *const i32 as _, 4) } == 0;
            unsafe {
                ShowWindow(cloaked as _, SW_SHOWNOACTIVATE);
            }
            let windows = [shown, hidden, off, flat, cloaked];
            tx.send((windows, cloak)).unwrap();
            pump_until(&done_rx);
            for w in windows {
                unsafe {
                    DestroyWindow(w as _);
                }
            }
        });
        let ([shown, hidden, off, flat, cloaked], cloak) = rx.recv().unwrap();
        let looked = desktop
            .run(move || {
                let windows = work_windows(&[]);
                let mut looking = Looking::new(false);
                let waited = looking.look();
                std::thread::sleep(Duration::from_millis(100));
                let still_there = unsafe { IsWindow(shown as _) } != 0;
                (windows, waited, looking.asked, still_there, work_windows(&[shown]))
            })
            .join();
        done.send(()).unwrap();
        other.join().unwrap();
        let (windows, waited, asked, still_there, once_asked) = looked.unwrap();
        assert!(windows.contains(&(shown, false)), "{windows:?}");
        for (w, what) in [(hidden, "hidden"), (off, "off every monitor"), (flat, "of no size")] {
            assert!(!windows.iter().any(|(h, _)| *h == w), "a window {what} seen: {windows:?}");
        }
        if cloak {
            assert!(!windows.iter().any(|(h, _)| *h == cloaked), "a cloaked window seen: {windows:?}");
        } else {
            eprintln!("a window could not be cloaked: not tried");
        }
        assert!(waited && asked.is_empty() && still_there, "{waited} {asked:?} {still_there}");
        assert!(once_asked.contains(&(shown, true)), "{once_asked:?}");
    }

    /// Only a window cloaked by its app, not by the shell, is taken for one
    /// not to be seen: on another virtual desktop, or cloaked only as its
    /// owner is, it may be, the work it is of waited for (#560).
    #[test]
    fn only_a_window_cloaked_by_its_app_is_not_seen() {
        const APP: u32 = 1;
        const SHELL: u32 = 2;
        const INHERITED: u32 = 4;
        assert!(cloaked_for_good(APP));
        assert!(cloaked_for_good(APP | INHERITED));
        for seen in [0, SHELL, INHERITED, SHELL | INHERITED, APP | SHELL, APP | SHELL | INHERITED] {
            assert!(!cloaked_for_good(seen), "{seen}");
        }
    }

    /// Bytes that do not compress, for the zip to take a while to write.
    fn noise(len: usize, mut seed: u64) -> Vec<u8> {
        (0..len)
            .map(|_| {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                seed as u8
            })
            .collect()
    }

    /// The name of Send to > Compressed (zipped) folder in the Send to menu:
    /// that of its file in the Send To folder.
    fn send_to_zip_name() -> Option<String> {
        use windows_sys::Win32::UI::Shell::{SHGetFileInfoW, SHFILEINFOW, SHGFI_DISPLAYNAME};
        let dir = PathBuf::from(std::env::var_os("APPDATA")?).join(r"Microsoft\Windows\SendTo");
        let file = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).find(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("ZFSendToTarget")))?;
        let mut info: SHFILEINFOW = unsafe { std::mem::zeroed() };
        let ok = unsafe { SHGetFileInfoW(crate::win::wide(&file).as_ptr(), 0, &mut info, std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_DISPLAYNAME) } != 0;
        let name = String::from_utf16_lossy(&info.szDisplayName[..info.szDisplayName.iter().position(|c| *c == 0).unwrap_or(0)]);
        (ok && !name.is_empty()).then_some(name)
    }

    /// How many entries `zip` holds, if it is whole: it ends with the end of
    /// its central directory (no comment), which tells.
    fn zip_entries(zip: &Path) -> Option<u16> {
        let bytes = std::fs::read(zip).ok()?;
        let end = &bytes[bytes.len().checked_sub(22)?..];
        (end[..4] == [b'P', b'K', 5, 6]).then(|| u16::from_le_bytes([end[10], end[11]]))
    }

    /// The item Send to > Compressed (zipped) folder (named `name`) of the
    /// menu of `dir`, which the shell fills in a while after it is first
    /// asked for; `None` if it does not.
    fn send_to_zip(dir: &Path, name: &str) -> Option<(crate::shell::ShellMenu, u32)> {
        for _ in 0..50 {
            let menu = crate::shell::ShellMenu::for_items(0, &[dir.to_path_buf()]).ok()?;
            if let Some(id) = menu.items.iter().flat_map(|i| &i.submenu).find(|i| i.text == name).map(|i| i.id) {
                return Some((menu, id));
            }
            menu.keep_extensions();
            for _ in 0..10 {
                crate::shell::pump_messages();
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        None
    }

    /// Run by `the_process_ends_once_the_zip_the_shell_writes_is_whole` in a
    /// process of its own: Send to > Compressed (zipped) folder on folder
    /// `FILER_ZIP_AT_EXIT`, run as FileR runs a command of a menu that it
    /// does not run itself (on a thread with COM, which goes on dispatching
    /// its messages), then the process ends as FileR's does, as soon as the
    /// work holds it. Ends with 3 if the work did not hold it, 2 if the
    /// shell did not run the command. The work still holding it once the
    /// end waited (given up on: not shown, see `UNSEEN`), the file
    /// `<folder>.held` tells. On folder `FILER_ZIP_WAITING`, the process
    /// ends only once the work let go of it (or a while passed): whether the
    /// shell writes a whole zip here at all.
    #[test]
    #[ignore]
    fn ends_while_the_shell_writes_a_zip() {
        let (dir, waiting) = match (std::env::var_os("FILER_ZIP_AT_EXIT"), std::env::var_os("FILER_ZIP_WAITING")) {
            (Some(d), _) => (PathBuf::from(d), false),
            (None, Some(d)) => (PathBuf::from(d), true),
            _ => return,
        };
        static HELD_AT_EXIT: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
        HELD_AT_EXIT.set(dir.with_extension("held")).unwrap();
        // Run after the end waited for the work (`atexit` runs the last
        // given first).
        extern "C" fn tell_if_held() {
            if process_held() {
                let _ = std::fs::write(HELD_AT_EXIT.get().unwrap(), "");
            }
        }
        unsafe extern "C" {
            fn atexit(f: extern "C" fn()) -> i32;
        }
        unsafe {
            atexit(tell_if_held);
        }
        keep_process();
        let name = send_to_zip_name().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            crate::shell::com_init();
            let found = send_to_zip(&dir, &name);
            tx.send(found.as_ref().is_some_and(|(menu, id)| menu.invoke(0, *id).is_ok())).unwrap();
            loop {
                crate::shell::pump_messages();
                std::thread::sleep(Duration::from_millis(5));
            }
        });
        if !rx.recv().unwrap() {
            std::process::exit(2);
        }
        // The zip is there a few milliseconds before its work holds the
        // process; without, the process ends as the zip is begun.
        let start = Instant::now();
        while HOLDS.taken.load(Ordering::SeqCst) == 0 && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(1));
        }
        let held = HOLDS.taken.load(Ordering::SeqCst) > 0;
        if waiting {
            let start = Instant::now();
            while process_held() && start.elapsed() < Duration::from_secs(60) {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        // As FileR's `main` returns: the C runtime's `exit`, which runs what
        // `atexit` was given, then ends the process.
        unsafe extern "C" {
            fn exit(code: i32) -> !;
        }
        unsafe { exit(if held { 0 } else { 3 }) }
    }

    /// Runs test `name` of this executable (an ignored one, run for it) in a
    /// process of its own, `var` set to `value`, on a desktop of its own:
    /// the windows it shows (a progress dialog, Properties) are not seen,
    /// nor take the foreground. In a job that ends it with this process,
    /// even forced to end: nothing is left on the desktop. How it ended
    /// (`None`: not within `within`, ended then), and how long it took;
    /// `None` if no desktop could be made (not tried).
    fn run_apart(name: &str, var: &str, value: &Path, within: Duration) -> Option<(Option<u32>, Duration)> {
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{CreateProcessW, GetExitCodeProcess, ResumeThread, TerminateProcess, WaitForSingleObject, CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, PROCESS_INFORMATION, STARTUPINFOW};
        #[link(name = "kernel32")]
        extern "system" {
            fn CreateJobObjectW(attributes: *const c_void, name: *const u16) -> *mut c_void;
            fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
            fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        }
        /// `JOBOBJECT_EXTENDED_LIMIT_INFORMATION`.
        #[repr(C)]
        struct Limits {
            user_time: [i64; 2],
            flags: u32,
            working_set: [usize; 2],
            processes: u32,
            affinity: usize,
            priority: u32,
            scheduling: u32,
            io: [u64; 6],
            memory: [usize; 4],
        }
        const EXTENDED_LIMITS: i32 = 9;
        const KILL_ON_JOB_CLOSE: u32 = 0x2000;
        /// Closed as dropped: the job ends what is in it.
        struct Job(*mut c_void);
        impl Drop for Job {
            fn drop(&mut self) {
                unsafe {
                    CloseHandle(self.0);
                }
            }
        }
        let desktop = Desktop::new()?;
        let job = Job(unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) });
        assert!(!job.0.is_null(), "no job: {}", std::io::Error::last_os_error());
        let limits = Limits { flags: KILL_ON_JOB_CLOSE, ..unsafe { std::mem::zeroed() } };
        assert_ne!(unsafe { SetInformationJobObject(job.0, EXTENDED_LIMITS, &limits as *const Limits as *const c_void, std::mem::size_of::<Limits>() as u32) }, 0, "{}", std::io::Error::last_os_error());
        let exe = std::env::current_exe().unwrap();
        let mut line: Vec<u16> = format!("\"{}\" --exact {name} --ignored --test-threads=1", exe.display()).encode_utf16().chain([0]).collect();
        let mut env: Vec<u16> = Vec::new();
        let entry = |k: &std::ffi::OsStr, v: &std::ffi::OsStr| k.encode_wide().chain("=".encode_utf16()).chain(v.encode_wide()).chain([0]).collect::<Vec<u16>>();
        for (k, v) in std::env::vars_os().filter(|(k, _)| k.as_os_str() != std::ffi::OsStr::new(var)) {
            env.extend(entry(&k, &v));
        }
        env.extend(entry(std::ffi::OsStr::new(var), value.as_os_str()));
        env.push(0);
        let mut startup: STARTUPINFOW = unsafe { std::mem::zeroed() };
        startup.cb = std::mem::size_of::<STARTUPINFOW>() as u32;
        startup.lpDesktop = desktop.name.as_ptr() as *mut u16;
        let mut process: PROCESS_INFORMATION = unsafe { std::mem::zeroed() };
        let started = unsafe { CreateProcessW(std::ptr::null(), line.as_mut_ptr(), std::ptr::null(), std::ptr::null(), 0, CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED, env.as_ptr() as *const c_void, std::ptr::null(), &startup, &mut process) } != 0;
        assert!(started, "not started: {}", std::io::Error::last_os_error());
        if unsafe { AssignProcessToJobObject(job.0, process.hProcess) } == 0 {
            let e = std::io::Error::last_os_error();
            unsafe {
                TerminateProcess(process.hProcess, 1);
            }
            panic!("not in the job: {e}");
        }
        unsafe {
            ResumeThread(process.hThread);
        }
        let start = Instant::now();
        let ended = unsafe { WaitForSingleObject(process.hProcess, within.as_millis() as u32) } == WAIT_OBJECT_0;
        let took = start.elapsed();
        let mut code = 0u32;
        unsafe {
            if !ended {
                TerminateProcess(process.hProcess, 1);
                WaitForSingleObject(process.hProcess, 10_000);
            }
            GetExitCodeProcess(process.hProcess, &mut code);
            CloseHandle(process.hProcess);
            CloseHandle(process.hThread);
        }
        drop(job);
        drop(desktop);
        Some((ended.then_some(code), took))
    }

    /// The process ending right after Send to > Compressed (zipped) folder
    /// began, run as FileR runs a command of a menu that it does not run
    /// itself, waits for the zip to be written: it is left whole (#560).
    /// Not tried where the shell does not write it as on a desktop (on
    /// GitHub Actions, #590): its work shows nothing while it takes longer
    /// than the end waits for such (`UNSEEN`), or it does not write a whole
    /// zip though the process waits for it.
    #[test]
    fn the_process_ends_once_the_zip_the_shell_writes_is_whole() {
        if send_to_zip_name().is_none() {
            eprintln!("no Send to > Compressed (zipped) folder: not tried");
            return;
        }
        let dir = std::env::temp_dir().join(format!("filer-process-ref-{}", std::process::id())).join("files");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        std::fs::create_dir_all(&dir).unwrap();
        // About half a second to write: long after the process is ended,
        // before the zip shows its progress.
        for i in 0..4u64 {
            std::fs::write(dir.join(format!("{i}.bin")), noise(4 << 20, i + 1)).unwrap();
        }
        let (zip, held) = (dir.with_extension("zip"), dir.with_extension("held"));
        const CHILD: &str = "shell::process_ref::tests::ends_while_the_shell_writes_a_zip";
        // The four files, and the folder holding them if it is listed.
        let whole = |zip: &Path| zip_entries(zip).is_some_and(|n| n >= 4);
        let ran = run_apart(CHILD, "FILER_ZIP_AT_EXIT", &dir, Duration::from_secs(60));
        let (entries, size, given_up) = (zip_entries(&zip), std::fs::metadata(&zip).map(|m| m.len()), held.exists());
        // Cut short, the process held by the work: whether the shell writes
        // a whole zip here at all, the process ending once the work let go.
        let not_here = ran.as_ref().is_some_and(|(code, _)| *code == Some(0))
            && !whole(&zip)
            && (given_up || {
                let _ = std::fs::remove_file(&zip);
                let waited = run_apart(CHILD, "FILER_ZIP_WAITING", &dir, Duration::from_secs(90));
                waited.is_some_and(|(code, _)| code == Some(0)) && !whole(&zip)
            });
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        let Some((code, took)) = ran else { return };
        if code == Some(2) {
            eprintln!("the shell did not run Send to > Compressed (zipped) folder: not tried");
            return;
        }
        if not_here {
            eprintln!("the shell does not write the zip here as on a desktop ({entries:?} {size:?}, given up on {given_up}, after {took:?}): not tried");
            return;
        }
        assert!(entries.is_some_and(|n| n >= 4), "ended with the zip cut short: {entries:?} {size:?}, given up on {given_up}, ended with {code:?} after {took:?}");
        assert_eq!(code, Some(0), "3: the zip's work did not hold the process");
    }

    /// Shows Properties of `dir` as FileR does (`ShellMenus::properties`),
    /// until their work holds the process (or a while passed: it then ends
    /// without waiting for them). Ends the process, if no property sheet is
    /// shown within a while, with 3 if no window was (the shell shows none
    /// here: not tried), 7 if one was, not told for a property sheet.
    fn show_properties_held(dir: PathBuf) {
        let before = HOLDS.taken.load(Ordering::SeqCst);
        let there: Vec<isize> = work_windows(&[]).into_iter().map(|(h, _)| h).collect();
        crate::shell::spawn_sta(Duration::from_secs(2), move || {
            let _ = crate::platform::show_properties(&dir);
        });
        let start = Instant::now();
        let mut shown = false;
        loop {
            let windows = work_windows(&[]);
            if windows.iter().any(|(_, sheet)| *sheet) {
                break;
            }
            shown |= windows.iter().any(|(h, _)| !there.contains(h));
            if start.elapsed() > Duration::from_secs(20) {
                std::process::exit(if shown { 7 } else { 3 });
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let start = Instant::now();
        while HOLDS.taken.load(Ordering::SeqCst) == before && start.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Whether a property sheet of the process is shown.
    fn sheet_shown() -> bool {
        work_windows(&[]).iter().any(|(_, sheet)| *sheet)
    }

    /// Run by `the_process_ends_soon_with_properties_open` in a process of
    /// its own: Properties of folder `FILER_PROPERTIES_AT_EXIT` shown, then
    /// the process ends as FileR's does. Ends with 0 if they were closed and
    /// their work let go, 4 if it did not (given up), 5 if they are still
    /// shown; 3 or 7 if they were not shown (see `show_properties_held`).
    #[test]
    #[ignore]
    fn ends_with_properties_open() {
        let Some(dir) = std::env::var_os("FILER_PROPERTIES_AT_EXIT").map(PathBuf::from) else { return };
        keep_process();
        show_properties_held(dir);
        // As FileR's end does, after `main` returns (see `keep_process`).
        let let_go = end_process();
        std::process::exit(match (let_go, sheet_shown()) {
            (_, true) => 5,
            (false, _) => 4,
            (true, false) => 0,
        })
    }

    /// A folder holding a few files, for its Properties to count, in a
    /// folder of its own for the test (`what`), to be removed.
    fn folder_to_count(what: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("filer-process-ref-{what}-{}", std::process::id())).join("folder");
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        std::fs::create_dir_all(dir.join("inner")).unwrap();
        for i in 0..20 {
            std::fs::write(dir.join("inner").join(format!("{i}.txt")), "x").unwrap();
        }
        dir
    }

    /// The process ending with Properties open closes them, as FileR's
    /// windows go, and ends once their work let go: it does not wait for
    /// them to be closed by hand (#555, #560).
    #[test]
    fn the_process_ends_soon_with_properties_open() {
        let dir = folder_to_count("props");
        let ran = run_apart("shell::process_ref::tests::ends_with_properties_open", "FILER_PROPERTIES_AT_EXIT", &dir, Duration::from_secs(30));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        let Some((code, took)) = ran else { return };
        if code == Some(3) {
            eprintln!("Properties not shown: not tried");
            return;
        }
        assert_eq!(code, Some(0), "None: kept waiting for Properties; 4: their work did not let go; 5: not closed; 7: not told for Properties (after {took:?})");
    }

    /// Run by `properties_opened_while_the_shell_is_waited_for_stay` in a
    /// process of its own: as an update's restart waits for the shell's
    /// work (`wait_for_the_shell`), a zip being written (its work holding
    /// the process, its progress shown), Properties of folder
    /// `FILER_PROPERTIES_MEANWHILE` are shown; then the zip is done. Ends
    /// with 0 if they stayed while it was being written, then were closed
    /// and their work let go; 6 if closed while it was being written, 4 if
    /// the wait did not end with their work letting go, 5 if they are still
    /// shown; 3 or 7 if they were not shown (see `show_properties_held`).
    #[test]
    #[ignore]
    fn properties_opened_as_the_shell_is_waited_for() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{DestroyWindow, WS_VISIBLE};
        let Some(dir) = std::env::var_os("FILER_PROPERTIES_MEANWHILE").map(PathBuf::from) else { return };
        keep_process();
        let zip: IUnknown = OBJECT.unknown().cast().unwrap();
        let (done, done_rx) = std::sync::mpsc::channel::<()>();
        let (tx, rx) = std::sync::mpsc::channel();
        let progress = std::thread::spawn(move || {
            let window = make_window("#32770", WS_VISIBLE, (0, 0, 300, 120));
            tx.send(()).unwrap();
            pump_until(&done_rx);
            unsafe {
                DestroyWindow(window as _);
            }
        });
        rx.recv().unwrap();
        let waiting = std::thread::spawn(wait_for_the_shell);
        show_properties_held(dir);
        // Looked at ten times meanwhile.
        std::thread::sleep(LOOK_AGAIN * 10);
        if !sheet_shown() {
            std::process::exit(6);
        }
        done.send(()).unwrap();
        progress.join().unwrap();
        drop(zip);
        let start = Instant::now();
        while !waiting.is_finished() {
            if start.elapsed() > UNSEEN * 3 {
                std::process::exit(4);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        let let_go = waiting.join().unwrap();
        std::process::exit(match (let_go, sheet_shown()) {
            (_, true) => 5,
            (false, _) => 4,
            (true, false) => 0,
        })
    }

    /// Properties opened as an update's restart waits for the shell's work
    /// stay as long as other work shows a window (a zip being written): it
    /// is waited for, FileR going on, and they are closed only once it is
    /// done, as the restart is to end them (#560).
    #[test]
    fn properties_opened_while_the_shell_is_waited_for_stay() {
        let dir = folder_to_count("meanwhile");
        let ran = run_apart("shell::process_ref::tests::properties_opened_as_the_shell_is_waited_for", "FILER_PROPERTIES_MEANWHILE", &dir, Duration::from_secs(60));
        let _ = std::fs::remove_dir_all(dir.parent().unwrap());
        let Some((code, took)) = ran else { return };
        if code == Some(3) {
            eprintln!("Properties not shown: not tried");
            return;
        }
        assert_eq!(code, Some(0), "6: closed as a zip was being written; 4: their work did not let go; 5: not closed once it was written; 7: not told for Properties; None: did not end (after {took:?})");
    }
}
