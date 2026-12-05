use std::path::Path;

use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::UI::Shell::{ILFree, SHCreateItemFromParsingName};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use super::{parse, spawn_sta};
use crate::win::wide;

// ---------------------------------------------------------------- network

/// Explorer's "Network" folder: computers and devices found on the network.
pub const NETWORK: &str = "::{F02C1A0D-BE21-4350-88B0-7367FC96EF3C}";

/// An item of the Network folder.
#[derive(Clone)]
pub struct NetItem {
    pub name: String,
    /// `\\NAS` for a computer, a shell parsing name for other devices.
    pub parsing: String,
    /// "コンピューター", "記憶域"... (the shell's category).
    pub category: Option<String>,
}

/// What Explorer's Network folder holds now. Discovery runs in the
/// background of Windows; the first call can take half a minute.
pub fn network_items() -> std::io::Result<Vec<NetItem>> {
    network_items_with(|_| {})
}

/// As `network_items`, calling `found` with everything found so far each
/// time an item turns up: the enumeration hands computers over within
/// seconds but only ends when discovery times out (about 30 s).
/// Read on a thread of `spawn_sta`: the calling threads end once read, and
/// COM would unload the shell's DLLs with them (#296). A read still running
/// is joined rather than started again (F5 pressed again and again).
pub fn network_items_with(found: impl FnMut(&[NetItem])) -> std::io::Result<Vec<NetItem>> {
    static RUNNING: std::sync::Mutex<Option<std::sync::Arc<SharedRead>>> = std::sync::Mutex::new(None);
    read_on_sta(&RUNNING, read_network, found)
}

/// A read of `read_on_sta`: what it found so far, and how it ended.
#[derive(Default)]
struct SharedRead {
    state: std::sync::Mutex<ReadState>,
    changed: std::sync::Condvar,
}

#[derive(Default)]
struct ReadState {
    found: Vec<NetItem>,
    end: Option<Result<(), (std::io::ErrorKind, String)>>,
}

/// Ends a read of `read_on_sta`, also when it panicked.
struct EndRead(std::sync::Arc<SharedRead>, &'static std::sync::Mutex<Option<std::sync::Arc<SharedRead>>>);

impl Drop for EndRead {
    fn drop(&mut self) {
        let mut running = self.1.lock().unwrap_or_else(|e| e.into_inner());
        if running.as_ref().is_some_and(|r| std::sync::Arc::ptr_eq(r, &self.0)) {
            *running = None;
        }
        drop(running);
        let mut state = self.0.state.lock().unwrap_or_else(|e| e.into_inner());
        state.end.get_or_insert_with(|| Err((std::io::ErrorKind::Other, "the network was not read".into())));
        self.0.changed.notify_all();
    }
}

/// Runs `read` on a thread of `spawn_sta`, handing what it finds over to
/// `found` on the calling thread. While it runs (`running`), other callers
/// are handed what it finds instead of reading again.
fn read_on_sta(running: &'static std::sync::Mutex<Option<std::sync::Arc<SharedRead>>>, read: fn(&mut dyn FnMut(NetItem)) -> std::io::Result<()>, mut found: impl FnMut(&[NetItem])) -> std::io::Result<Vec<NetItem>> {
    let shared = {
        let mut r = running.lock().unwrap_or_else(|e| e.into_inner());
        match r.as_ref() {
            Some(shared) => shared.clone(),
            None => {
                let shared = std::sync::Arc::new(SharedRead::default());
                *r = Some(shared.clone());
                let end = EndRead(shared.clone(), running);
                spawn_sta(std::time::Duration::ZERO, move || {
                    let shared = end.0.clone();
                    let r = read(&mut |item| {
                        shared.state.lock().unwrap_or_else(|e| e.into_inner()).found.push(item);
                        shared.changed.notify_all();
                    });
                    shared.state.lock().unwrap_or_else(|e| e.into_inner()).end = Some(r.map_err(|e| (e.kind(), e.to_string())));
                    drop(end);
                });
                shared
            }
        }
    };
    let mut seen = 0;
    let mut state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
    loop {
        if state.found.len() > seen {
            let so_far = state.found.clone();
            drop(state);
            for n in seen + 1..=so_far.len() {
                found(&so_far[..n]);
            }
            seen = so_far.len();
            state = shared.state.lock().unwrap_or_else(|e| e.into_inner());
            continue;
        }
        if let Some(r) = &state.end {
            return r.clone().map(|()| state.found.clone()).map_err(|(kind, message)| std::io::Error::new(kind, message));
        }
        state = shared.changed.wait(state).unwrap_or_else(|e| e.into_inner());
    }
}

/// Calls `found` with each item of the Network folder as it turns up; on a
/// thread with COM.
fn read_network(found: &mut dyn FnMut(NetItem)) -> std::io::Result<()> {
    use windows::Win32::System::Com::CoTaskMemFree;
    use windows::Win32::UI::Shell::PropertiesSystem::{PSGetPropertyKeyFromName, PROPERTYKEY};
    use windows::Win32::UI::Shell::{IEnumShellItems, IShellItem, IShellItem2, BHID_EnumItems, SIGDN_DESKTOPABSOLUTEPARSING, SIGDN_NORMALDISPLAY};
    let io = |e: windows::core::Error| std::io::Error::other(e.message());
    unsafe {
        let take = |p: PWSTR| {
            let s = p.to_string().unwrap_or_default();
            CoTaskMemFree(Some(p.0 as *const _));
            s
        };
        let w = wide(NETWORK);
        let folder: IShellItem = SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).map_err(io)?;
        let items: IEnumShellItems = folder.BindToHandler(None, &BHID_EnumItems).map_err(io)?;
        let mut key = PROPERTYKEY::default();
        let name = wide("System.Category");
        let with_category = PSGetPropertyKeyFromName(PCWSTR(name.as_ptr()), &mut key).is_ok();
        loop {
            let mut one: [Option<IShellItem>; 1] = [None];
            let mut fetched = 0u32;
            if items.Next(&mut one, Some(&mut fetched)).is_err() || fetched == 0 {
                break;
            }
            let Some(item) = one[0].take() else { break };
            let display = item.GetDisplayName(SIGDN_NORMALDISPLAY).map(|p| take(p)).unwrap_or_default();
            let parsing = item.GetDisplayName(SIGDN_DESKTOPABSOLUTEPARSING).map(|p| take(p)).unwrap_or_default();
            let category = if with_category {
                item.cast::<IShellItem2>().ok().and_then(|i| i.GetString(&key).ok()).map(|p| take(p)).filter(|s| !s.is_empty())
            } else {
                None
            };
            if !parsing.is_empty() {
                found(NetItem { name: display, parsing, category });
            }
        }
        Ok(())
    }
}

/// Opens a shell item that is not a file (a device in Network...) with its
/// default action, as a double click in Explorer would.
pub fn open_item(parsing: &Path) -> Result<(), String> {
    use windows::Win32::UI::Shell::{ShellExecuteExW, SEE_MASK_INVOKEIDLIST, SHELLEXECUTEINFOW};
    let pidl = parse(parsing).map_err(|e| e.message())?;
    let mut info = SHELLEXECUTEINFOW {
        cbSize: std::mem::size_of::<SHELLEXECUTEINFOW>() as u32,
        fMask: SEE_MASK_INVOKEIDLIST,
        lpIDList: pidl as *mut _,
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    let r = unsafe { ShellExecuteExW(&mut info) };
    unsafe { ILFree(Some(pidl as *const _)) };
    r.map_err(|e| e.message())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::{on_sta, sta_is_free, Next};

    #[test]
    fn work_that_panics_leaves_the_thread_to_the_next_work() {
        static RUNNING: std::sync::Mutex<Option<std::sync::Arc<SharedRead>>> = std::sync::Mutex::new(None);
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        // A read that panics: its askers are told, not left waiting.
        fn read(found: &mut dyn FnMut(NetItem)) -> std::io::Result<()> {
            found(NetItem { name: std::thread::current().name().unwrap_or_default().to_string(), parsing: r"\\PC0".into(), category: None });
            panic!("a broken shell extension");
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let r = read_on_sta(&RUNNING, read, |so_far| {
            let _ = tx.send(so_far[0].name.clone());
        });
        assert!(r.is_err(), "the read fails");
        assert_eq!(rx.try_recv().as_deref(), Ok("shell-sta"));
        assert!(RUNNING.lock().unwrap().is_none(), "the next call reads again");
        // Work that panics on its thread, then the thread waits for work.
        let (tx, rx) = std::sync::mpsc::channel();
        on_sta(None, move || {
            let _ = tx.send(std::thread::current().id());
            || -> Next { panic!("a broken shell extension") }
        });
        let id = rx.recv_timeout(std::time::Duration::from_secs(5)).expect("the work ran");
        let start = std::time::Instant::now();
        while !sta_is_free(id) {
            assert!(start.elapsed() < std::time::Duration::from_secs(30), "the thread ended");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    #[test]
    fn a_read_still_running_is_joined() {
        static RUNNING: std::sync::Mutex<Option<std::sync::Arc<SharedRead>>> = std::sync::Mutex::new(None);
        static READS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        static GO: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        fn read(found: &mut dyn FnMut(NetItem)) -> std::io::Result<()> {
            READS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            found(NetItem { name: "a".into(), parsing: r"\\PC0".into(), category: None });
            let mut go = GO.0.lock().unwrap();
            while !*go {
                go = GO.1.wait(go).unwrap();
            }
            found(NetItem { name: "b".into(), parsing: r"\\PC1".into(), category: None });
            Ok(())
        }
        let names = |r: std::io::Result<Vec<NetItem>>| r.unwrap().into_iter().map(|i| i.parsing).collect::<Vec<_>>();
        let (first_tx, first) = std::sync::mpsc::channel();
        let a = std::thread::spawn(move || read_on_sta(&RUNNING, read, |so_far| { let _ = first_tx.send(so_far.len()); }));
        assert_eq!(first.recv_timeout(std::time::Duration::from_secs(5)), Ok(1));
        // Joined while running: handed what was found so far at once.
        let (second_tx, second) = std::sync::mpsc::channel();
        let b = std::thread::spawn(move || read_on_sta(&RUNNING, read, |so_far| { let _ = second_tx.send(so_far.len()); }));
        assert_eq!(second.recv_timeout(std::time::Duration::from_secs(5)), Ok(1));
        *GO.0.lock().unwrap() = true;
        GO.1.notify_all();
        assert_eq!(names(a.join().unwrap()), [r"\\PC0", r"\\PC1"]);
        assert_eq!(names(b.join().unwrap()), [r"\\PC0", r"\\PC1"]);
        assert_eq!(second.try_iter().collect::<Vec<_>>(), [2]);
        assert_eq!(READS.load(std::sync::atomic::Ordering::SeqCst), 1, "read once");
        // Once ended, the next call reads again.
        assert_eq!(names(read_on_sta(&RUNNING, read, |_| {})), [r"\\PC0", r"\\PC1"]);
        assert_eq!(READS.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    #[test]
    fn the_network_is_read_on_a_thread_that_is_kept() {
        use windows::Win32::System::Com::{CoGetApartmentType, APTTYPE, APTTYPEQUALIFIER, APTTYPE_MAINSTA, APTTYPE_STA};
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        // Each item found names the thread that read it.
        fn read(found: &mut dyn FnMut(NetItem)) -> std::io::Result<()> {
            for n in 0..2 {
                let name = std::thread::current().name().unwrap_or_default().to_string();
                found(NetItem { name, parsing: format!(r"\\PC{n}"), category: None });
            }
            Ok(())
        }
        static RUNNING: std::sync::Mutex<Option<std::sync::Arc<SharedRead>>> = std::sync::Mutex::new(None);
        let reader = std::thread::spawn(|| {
            let mut seen = Vec::new();
            let read = read_on_sta(&RUNNING, read, |so_far| seen.push(so_far.len())).unwrap();
            let (mut kind, mut qualifier) = (APTTYPE::default(), APTTYPEQUALIFIER::default());
            let apartment = unsafe { CoGetApartmentType(&mut kind, &mut qualifier) }.map(|()| kind);
            (read.into_iter().map(|i| (i.name, i.parsing)).collect::<Vec<_>>(), seen, apartment)
        });
        let (read, seen, apartment) = reader.join().unwrap();
        assert_eq!(read, [("shell-sta".to_string(), r"\\PC0".to_string()), ("shell-sta".to_string(), r"\\PC1".to_string())]);
        assert_eq!(seen, [1, 2], "everything found so far, each time");
        assert!(!matches!(apartment, Ok(APTTYPE_STA | APTTYPE_MAINSTA)), "the calling thread, which ends, took no COM: {apartment:?}");
    }
}
