//! winit's window for the events of the UI thread ("Winit Thread Event
//! Target"), kept from being closed (#531).
//!
//! winit makes it visible (layered, it is never shown), so to whatever
//! closes a process's windows, it is one of FileR's: Restart Manager
//! (installers, updates) sends it `WM_CLOSE` after the main window's, as
//! does a script closing each visible window; `taskkill` and .NET's
//! `CloseMainWindow` close the first visible window, which is this one
//! should it be above FileR's. Measured: `DefWindowProcW` destroys it then,
//! and with it goes every event winit's proxy brings to the thread,
//! eframe's repaints among them. FileR's closing waits for one (the
//! requests are gathered for `CLOSE_GATHER`): FileR stayed open, drawn only
//! as input came, a request to close only starting the closing and the
//! next one ending it. Restart Manager gave up after 30 s.
//!
//! Asked to close, it closes FileR's windows instead (each is asked as by
//! its close button: all of them at once quit, every window saved for the
//! next start), and stays.
//!
//! The session's end (#540): as Windows shuts down or signs out, each
//! top-level window is sent `WM_QUERYENDSESSION`, then `WM_ENDSESSION`, and
//! no `WM_CLOSE`; once the latter is answered, FileR may be ended at any
//! moment. winit leaves both to `DefWindowProcW` (which lets the session
//! end): FileR ended without saving. Restart Manager sends them too,
//! before its `WM_CLOSE`. So what is sent to any window of the UI thread is
//! watched (FileR's windows, above this one, are told first), and the
//! first `WM_ENDSESSION` (ending) has FileR save as at exit before it is
//! answered: FileR's windows are drawn there and then (`RDW_UPDATENOW`,
//! minimized ones too), winit running the frame inside the message as it
//! does while a window is resized, and the main window's frame saves
//! (`take_session_end`). Told in the middle of a frame (a loop of its own,
//! as dragging files out of FileR), winit runs none within it: FileR saves
//! on the next frame it draws, if it is not ended before.
//!
//! While a job runs (#543: a copy ended halfway leaves its target, of the
//! name it is to have, half written), the session is kept from ending
//! (`hold_end`): FileR's main window answers `WM_QUERYENDSESSION` FALSE,
//! Restart Manager's (`ENDSESSION_CLOSEAPP`) too, and tells Windows why
//! (`ShutdownBlockReasonCreate`), which lists FileR with it as the apps
//! keeping the session from ending, until the job is done. One window is
//! enough (Windows asks no other once one refuses), and one is listed: the
//! main one, there as long as FileR is (the others open and close; closed,
//! it takes another over), on which the reason is set (Windows asks it to
//! be on the window that answers). The user ending the session all the
//! same (`ENDSESSION_CRITICAL`), the windows are told `WM_ENDSESSION`
//! (ending) despite the answer, and FileR saves as above.
//!
//! Ended so, FileR does not return from `main`, which waits for the asks of
//! the drives under way (a process ending while one opens a name on Google
//! Drive's drive is left behind for good, #494, #548): so once it saved, the
//! first `WM_ENDSESSION` (ending) ends the asks before it is answered (see
//! `platform::end_drive_asks`): those under way are waited for, and none
//! starts after (#555).

use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::Graphics::Gdi::{RedrawWindow, RDW_INTERNALPAINT, RDW_UPDATENOW};
use windows_sys::Win32::System::Shutdown::{ShutdownBlockReasonCreate, ShutdownBlockReasonDestroy};
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, PostMessageW, SetWindowsHookExW, CWPSTRUCT, HC_ACTION, WH_CALLWNDPROC, WM_CLOSE, WM_ENDSESSION, WM_NCDESTROY, WM_QUERYENDSESSION,
};

/// The class winit gives the window.
const CLASS: &str = "Winit Thread Event Target";

/// The id of `close_windows_instead` among the window's subclasses.
const CLOSE_WINDOWS_INSTEAD: usize = 0x4652_4554;

/// The id of `refuse_the_end` among the main window's subclasses.
const REFUSE_THE_END: usize = 0x4652_5245;

/// The windows to close in the window's stead, and to draw as the session
/// ends.
type Windows = fn() -> Vec<isize>;

/// FileR's windows: those of this thread made by winit, hidden ones too
/// (one not shown yet still closes).
static APP_WINDOWS: Windows = || crate::platform::thread_windows(true);

/// What ends the asks of the drives as the session ends (see the module).
type EndAsks = fn();

/// Ends the process's asks (`platform::end_drive_asks`). In tests, which
/// share the process's, it is only counted (`ASKS_ENDED`).
#[cfg(not(test))]
static APP_ASKS: EndAsks = crate::platform::end_drive_asks;
#[cfg(test)]
static APP_ASKS: EndAsks = || {
    ASKS_ENDED.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
};

/// The times `APP_ASKS` ended the asks, in tests.
#[cfg(test)]
static ASKS_ENDED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Where the session's end is, for the thread (see the module).
#[derive(Clone, Copy, PartialEq)]
enum End {
    /// Not ending, or asked whether it may end, a new end to come.
    None,
    /// Ending: FileR is to save.
    Asked,
    /// Ending, FileR saved for it.
    Saved,
}

thread_local! {
    static END: Cell<End> = const { Cell::new(End::None) };
    /// The windows drawn for FileR to save as the session ends, once
    /// watched (`watch_session_end`).
    static DRAWN: Cell<Option<Windows>> = const { Cell::new(None) };
    /// What ends the asks of the drives as the session ends, once watched,
    /// until it did (`end_asks`).
    static ASKS: Cell<Option<EndAsks>> = const { Cell::new(None) };
    /// The window keeping the session from ending, and why (`hold_end`).
    static HELD: RefCell<Option<(isize, String)>> = const { RefCell::new(None) };
}

/// Guards the calling thread's event target window (see the module), once
/// winit has made it: on the UI thread, as the app is made. Has FileR save
/// as the session ends, too. Whether there was one.
pub fn guard() -> bool {
    watch_session_end(APP_WINDOWS, APP_ASKS);
    thread_window(CLASS).is_some_and(|hwnd| guard_window(hwnd, &APP_WINDOWS))
}

/// Whether FileR is to save now, as at exit, the session ending (see the
/// module): true once for each end, on the thread told.
pub fn take_session_end() -> bool {
    END.with(|e| {
        let asked = e.get() == End::Asked;
        if asked {
            e.set(End::Saved);
        }
        asked
    })
}

/// The session ends, as on `WM_ENDSESSION` (ending) to a window of the
/// calling thread.
#[cfg(test)]
pub fn end_session() {
    save_for_end();
}

/// Keeps the session from ending while `why` is given (what the jobs
/// running do, which Windows shows), on window `hwnd` of the calling
/// thread (FileR's main one); given none, lets it end (see the module).
/// Told each frame: Windows is told only of a change.
pub fn hold_end(hwnd: isize, why: Option<String>) {
    let held = why.map(|w| (hwnd, w));
    let before = HELD.with(|h| {
        if *h.borrow() == held {
            return None;
        }
        Some(h.replace(held.clone()))
    });
    let Some(before) = before else { return };
    unsafe {
        if let Some((w, _)) = before.filter(|(w, _)| *w != 0 && held.as_ref().map(|(h, _)| h) != Some(w)) {
            ShutdownBlockReasonDestroy(w as HWND);
        }
        if let Some((w, why)) = held.filter(|(w, _)| *w != 0) {
            let why: Vec<u16> = why.encode_utf16().chain([0]).collect();
            SetWindowSubclass(w as HWND, Some(refuse_the_end), REFUSE_THE_END, 0);
            ShutdownBlockReasonCreate(w as HWND, why.as_ptr());
        }
    }
}

/// Why the session is kept from ending, as last told on the calling thread
/// (`hold_end`).
#[cfg(test)]
pub fn end_held() -> Option<String> {
    HELD.with(|h| h.borrow().as_ref().map(|(_, why)| why.clone()))
}

unsafe extern "system" fn refuse_the_end(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
    match msg {
        // Whoever asks (Windows, Restart Manager): ended all the same, the
        // window is told so (`WM_ENDSESSION`), and FileR saves.
        WM_QUERYENDSESSION if HELD.with(|h| h.borrow().as_ref().is_some_and(|(w, _)| *w == hwnd as isize)) => return 0,
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(refuse_the_end), REFUSE_THE_END);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// Has the windows `windows` gives drawn for FileR to save as the session
/// ends, and the asks of the drives ended by `asks` once it saved (see the
/// module): sees what is sent to each window of the calling thread, before
/// the window does. Once for a thread. Whether it sees.
fn watch_session_end(windows: Windows, asks: EndAsks) -> bool {
    if DRAWN.with(|d| d.get()).is_some() {
        return true;
    }
    let watching = unsafe { !SetWindowsHookExW(WH_CALLWNDPROC, Some(on_sent), null_mut(), GetCurrentThreadId()).is_null() };
    if watching {
        DRAWN.with(|d| d.set(Some(windows)));
        ASKS.with(|a| a.set(Some(asks)));
    }
    watching
}

unsafe extern "system" fn on_sent(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let sent = &*(lparam as *const CWPSTRUCT);
        match sent.message {
            // Asked whether it may end (the window answers TRUE, or FALSE
            // while a job runs, the session then ended or not as the user
            // chooses): an end to come, to be saved for, even if FileR saved
            // for one before.
            WM_QUERYENDSESSION => END.with(|e| e.set(End::None)),
            WM_ENDSESSION if sent.wParam != 0 => {
                save_for_end();
                end_asks();
            }
            _ => {}
        }
    }
    CallNextHookEx(null_mut(), code, wparam, lparam)
}

/// The session ends: the asks of the drives are ended (those under way
/// waited for, see `platform::DriveAsks`) before the window told answers,
/// FileR being ended at any moment after. Once: they do not start again,
/// and one that does not end would hold each window told up.
fn end_asks() {
    if let Some(end) = ASKS.with(|a| a.take()) {
        end();
    }
}

/// The session ends: the windows watched are drawn at once, until a frame
/// takes the save (`take_session_end`). Once for each end.
fn save_for_end() {
    if END.with(|e| e.get()) == End::Saved {
        return;
    }
    END.with(|e| e.set(End::Asked));
    let Some(windows) = DRAWN.with(|d| d.get()) else { return };
    for w in windows() {
        if END.with(|e| e.get()) != End::Asked {
            break;
        }
        unsafe {
            RedrawWindow(w as HWND, null(), null_mut(), RDW_INTERNALPAINT | RDW_UPDATENOW);
        }
    }
}

/// Has window `hwnd` (of the calling thread) close the windows `windows`
/// gives when it is asked to close, instead of being destroyed.
fn guard_window(hwnd: isize, windows: &'static Windows) -> bool {
    unsafe { SetWindowSubclass(hwnd as HWND, Some(close_windows_instead), CLOSE_WINDOWS_INSTEAD, windows as *const Windows as usize) != 0 }
}

unsafe extern "system" fn close_windows_instead(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, windows: usize) -> isize {
    match msg {
        // Posted: each is asked once this message is done, as by the
        // system.
        WM_CLOSE => {
            let windows = &*(windows as *const Windows);
            for w in windows() {
                PostMessageW(w as HWND, WM_CLOSE, 0, 0);
            }
            return 0;
        }
        WM_NCDESTROY => {
            RemoveWindowSubclass(hwnd, Some(close_windows_instead), CLOSE_WINDOWS_INSTEAD);
        }
        _ => {}
    }
    DefSubclassProc(hwnd, msg, wparam, lparam)
}

/// The first top-level window of the calling thread whose class is
/// `class`.
fn thread_window(class: &str) -> Option<isize> {
    crate::platform::thread_windows_of_class(class).first().map(|(h, _)| *h)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::{Duration, Instant};
    use windows_sys::Win32::System::Shutdown::ShutdownBlockReasonQuery;
    use windows_sys::Win32::UI::Shell::SUBCLASSPROC;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, GetMessageW, IsWindow, PeekMessageW, PostThreadMessageW, SendMessageTimeoutW, SendMessageW, TranslateMessage, ENDSESSION_CLOSEAPP,
        ENDSESSION_CRITICAL, MSG, PM_REMOVE, SC_CLOSE, SMTO_NORMAL, WM_APP, WM_PAINT, WM_QUIT, WM_SYSCOMMAND, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TRANSPARENT,
        WS_OVERLAPPEDWINDOW, WS_POPUP, WS_VISIBLE,
    };

    thread_local! {
        /// The windows standing in for FileR's.
        static APP: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
        /// The windows of the thread asked to close, in order.
        static ASKED: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    }

    static TEST_WINDOWS: Windows = || APP.with(|a| a.borrow().clone());

    /// Ends no asks of the drives as the session ends: for the tests that
    /// do not look at them.
    static NO_ASKS: EndAsks = || {};

    /// A hidden top-level window of the calling thread (a STATIC one: its
    /// `WM_CLOSE` destroys it, as winit's does).
    fn window() -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let hwnd = unsafe { CreateWindowExW(0, class.as_ptr(), null(), WS_OVERLAPPEDWINDOW, 0, 0, 100, 100, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        hwnd
    }

    /// A window standing in for one of FileR's: it records being asked to
    /// close, and stays.
    fn app_window() -> isize {
        let hwnd = window();
        unsafe {
            SetWindowSubclass(hwnd as HWND, Some(record_close), 1, 0);
        }
        hwnd
    }

    unsafe extern "system" fn record_close(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
        match msg {
            WM_CLOSE => {
                ASKED.with(|a| a.borrow_mut().push(hwnd as isize));
                return 0;
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(record_close), 1);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// Handles the messages posted to the thread's windows.
    fn pump() {
        let mut msg: MSG = unsafe { std::mem::zeroed() };
        unsafe {
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
    }

    fn alive(hwnd: isize) -> bool {
        unsafe { IsWindow(hwnd as HWND) != 0 }
    }

    /// Asked to close (posted, sent, or by the system menu's Close), the
    /// window stays and asks each of FileR's windows to close instead,
    /// once (#531).
    #[test]
    fn asked_to_close_it_stays_and_closes_the_app_windows_instead() {
        std::thread::spawn(|| {
            let target = window();
            let (a, b) = (app_window(), app_window());
            APP.with(|w| *w.borrow_mut() = vec![a, b]);
            assert!(guard_window(target, &TEST_WINDOWS));
            for how in ["posted", "sent", "system menu"] {
                ASKED.with(|a| a.borrow_mut().clear());
                unsafe {
                    match how {
                        "posted" => PostMessageW(target as HWND, WM_CLOSE, 0, 0),
                        "sent" => SendMessageW(target as HWND, WM_CLOSE, 0, 0) as i32,
                        _ => SendMessageW(target as HWND, WM_SYSCOMMAND, SC_CLOSE as usize, 0) as i32,
                    };
                }
                pump();
                assert!(alive(target), "{how}: the window was destroyed");
                assert_eq!(ASKED.with(|a| a.borrow().clone()), vec![a, b], "{how}");
            }
            for h in [target, a, b] {
                unsafe {
                    DestroyWindow(h as HWND);
                }
            }
        })
        .join()
        .unwrap();
    }

    /// The frames that took the save for the session's end (`frame_saves`),
    /// of the test below alone.
    static SAVES: AtomicUsize = AtomicUsize::new(0);

    /// A window standing in for FileR's main one: visible, to be drawn
    /// (layered as winit's event target, it is never shown), its frames
    /// being `frame` (saving as the session ends).
    fn main_window(frame: SUBCLASSPROC) -> isize {
        let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
        let ex = WS_EX_NOACTIVATE | WS_EX_TRANSPARENT | WS_EX_LAYERED | WS_EX_TOOLWINDOW;
        let hwnd = unsafe { CreateWindowExW(ex, class.as_ptr(), null(), WS_POPUP | WS_VISIBLE, 0, 0, 100, 100, null_mut(), null_mut(), null_mut(), null()) } as isize;
        assert_ne!(hwnd, 0);
        unsafe {
            SetWindowSubclass(hwnd as HWND, frame, 1, 0);
        }
        hwnd
    }

    unsafe extern "system" fn frame_saves(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
        match msg {
            WM_PAINT if take_session_end() => {
                SAVES.fetch_add(1, Ordering::SeqCst);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(frame_saves), 1);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// Told by another thread, as by Windows, that the session ends
    /// (`WM_ENDSESSION`), any window of the UI thread has FileR's windows
    /// drawn before it answers, the main one's frame saving: once for each
    /// end, the next one asked about first (`WM_QUERYENDSESSION`, answered
    /// TRUE: it may end). Not ending after all, nothing is saved (#540).
    #[test]
    fn the_session_ending_has_the_app_save_before_it_is_answered() {
        let (tx, rx) = std::sync::mpsc::channel();
        let ui = std::thread::spawn(move || {
            let target = window();
            let (hidden, main) = (window(), main_window(Some(frame_saves)));
            APP.with(|w| *w.borrow_mut() = vec![hidden, main]);
            let watching = watch_session_end(TEST_WINDOWS, NO_ASKS);
            tx.send((target, hidden, main, unsafe { GetCurrentThreadId() })).unwrap();
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            unsafe {
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for h in [target, hidden, main] {
                unsafe {
                    DestroyWindow(h as HWND);
                }
            }
            watching
        });
        let (target, hidden, main, thread) = rx.recv().unwrap();
        let send = |hwnd: isize, msg: u32, wparam: usize, lparam: u32| unsafe { SendMessageW(hwnd as HWND, msg, wparam, lparam as isize) };
        let saves = || SAVES.load(Ordering::SeqCst);
        let mut told = Vec::new();
        let windows = [main, hidden, target];
        let may_end = |lparam: u32| windows.map(|w| send(w, WM_QUERYENDSESSION, 0, lparam));
        told.push(("asked whether it may end", may_end(0).to_vec(), saves()));
        // Another app refused: not ending.
        send(main, WM_ENDSESSION, 0, 0);
        told.push(("not ending after all", Vec::new(), saves()));
        // Windows shutting down, FileR's windows told first.
        may_end(0);
        send(main, WM_ENDSESSION, 1, 0);
        told.push(("the first window told answered", Vec::new(), saves()));
        send(hidden, WM_ENDSESSION, 1, 0);
        send(target, WM_ENDSESSION, 1, 0);
        told.push(("each window told", Vec::new(), saves()));
        // Restart Manager closing FileR: another end.
        may_end(ENDSESSION_CLOSEAPP);
        send(target, WM_ENDSESSION, 1, ENDSESSION_CLOSEAPP);
        told.push(("closed by Restart Manager", Vec::new(), saves()));
        unsafe {
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        }
        assert!(ui.join().unwrap(), "not watching");
        let expected = [("asked whether it may end", vec![1, 1, 1], 0), ("not ending after all", vec![], 0), ("the first window told answered", vec![], 1), ("each window told", vec![], 1), ("closed by Restart Manager", vec![], 2)];
        assert_eq!(told, expected, "(what was told, the answers, the saves so far)");
    }

    /// What happened as the session ended, in order, in the test below
    /// alone.
    static ENDING: std::sync::Mutex<Vec<&str>> = std::sync::Mutex::new(Vec::new());

    /// The asks of the drives of the test below alone.
    static ENDING_ASKS: crate::platform::DriveAsks = crate::platform::DriveAsks::new();

    fn happened(what: &'static str) {
        ENDING.lock().unwrap_or_else(|e| e.into_inner()).push(what);
    }

    fn has_happened(what: &str) -> bool {
        ENDING.lock().unwrap_or_else(|e| e.into_inner()).contains(&what)
    }

    /// Ends the asks of the test below, as `platform::end_drive_asks` does.
    static END_ENDING_ASKS: EndAsks = || {
        happened("the asks are ended");
        ENDING_ASKS.end(Duration::from_secs(5));
    };

    unsafe extern "system" fn frame_saves_first(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
        match msg {
            WM_PAINT if take_session_end() => happened("saved"),
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(frame_saves_first), 1);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// As the session ends, FileR is ended without returning from `main`,
    /// which waits for the asks of the drives under way (#555): told by
    /// another thread (as by Windows) that the session ends, a window of the
    /// UI thread answers only once FileR saved and the asks under way have
    /// ended, and none starts after. Asked whether it may end, or told it
    /// does not after all, the asks go on. They are ended once, whichever
    /// windows are told.
    #[test]
    fn the_session_ending_waits_for_the_asks_of_the_drives_before_it_is_answered() {
        let (tx, rx) = std::sync::mpsc::channel();
        let ui = std::thread::spawn(move || {
            let target = window();
            let (hidden, main) = (window(), main_window(Some(frame_saves_first)));
            APP.with(|w| *w.borrow_mut() = vec![hidden, main]);
            let watching = watch_session_end(TEST_WINDOWS, END_ENDING_ASKS);
            tx.send((target, hidden, main, unsafe { GetCurrentThreadId() })).unwrap();
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            unsafe {
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for h in [target, hidden, main] {
                unsafe {
                    DestroyWindow(h as HWND);
                }
            }
            watching
        });
        let (target, hidden, main, thread) = rx.recv().unwrap();
        // An ask under way on another thread (as one of a folder on Google
        // Drive's drive): it ends a while after the asks are ended (or
        // after 5 s, if they never are).
        let (started_tx, started) = std::sync::mpsc::channel();
        let asking = std::thread::spawn(move || {
            let ask = ENDING_ASKS.start().expect("an ask");
            started_tx.send(()).unwrap();
            wait_for(|| has_happened("the asks are ended"));
            std::thread::sleep(Duration::from_millis(100));
            happened("the ask under way ended");
            drop(ask);
        });
        started.recv().unwrap();
        let send = |hwnd: isize, msg: u32, wparam: usize| unsafe { SendMessageW(hwnd as HWND, msg, wparam, 0) };
        let starts = || ENDING_ASKS.start().is_some();
        let windows = [main, hidden, target];
        let mut told = Vec::new();
        for w in windows {
            send(w, WM_QUERYENDSESSION, 0);
        }
        told.push(("asked whether it may end", starts()));
        for w in windows {
            send(w, WM_ENDSESSION, 0);
        }
        told.push(("not ending after all", starts()));
        send(main, WM_ENDSESSION, 1);
        happened("answered");
        told.push(("the first window told answered", starts()));
        send(hidden, WM_ENDSESSION, 1);
        send(target, WM_ENDSESSION, 1);
        told.push(("each window told", starts()));
        asking.join().unwrap();
        unsafe {
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        }
        assert!(ui.join().unwrap(), "not watching");
        let expected = [("asked whether it may end", true), ("not ending after all", true), ("the first window told answered", false), ("each window told", false)];
        assert_eq!(told, expected, "(what was told, whether an ask starts after)");
        let ending = ENDING.lock().unwrap_or_else(|e| e.into_inner()).clone();
        assert_eq!(ending, ["saved", "the asks are ended", "the ask under way ended", "answered"], "what happened, in order");
    }

    /// The frames that took the save for the session's end (`frame_holds`),
    /// of the test below alone.
    static HELD_SAVES: AtomicUsize = AtomicUsize::new(0);

    /// What the jobs running do, as the test below tells a frame (`WM_APP`,
    /// `wparam` the index): none, copying, deleting.
    const JOBS: [Option<&str>; 3] = [None, Some("Files are being copied."), Some("Files are being deleted.")];

    /// The frames of a window standing in for FileR's main one: one drawn
    /// as the test tells what the jobs running do (`WM_APP`) holds the
    /// session's end as FileR's does; one drawn as the session ends saves.
    unsafe extern "system" fn frame_holds(hwnd: HWND, msg: u32, wparam: usize, lparam: isize, _: usize, _: usize) -> isize {
        match msg {
            WM_APP => {
                hold_end(hwnd as isize, JOBS[wparam].map(str::to_string));
                return 0;
            }
            WM_PAINT if take_session_end() => {
                HELD_SAVES.fetch_add(1, Ordering::SeqCst);
            }
            WM_NCDESTROY => {
                RemoveWindowSubclass(hwnd, Some(frame_holds), 1);
            }
            _ => {}
        }
        DefSubclassProc(hwnd, msg, wparam, lparam)
    }

    /// Why window `hwnd` keeps the session from ending, as Windows reads it
    /// to list the apps that do: none if not set.
    fn reason(hwnd: isize) -> Option<String> {
        let mut buf = [0u16; 256];
        let mut n = buf.len() as u32;
        let set = unsafe { ShutdownBlockReasonQuery(hwnd as HWND, buf.as_mut_ptr(), &mut n) } != 0;
        set.then(|| String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(0)]))
    }

    /// While a job runs, asked by another thread (as by Windows, or Restart
    /// Manager) whether the session may end, FileR's main window answers
    /// FALSE, with the reason set on it (what the jobs do); its other
    /// windows answer TRUE, with none. Not ending after all, it stays so;
    /// ended all the same (the user forcing it), FileR saves before the
    /// window answers, as at any end. The jobs done, the session may end,
    /// and no reason is left (#543).
    #[test]
    fn a_job_running_keeps_the_session_from_ending_on_the_main_window() {
        let (tx, rx) = std::sync::mpsc::channel();
        let ui = std::thread::spawn(move || {
            let target = window();
            let (other, main) = (window(), main_window(Some(frame_holds)));
            APP.with(|w| *w.borrow_mut() = vec![other, main]);
            let watching = watch_session_end(TEST_WINDOWS, NO_ASKS) && guard_window(target, &TEST_WINDOWS);
            tx.send((target, other, main, unsafe { GetCurrentThreadId() })).unwrap();
            let mut msg: MSG = unsafe { std::mem::zeroed() };
            unsafe {
                while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
                    TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            for h in [target, other, main] {
                unsafe {
                    DestroyWindow(h as HWND);
                }
            }
            watching
        });
        let (target, other, main, thread) = rx.recv().unwrap();
        let send = |hwnd: isize, msg: u32, wparam: usize, lparam: u32| unsafe { SendMessageW(hwnd as HWND, msg, wparam, lparam as isize) };
        let windows = [main, other, target];
        let may_end = |lparam: u32| windows.map(|w| send(w, WM_QUERYENDSESSION, 0, lparam)).to_vec();
        let state = |answers: Vec<isize>| (answers, windows.map(reason).to_vec(), HELD_SAVES.load(Ordering::SeqCst));
        let mut told = vec![("no job", state(may_end(0)))];
        send(main, WM_APP, 1, 0);
        told.push(("copying", state(may_end(0))));
        told.push(("asked by Restart Manager", state(may_end(ENDSESSION_CLOSEAPP))));
        // The user cancelling on Windows' list of the apps keeping it.
        for w in windows {
            send(w, WM_ENDSESSION, 0, 0);
        }
        told.push(("not ending after all", state(may_end(0))));
        send(main, WM_APP, 2, 0);
        told.push(("deleting", state(may_end(0))));
        // The user ending it all the same.
        let answers = may_end(ENDSESSION_CRITICAL);
        for w in windows {
            send(w, WM_ENDSESSION, 1, ENDSESSION_CRITICAL);
        }
        told.push(("ended all the same", state(answers)));
        send(main, WM_APP, 0, 0);
        told.push(("done", state(may_end(0))));
        unsafe {
            PostThreadMessageW(thread, WM_QUIT, 0, 0);
        }
        assert!(ui.join().unwrap(), "not watching");
        let held = |why: &str| vec![Some(why.to_string()), None, None];
        let expected = [
            ("no job", (vec![1, 1, 1], vec![None, None, None], 0)),
            ("copying", (vec![0, 1, 1], held("Files are being copied."), 0)),
            ("asked by Restart Manager", (vec![0, 1, 1], held("Files are being copied."), 0)),
            ("not ending after all", (vec![0, 1, 1], held("Files are being copied."), 0)),
            ("deleting", (vec![0, 1, 1], held("Files are being deleted."), 0)),
            ("ended all the same", (vec![0, 1, 1], held("Files are being deleted."), 1)),
            ("done", (vec![1, 1, 1], vec![None, None, None], 1)),
        ];
        assert_eq!(told, expected, "(what was told, (the answers of the main window, another and the event target, their reasons, the saves so far))");
    }

    /// Only the window of the class asked for, of the calling thread, is
    /// found; with none (no winit on the thread), nothing is guarded.
    #[test]
    fn finds_the_window_of_the_class_on_its_own_thread() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let other = std::thread::spawn(move || {
            let hwnd = window();
            tx.send(hwnd).unwrap();
            done_rx.recv().unwrap();
            unsafe {
                DestroyWindow(hwnd as HWND);
            }
        });
        let elsewhere = rx.recv().unwrap();
        std::thread::spawn(move || {
            assert_eq!(thread_window("Static"), None);
            assert!(!guard());
            let hwnd = window();
            assert_eq!(thread_window("Static"), Some(hwnd));
            assert_eq!(crate::platform::thread_windows_of_class("Static"), vec![(hwnd, false)]);
            assert_ne!(thread_window("Static"), Some(elsewhere));
            assert_eq!(thread_window(CLASS), None);
            unsafe {
                DestroyWindow(hwnd as HWND);
            }
        })
        .join()
        .unwrap();
        done_tx.send(()).unwrap();
        other.join().unwrap();
    }

    /// What the frames of a winit window tell the test, across threads.
    #[derive(Default)]
    struct Frames {
        /// The window, once made.
        hwnd: AtomicIsize,
        /// The frames run, and those of them that took the save.
        drawn: AtomicUsize,
        saved: AtomicUsize,
        /// While set, a frame runs a loop of its own (`looping`), as one
        /// dragging files out of FileR.
        busy: AtomicBool,
        looping: AtomicBool,
        /// A job runs, for the frames to keep the session from ending.
        jobs: AtomicBool,
        /// The event loop is to end.
        done: AtomicBool,
    }

    /// An app of winit's with one window, whose frames take the save as
    /// FileR's main window's do.
    struct OneWindow {
        window: Option<winit::window::Window>,
        frames: Arc<Frames>,
    }

    impl winit::application::ApplicationHandler for OneWindow {
        fn resumed(&mut self, event_loop: &winit::event_loop::ActiveEventLoop) {
            use winit::platform::windows::WindowAttributesExtWindows;
            if self.window.is_some() {
                return;
            }
            // Visible, to be drawn, but off the screens and never active.
            let attributes = winit::window::Window::default_attributes()
                .with_position(winit::dpi::PhysicalPosition::new(-32000, -32000))
                .with_inner_size(winit::dpi::PhysicalSize::new(100, 100))
                .with_decorations(false)
                .with_active(false)
                .with_skip_taskbar(true);
            let window = event_loop.create_window(attributes).unwrap();
            self.frames.hwnd.store(u64::from(window.id()) as isize, Ordering::SeqCst);
            self.window = Some(window);
        }

        fn window_event(&mut self, _: &winit::event_loop::ActiveEventLoop, _: winit::window::WindowId, event: winit::event::WindowEvent) {
            if !matches!(event, winit::event::WindowEvent::RedrawRequested) {
                return;
            }
            if take_session_end() {
                self.frames.saved.fetch_add(1, Ordering::SeqCst);
            }
            hold_end(self.frames.hwnd.load(Ordering::SeqCst), self.frames.jobs.load(Ordering::SeqCst).then(|| JOBS[1].unwrap().to_string()));
            self.frames.drawn.fetch_add(1, Ordering::SeqCst);
            if self.frames.busy.load(Ordering::SeqCst) {
                self.frames.looping.store(true, Ordering::SeqCst);
                // A message at a time: winit asks again for each frame it
                // leaves for later, so there is always one to draw.
                let mut msg: MSG = unsafe { std::mem::zeroed() };
                while self.frames.busy.load(Ordering::SeqCst) {
                    unsafe {
                        if PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                            TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(1));
                }
                // Asks for the next frame, as eframe does for FileR's: the
                // one winit left for later is not drawn (measured: none
                // came within a second).
                if let Some(w) = &self.window {
                    w.request_redraw();
                }
                self.frames.looping.store(false, Ordering::SeqCst);
            }
        }
    }

    /// Waits for `done`, at most a few seconds: whether it came.
    fn wait_for(done: impl Fn() -> bool) -> bool {
        let start = Instant::now();
        while !done() {
            if start.elapsed() > Duration::from_secs(5) {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    /// winit's own event target window (of the winit eframe uses): found by
    /// its class, guarded, still there once asked to close, and destroyed
    /// with its event loop. As the session ends (#540), told by another
    /// thread (as by Windows) while winit waits for messages, winit runs a
    /// frame of its window inside the message: the save is taken before it
    /// is answered, and the asks of the drives are ended (once, #555). Told
    /// in the middle of a frame (a loop of its own), it runs none within
    /// that one, and the save is taken on the next. A job running (#543),
    /// its window, held by a frame, refuses the end. winit
    /// makes one event loop a process (on Windows, the flag it keeps is
    /// never put back): no other test makes one.
    #[test]
    fn guards_the_event_target_window_of_winit() {
        use winit::platform::pump_events::EventLoopExtPumpEvents;
        use winit::platform::windows::EventLoopBuilderExtWindows;
        let frames = Arc::new(Frames::default());
        let ui = {
            let frames = frames.clone();
            std::thread::spawn(move || {
                let mut event_loop = winit::event_loop::EventLoop::builder().with_any_thread(true).with_dpi_aware(false).build().unwrap();
                let target = thread_window(CLASS).expect("no window of winit's class");
                assert!(guard());
                unsafe {
                    PostMessageW(target as HWND, WM_CLOSE, 0, 0);
                }
                pump();
                assert!(alive(target), "posted: the window was destroyed");
                unsafe {
                    SendMessageW(target as HWND, WM_SYSCOMMAND, SC_CLOSE as usize, 0);
                }
                assert!(alive(target), "system menu: the window was destroyed");
                let mut app = OneWindow { window: None, frames };
                while !app.frames.done.load(Ordering::SeqCst) {
                    event_loop.pump_app_events(Some(Duration::from_millis(5)), &mut app);
                }
                drop(app);
                drop(event_loop);
                assert!(!alive(target), "left after its event loop");
            })
        };
        let told = |hwnd: isize, msg: u32, wparam: usize| {
            let mut answer = 0;
            let sent = unsafe { SendMessageTimeoutW(hwnd as HWND, msg, wparam, 0, SMTO_NORMAL, 5000, &mut answer) };
            (sent != 0).then_some(answer)
        };
        let saved = || frames.saved.load(Ordering::SeqCst);
        let mut seen = Vec::new();
        let mut reasons = Vec::new();
        if wait_for(|| frames.drawn.load(Ordering::SeqCst) > 0) {
            let hwnd = frames.hwnd.load(Ordering::SeqCst);
            // winit waiting for messages.
            seen.push(("may end", told(hwnd, WM_QUERYENDSESSION, 0), saved()));
            seen.push(("ends, waiting", told(hwnd, WM_ENDSESSION, 1), saved()));
            // In the middle of a frame.
            frames.busy.store(true, Ordering::SeqCst);
            unsafe {
                RedrawWindow(hwnd as HWND, null(), null_mut(), RDW_INTERNALPAINT);
            }
            if wait_for(|| frames.looping.load(Ordering::SeqCst)) {
                told(hwnd, WM_QUERYENDSESSION, 0);
                seen.push(("ends, in a frame", told(hwnd, WM_ENDSESSION, 1), saved()));
            }
            frames.busy.store(false, Ordering::SeqCst);
            wait_for(|| saved() == 2);
            seen.push(("the frame after", None, saved()));
            // A job running, a frame keeps the session from ending (#543):
            // winit's window answers FALSE, with the reason; done, TRUE.
            for (jobs, what) in [(true, "may end, a job running"), (false, "may end, the job done")] {
                frames.jobs.store(jobs, Ordering::SeqCst);
                let drawn = frames.drawn.load(Ordering::SeqCst);
                unsafe {
                    RedrawWindow(hwnd as HWND, null(), null_mut(), RDW_INTERNALPAINT);
                }
                wait_for(|| frames.drawn.load(Ordering::SeqCst) > drawn);
                seen.push((what, told(hwnd, WM_QUERYENDSESSION, 0), saved()));
                reasons.push(reason(hwnd));
            }
        }
        frames.done.store(true, Ordering::SeqCst);
        ui.join().unwrap();
        let expected = [
            ("may end", Some(1), 0),
            ("ends, waiting", Some(0), 1),
            ("ends, in a frame", Some(0), 1),
            ("the frame after", None, 2),
            ("may end, a job running", Some(0), 2),
            ("may end, the job done", Some(1), 2),
        ];
        assert_eq!(seen, expected, "(told, answered, saves so far)");
        assert_eq!(reasons, [JOBS[1].map(str::to_string), None], "the reasons set");
        assert_eq!(ASKS_ENDED.load(Ordering::SeqCst), 1, "the asks of the drives ended once, as the session ended (#555)");
    }
}
