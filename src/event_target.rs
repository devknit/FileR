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

use windows_sys::Win32::Foundation::HWND;
use windows_sys::Win32::UI::Shell::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use windows_sys::Win32::UI::WindowsAndMessaging::{PostMessageW, WM_CLOSE, WM_NCDESTROY};

/// The class winit gives the window.
const CLASS: &str = "Winit Thread Event Target";

/// The id of `close_windows_instead` among the window's subclasses.
const CLOSE_WINDOWS_INSTEAD: usize = 0x4652_4554;

/// The windows to close in the window's stead.
type Windows = fn() -> Vec<isize>;

/// FileR's windows: those of this thread made by winit, hidden ones too
/// (one not shown yet still closes).
static APP_WINDOWS: Windows = || crate::platform::thread_windows(true);

/// Guards the calling thread's event target window (see the module), once
/// winit has made it: on the UI thread, as the app is made. Whether there
/// was one.
pub fn guard() -> bool {
    thread_window(CLASS).is_some_and(|hwnd| guard_window(hwnd, &APP_WINDOWS))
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
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        CreateWindowExW, DestroyWindow, DispatchMessageW, IsWindow, PeekMessageW, SendMessageW, TranslateMessage, MSG, PM_REMOVE, SC_CLOSE, WM_SYSCOMMAND,
        WS_OVERLAPPEDWINDOW,
    };

    thread_local! {
        /// The windows standing in for FileR's.
        static APP: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
        /// The windows of the thread asked to close, in order.
        static ASKED: RefCell<Vec<isize>> = const { RefCell::new(Vec::new()) };
    }

    static TEST_WINDOWS: Windows = || APP.with(|a| a.borrow().clone());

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

    /// winit's own event target window (of the winit eframe uses): found by
    /// its class, guarded, still there once asked to close, and destroyed
    /// with its event loop. winit makes one event loop a process (on
    /// Windows, the flag it keeps is never put back): no other test makes
    /// one.
    #[test]
    fn guards_the_event_target_window_of_winit() {
        use winit::platform::windows::EventLoopBuilderExtWindows;
        std::thread::spawn(|| {
            let event_loop = winit::event_loop::EventLoop::builder().with_any_thread(true).with_dpi_aware(false).build().unwrap();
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
            drop(event_loop);
            assert!(!alive(target), "left after its event loop");
        })
        .join()
        .unwrap();
    }
}
