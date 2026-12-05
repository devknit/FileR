//! Windows Shell integration through COM: file icons and thumbnails, and the
//! system context menu (enumerated so it can be drawn with our own UI).

use std::path::{Path, PathBuf};

use windows::core::{Interface, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::{
    ILFindLastID, ILFree, IContextMenu, IContextMenu2, IShellFolder, IShellItemImageFactory,
    SHBindToParent, SHCreateItemFromParsingName, SHGetDesktopFolder, SHParseDisplayName,
    CMF_CANRENAME, CMF_EXPLORE, CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX,
    GCS_VERBW, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};
use windows::Win32::Foundation::{ERROR_SUCCESS, S_OK};
use windows::Win32::Storage::FileSystem::GetFileAttributesW;
use windows::Win32::System::Com::{CLSIDFromString, CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{RegEnumKeyExW, RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::{IShellIconOverlayIdentifier, ISIOI_ICONFILE, ISIOI_ICONINDEX};
use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUITEMINFOW,
    MFS_DISABLED, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
    MIIM_STRING, MIIM_SUBMENU, SW_SHOWNORMAL, WM_INITMENUPOPUP,
};

use crate::win::{open_key, wide, Owned};

const CMIC_MASK_UNICODE: u32 = 0x4000;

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

/// RGBA pixels with premultiplied alpha.
#[derive(Debug)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

unsafe fn bitmap_to_image(hbmp: HBITMAP) -> Option<(Image, bool)> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(HWND::default());
    let lines = GetDIBits(hdc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(HWND::default(), hdc);
    if lines == 0 {
        return None;
    }
    let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
    // Shell bitmaps are usually premultiplied, but some (large folder icons)
    // carry straight alpha: a color channel above alpha gives that away.
    let straight = has_alpha && buf.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        if !has_alpha {
            px[3] = 255;
        } else if straight {
            let a = px[3] as u16;
            for c in &mut px[..3] {
                *c = ((*c as u16 * a + 127) / 255) as u8;
            }
        }
    }
    Some((
        Image {
            width: w as usize,
            height: h as usize,
            rgba: buf,
        },
        has_alpha,
    ))
}

/// Icon (`thumbnail == false`) or thumbnail of a file system path or shell
/// parsing name (e.g. `::{20D04FE0-...}` for This PC), `size` in pixels.
pub fn item_image(path: &str, size: u32, thumbnail: bool, need_alpha: bool) -> Option<Image> {
    unsafe {
        let w = wide(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags: SIIGBF = if thumbnail {
            SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK
        } else {
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK
        };
        let hbmp = factory
            .GetImage(SIZE { cx: size as i32, cy: size as i32 }, flags)
            .ok()?;
        let img = bitmap_to_image(hbmp);
        let _ = DeleteObject(hbmp);
        let _ = need_alpha;
        img.map(|(i, _)| i)
    }
}

// ---------------------------------------------------------------- overlays

/// One registered icon overlay handler (TortoiseGit, OneDrive, ...).
struct OverlayHandler {
    obj: IShellIconOverlayIdentifier,
    priority: i32,
    file: Vec<u16>,
    index: i32,
}

/// All overlay handlers registered under `ShellIconOverlayIdentifiers`.
///
/// The Windows shell only uses the first ~15 of them, so with OneDrive and
/// others installed, TortoiseGit's "modified" / "added" states never show
/// up through `SHGetFileInfo`. Asking every handler directly (as some file
/// managers do) shows them all. Must be created and used on one STA thread.
pub struct Overlays {
    handlers: Vec<OverlayHandler>,
}

const OVERLAY_KEY: &str = "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShellIconOverlayIdentifiers";

impl Overlays {
    pub fn load() -> Self {
        let mut handlers = Vec::new();
        unsafe {
            let Some(hkey) = open_key(HKEY_LOCAL_MACHINE, OVERLAY_KEY) else {
                return Self { handlers };
            };
            let mut names = Vec::new();
            for i in 0.. {
                let mut buf = [0u16; 256];
                let mut len = buf.len() as u32;
                if RegEnumKeyExW(*hkey, i, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None) != ERROR_SUCCESS {
                    break;
                }
                names.push(buf[..len as usize].to_vec());
            }
            for name in names {
                let mut sub = name.clone();
                sub.push(0);
                let mut data = [0u16; 64];
                let mut size = (data.len() * 2) as u32;
                if RegGetValueW(*hkey, PCWSTR(sub.as_ptr()), PCWSTR::null(), RRF_RT_REG_SZ, None, Some(data.as_mut_ptr() as *mut _), Some(&mut size)) != ERROR_SUCCESS {
                    continue;
                }
                let Ok(clsid) = CLSIDFromString(PCWSTR(data.as_ptr())) else { continue };
                let Ok(obj) = CoCreateInstance::<_, IShellIconOverlayIdentifier>(&clsid, None, CLSCTX_INPROC_SERVER) else {
                    continue;
                };
                let mut file = vec![0u16; 260];
                let (mut index, mut flags) = (0i32, 0u32);
                if obj.GetOverlayInfo(&mut file, &mut index, &mut flags).is_err() || flags & ISIOI_ICONFILE == 0 {
                    continue;
                }
                if flags & ISIOI_ICONINDEX == 0 {
                    index = 0;
                }
                let priority = obj.GetPriority().unwrap_or(100);
                handlers.push(OverlayHandler { obj, priority, file, index });
            }
        }
        Self { handlers }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn count(&self) -> usize {
        self.handlers.len()
    }

    /// 1-based handler number of the overlay to show on `path`, 0 for none.
    pub fn index_for(&self, path: &str) -> u8 {
        let w = wide(path);
        let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
        if attrs == u32::MAX {
            return 0;
        }
        let mut best: Option<(i32, usize)> = None;
        for (i, h) in self.handlers.iter().enumerate() {
            // S_OK = member, S_FALSE = not a member (both are "success").
            let hr = unsafe { (Interface::vtable(&h.obj).IsMemberOf)(Interface::as_raw(&h.obj), PCWSTR(w.as_ptr()), attrs) };
            if hr == S_OK && best.map_or(true, |(p, _)| h.priority < p) {
                best = Some((h.priority, i));
            }
        }
        best.map_or(0, |(_, i)| (i + 1).min(255) as u8)
    }

    /// The overlay icon of handler `id` (1-based) at `px` pixels.
    pub fn image(&self, id: u8, px: u32) -> Option<Image> {
        let h = self.handlers.get((id as usize).checked_sub(1)?)?;
        let mut name = [0u16; 260];
        let n = h.file.iter().position(|&c| c == 0).unwrap_or(h.file.len()).min(259);
        name[..n].copy_from_slice(&h.file[..n]);
        let mut icons = [HICON::default()];
        let got = unsafe { PrivateExtractIconsW(&name, h.index, px as i32, px as i32, Some(&mut icons), None, 0) };
        if got == 0 || got == u32::MAX || icons[0].is_invalid() {
            return None;
        }
        let icon = unsafe { Owned::new(icons[0]) };
        unsafe { icon_to_image(*icon) }
    }
}

unsafe fn icon_to_image(icon: HICON) -> Option<Image> {
    let mut ii = ICONINFO::default();
    GetIconInfo(icon, &mut ii).ok()?;
    let img = bitmap_to_image(ii.hbmColor).map(|(i, _)| i);
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor);
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(ii.hbmMask);
    }
    img
}

// ---------------------------------------------------------------- context menu

#[derive(Clone, Debug)]
pub struct MenuItem {
    pub id: u32,
    pub text: String,
    pub enabled: bool,
    pub separator: bool,
    pub verb: String,
    pub submenu: Vec<MenuItem>,
    /// Bitmap the shell extension attached to the item (`hbmpItem`).
    pub icon: Option<std::sync::Arc<Image>>,
}

/// A live shell context menu. Must be used and dropped on the thread that made it.
pub struct ShellMenu {
    hmenu: Owned<HMENU>,
    cm: IContextMenu,
    pub items: Vec<MenuItem>,
    dir: PathBuf,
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

/// A data object carrying `paths` (what a drag holds), kept with their item
/// IDs until it is released. Items of one folder get that folder's own;
/// items of different folders (a tree, subfolders included) one of a shell
/// item array, after their full item IDs, so that none is left out.
unsafe fn data_object(hwnd: HWND, paths: &[PathBuf]) -> windows::core::Result<(Pidls, windows::Win32::System::Com::IDataObject)> {
    use windows::Win32::UI::Shell::{SHCreateShellItemArrayFromIDLists, BHID_DataObject};
    if paths.is_empty() || common_parent(paths).is_some() {
        return ui_object(hwnd, &paths.iter().map(PathBuf::as_path).collect::<Vec<_>>());
    }
    let pidls = Pidls::parse(paths.iter().map(PathBuf::as_path))?;
    let absolute: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|p| *p as *const _).collect();
    let object = SHCreateShellItemArrayFromIDLists(&absolute)?.BindToHandler(None, &BHID_DataObject)?;
    Ok((pidls, object))
}

fn parse(path: &Path) -> windows::core::Result<*mut ITEMIDLIST> {
    let w = wide(path);
    let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
    unsafe { SHParseDisplayName(PCWSTR(w.as_ptr()), None, &mut pidl, 0, None)? };
    Ok(pidl)
}

fn clean_text(s: &str) -> String {
    let s = s.split('\t').next().unwrap_or("");
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                out.push('&');
                chars.next();
            }
            continue;
        }
        out.push(c);
    }
    out.trim().to_string()
}

/// Converts a menu item bitmap; the HBMMENU_* constants (callback / system
/// glyphs) are small integers, not real bitmaps.
unsafe fn menu_bitmap(h: HBITMAP) -> Option<std::sync::Arc<Image>> {
    let v = h.0 as isize;
    if (-1..=11).contains(&v) {
        return None;
    }
    bitmap_to_image(h).map(|(i, _)| std::sync::Arc::new(i))
}

unsafe fn verb_of(cm: &IContextMenu, id: u32) -> String {
    let mut buf = [0u16; 128];
    let ok = cm
        .GetCommandString(
            (id - 1) as usize,
            GCS_VERBW,
            None,
            windows::core::PSTR(buf.as_mut_ptr() as *mut u8),
            buf.len() as u32,
        )
        .is_ok();
    if !ok {
        return String::new();
    }
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

unsafe fn read_menu(cm: &IContextMenu, cm2: Option<&IContextMenu2>, hmenu: HMENU, depth: u32) -> Vec<MenuItem> {
    let count = GetMenuItemCount(hmenu);
    let mut items = Vec::new();
    for i in 0..count.max(0) as u32 {
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_FTYPE | MIIM_ID | MIIM_STATE | MIIM_SUBMENU | MIIM_STRING | MIIM_BITMAP,
            ..Default::default()
        };
        if GetMenuItemInfoW(hmenu, i, true, &mut mii).is_err() {
            continue;
        }
        if mii.fType.0 & MFT_SEPARATOR.0 != 0 {
            items.push(MenuItem {
                id: 0,
                text: String::new(),
                enabled: false,
                separator: true,
                verb: String::new(),
                submenu: Vec::new(),
                icon: None,
            });
            continue;
        }
        let icon = menu_bitmap(mii.hbmpItem);
        let mut buf = vec![0u16; mii.cch as usize + 1];
        mii.dwTypeData = PWSTR(buf.as_mut_ptr());
        mii.cch = buf.len() as u32;
        mii.fMask = MIIM_STRING;
        let _ = GetMenuItemInfoW(hmenu, i, true, &mut mii);
        let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let text = clean_text(&String::from_utf16_lossy(&buf[..len]));
        let owner_drawn = mii.fType.0 & MFT_OWNERDRAW.0 != 0;
        if text.is_empty() && owner_drawn {
            continue;
        }

        let mut full = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_ID | MIIM_STATE | MIIM_SUBMENU,
            ..Default::default()
        };
        let _ = GetMenuItemInfoW(hmenu, i, true, &mut full);
        let mut submenu = Vec::new();
        if !full.hSubMenu.is_invalid() && depth < 4 {
            if let Some(cm2) = cm2 {
                let _ = cm2.HandleMenuMsg(
                    WM_INITMENUPOPUP,
                    WPARAM(full.hSubMenu.0 as usize),
                    LPARAM(i as isize),
                );
            }
            submenu = read_menu(cm, cm2, full.hSubMenu, depth + 1);
            if submenu.iter().all(|m| m.separator) {
                continue;
            }
        }
        if text.is_empty() {
            continue;
        }
        let id = full.wID;
        let verb = if submenu.is_empty() && id >= 1 { verb_of(cm, id) } else { String::new() };
        items.push(MenuItem {
            id,
            text,
            enabled: full.fState.0 & MFS_DISABLED.0 == 0,
            separator: false,
            verb,
            submenu,
            icon,
        });
    }
    // Collapse duplicate / leading / trailing separators.
    let mut cleaned: Vec<MenuItem> = Vec::new();
    for it in items {
        if it.separator && cleaned.last().map_or(true, |l| l.separator) {
            continue;
        }
        cleaned.push(it);
    }
    while cleaned.last().is_some_and(|l| l.separator) {
        cleaned.pop();
    }
    cleaned
}

impl ShellMenu {
    /// Frees the menu handles but never releases the shell extensions'
    /// objects (see `shell_menu`: releasing them makes the next menu block).
    pub fn keep_extensions(self) {
        let this = std::mem::ManuallyDrop::new(self);
        unsafe {
            drop(std::ptr::read(&this.hmenu));
            std::mem::forget(std::ptr::read(&this.cm));
            drop(std::ptr::read(&this.items));
            drop(std::ptr::read(&this.dir));
        }
    }

    fn build(cm: IContextMenu, dir: PathBuf) -> windows::core::Result<Self> {
        unsafe {
            let hmenu = Owned::new(CreatePopupMenu()?);
            cm.QueryContextMenu(*hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME)?;
            let cm2: Option<IContextMenu2> = cm.cast().ok();
            let items = read_menu(&cm, cm2.as_ref(), *hmenu, 0);
            Ok(Self { cm, hmenu, items, dir })
        }
    }

    /// Menu for one or more items sharing the same parent folder (refused
    /// otherwise: the folder would take the others for its own items, of
    /// the same names).
    pub fn for_items(hwnd: isize, paths: &[PathBuf]) -> windows::core::Result<Self> {
        if common_parent(paths).is_none() {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        }
        unsafe {
            let items: Vec<&Path> = paths.iter().map(PathBuf::as_path).collect();
            let (_pidls, cm) = ui_object::<IContextMenu>(HWND(hwnd as *mut _), &items)?;
            let dir = paths[0].parent().map(Path::to_path_buf).unwrap_or_default();
            Self::build(cm, dir)
        }
    }

    /// Menu for the empty area of a folder (New, Paste, View...).
    pub fn for_background(hwnd: isize, dir: &Path) -> windows::core::Result<Self> {
        unsafe {
            let pidl = Pidls(vec![parse(dir)?]);
            let desktop = SHGetDesktopFolder()?;
            let folder: IShellFolder = if (*pidl.0[0]).mkid.cb == 0 {
                desktop
            } else {
                desktop.BindToObject(pidl.0[0], None)?
            };
            let cm: IContextMenu = folder.CreateViewObject(HWND(hwnd as *mut _))?;
            Self::build(cm, dir.to_path_buf())
        }
    }

    pub fn invoke(&self, hwnd: isize, id: u32) -> windows::core::Result<()> {
        let dir_w = wide(&self.dir);
        let ici = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE,
            hwnd: HWND(hwnd as *mut _),
            lpVerb: PCSTR((id - 1) as usize as *const u8),
            lpVerbW: PCWSTR((id - 1) as usize as *const u16),
            lpDirectoryW: PCWSTR(dir_w.as_ptr()),
            nShow: SW_SHOWNORMAL.0,
            ..Default::default()
        };
        unsafe { self.cm.InvokeCommand(&ici as *const _ as *const CMINVOKECOMMANDINFO) }
    }
}

/// What to tell the user about a failed menu command: nothing when the
/// user cancelled it (a dialog of the command dismissed).
pub fn invoke_error(e: &windows::core::Error) -> Option<String> {
    if e.code() == windows::Win32::Foundation::ERROR_CANCELLED.to_hresult() {
        return None;
    }
    let message = e.message().trim().to_string();
    Some(if message.is_empty() { format!("{:#010X}", e.code().0) } else { message })
}

/// What a shortcut (.lnk) starts.
#[derive(Debug, Default)]
pub struct Shortcut {
    pub target: PathBuf,
    pub arguments: String,
    pub directory: Option<PathBuf>,
    pub show: i32,
    pub run_as_admin: bool,
}

/// Reads a shortcut to a file or program. None for shortcuts that only the
/// shell can start (installer-advertised ones, or without a file target).
pub fn read_shortcut(lnk: &Path) -> Option<Shortcut> {
    use windows::Win32::System::Com::{IPersistFile, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkDataList, IShellLinkW, ShellLink, SLDF_HAS_DARWINID, SLDF_RUNAS_USER};
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        let file: IPersistFile = link.cast().ok()?;
        let l = wide(lnk);
        file.Load(PCWSTR(l.as_ptr()), STGM_READ).ok()?;
        let flags = link.cast::<IShellLinkDataList>().ok().and_then(|d| d.GetFlags().ok()).unwrap_or(0);
        if flags & SLDF_HAS_DARWINID.0 as u32 != 0 {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let target = PathBuf::from(text(&buf));
        if target.as_os_str().is_empty() {
            return None;
        }
        buf.fill(0);
        let arguments = link.GetArguments(&mut buf).ok().map(|_| text(&buf)).unwrap_or_default();
        buf.fill(0);
        let directory = link.GetWorkingDirectory(&mut buf).ok().map(|_| text(&buf)).filter(|d| !d.is_empty()).map(PathBuf::from);
        Some(Shortcut {
            target,
            arguments,
            directory,
            show: link.GetShowCmd().map(|c| c.0).unwrap_or(1),
            run_as_admin: flags & SLDF_RUNAS_USER.0 as u32 != 0,
        })
    }
}

/// Creates a shortcut (.lnk) at `lnk` pointing to `target`.
pub fn create_shortcut(target: &Path, lnk: &Path) -> windows::core::Result<()> {
    use windows::Win32::System::Com::IPersistFile;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let t = wide(target);
        link.SetPath(PCWSTR(t.as_ptr()))?;
        if let Some(dir) = target.parent() {
            let d = wide(dir);
            let _ = link.SetWorkingDirectory(PCWSTR(d.as_ptr()));
        }
        let file: IPersistFile = link.cast()?;
        let l = wide(lnk);
        file.Save(PCWSTR(l.as_ptr()), true)
    }
}

/// Premultiplied RGBA → a top-down 32-bit DIB (premultiplied BGRA).
unsafe fn image_to_hbitmap(img: &Image) -> Option<HBITMAP> {
    use windows::Win32::Graphics::Gdi::CreateDIBSection;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: img.width as i32,
            biHeight: -(img.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, img.width * img.height * 4);
    for (d, s) in dst.chunks_exact_mut(4).zip(img.rgba.chunks_exact(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    Some(hbmp)
}

/// Drags `paths` (items of one folder) out with Windows' own drag and drop,
/// so other programs can take them; `image` becomes the drag image. Runs a
/// modal loop until the drop (or Escape) and returns the effect (1 copy,
/// 2 move, 4 link, 0 none).
/// How a drag handed to Windows ended.
pub struct DragOut {
    /// What the drop target did (a `DROPEFFECT`; 0 when nothing).
    pub effect: u32,
    /// The pointer came back over our window: the drag goes on there.
    pub returned: bool,
}

/// The folder all of `paths` are in, when they are in one (items listed
/// with their subfolders' may not be).
pub fn common_parent(paths: &[PathBuf]) -> Option<&Path> {
    let first = paths.first()?.parent()?;
    paths.iter().all(|p| p.parent() == Some(first)).then_some(first)
}

/// The texts shown under the drag image when the drop target does not
/// describe the drop itself: copy, move, create link.
pub type DragTexts = [String; 3];

pub fn drag_out(hwnd: isize, paths: &[PathBuf], image: Option<&Image>, texts: &DragTexts) -> windows::core::Result<DragOut> {
    use windows::Win32::Foundation::{COLORREF, POINT};
    use windows::Win32::System::Ole::{IDropSource, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::UI::Shell::{CLSID_DragDropHelper, IDragSourceHelper, IDragSourceHelper2, SHDoDragDrop, DSH_ALLOWDROPDESCRIPTIONTEXT, SHDRAGIMAGE};
    unsafe {
        let (_pidls, data) = data_object(HWND(hwnd as *mut _), paths)?;
        // The bitmap is made only once there is a helper to take it.
        let helper = image.and_then(|img| CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER).ok().map(|h| (img, h)));
        if let Some((img, helper)) = helper {
            if let Some(hbmp) = image_to_hbitmap(img) {
                // Lets the drop target show what the drop does ("Move to ...").
                if let Ok(h2) = helper.cast::<IDragSourceHelper2>() {
                    let _ = h2.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
                }
                let shdi = SHDRAGIMAGE {
                    sizeDragImage: SIZE { cx: img.width as i32, cy: img.height as i32 },
                    ptOffset: POINT { x: img.width as i32 / 2, y: img.height as i32 / 2 },
                    hbmpDragImage: hbmp,
                    crColorKey: COLORREF(0xFFFF_FFFF),
                };
                // On success the helper owns the bitmap.
                if helper.InitializeFromBitmap(&shdi, &data).is_err() {
                    let _ = DeleteObject(hbmp);
                }
            }
        }
        let source = DragSource {
            hwnd,
            data: data.clone(),
            texts: texts.clone(),
            shown: std::cell::RefCell::new(None),
        };
        let returned = std::rc::Rc::new(std::cell::Cell::new(false));
        let source: IDropSource = DragSourceRef { inner: source, flag: returned.clone() }.into();
        let effect = SHDoDragDrop(HWND(hwnd as *mut _), &data, &source, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)?;
        Ok(DragOut { effect: effect.0, returned: returned.get() })
    }
}

struct DragSource {
    hwnd: isize,
    data: windows::Win32::System::Com::IDataObject,
    texts: DragTexts,
    /// The description we put on the data object last: (image type, text).
    shown: std::cell::RefCell<Option<(i32, String)>>,
}

/// The drop source handed to `SHDoDragDrop`. Like Explorer's, it describes
/// the drop when the target does not, shows the normal arrow over the drag
/// image, and ends the drag when the pointer comes back over our window.
#[windows::core::implement(windows::Win32::System::Ole::IDropSource)]
struct DragSourceRef {
    inner: DragSource,
    flag: std::rc::Rc<std::cell::Cell<bool>>,
}

impl windows::Win32::System::Ole::IDropSource_Impl for DragSourceRef_Impl {
    fn QueryContinueDrag(&self, escape: windows::Win32::Foundation::BOOL, keys: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP, POINT, S_OK};
        use windows::Win32::System::SystemServices::MK_LBUTTON;
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, WindowFromPoint, GA_ROOT};
        if escape.as_bool() {
            return DRAGDROP_S_CANCEL;
        }
        if keys.0 & MK_LBUTTON.0 == 0 {
            return DRAGDROP_S_DROP;
        }
        let mut pt = POINT::default();
        let over_us = unsafe { GetCursorPos(&mut pt).is_ok() && GetAncestor(WindowFromPoint(pt), GA_ROOT).0 as isize == self.inner.hwnd };
        if over_us {
            self.flag.set(true);
            return DRAGDROP_S_CANCEL;
        }
        S_OK
    }

    fn GiveFeedback(&self, effect: windows::Win32::System::Ole::DROPEFFECT) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{DRAGDROP_S_USEDEFAULTCURSORS, S_OK};
        use windows::Win32::System::Ole::{DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
        use windows::Win32::UI::Shell::{DROPIMAGE_COPY, DROPIMAGE_INVALID, DROPIMAGE_LINK, DROPIMAGE_MOVE, DROPIMAGE_NONE};
        use windows::Win32::UI::WindowsAndMessaging::{LoadCursorW, PostMessageW, SetCursor, IDC_ARROW, WM_USER};
        let s = &self.inner;
        let current = drop_description(&s.data);
        let ours = s.shown.borrow().clone();
        // A description the target set (one that is not ours) stays.
        let target_set = current.as_ref().is_some_and(|c| c.0 != DROPIMAGE_INVALID.0 && Some(c) != ours.as_ref());
        if !target_set {
            let want = if effect.0 & DROPEFFECT_MOVE.0 != 0 {
                (DROPIMAGE_MOVE.0, s.texts[1].clone())
            } else if effect.0 & DROPEFFECT_COPY.0 != 0 {
                (DROPIMAGE_COPY.0, s.texts[0].clone())
            } else if effect.0 & DROPEFFECT_LINK.0 != 0 {
                (DROPIMAGE_LINK.0, s.texts[2].clone())
            } else {
                (DROPIMAGE_NONE.0, String::new())
            };
            if current.as_ref() != Some(&want) {
                set_drop_description(&s.data, want.0, &want.1);
            }
            *s.shown.borrow_mut() = Some(want);
        } else {
            *s.shown.borrow_mut() = None;
        }
        // Redraw the drag image each time: a description set by the target is
        // otherwise often drawn half way (the icon without its text).
        if let Some(w) = drag_window(&s.data) {
            // DDWM_UPDATEWINDOW
            unsafe {
                let _ = PostMessageW(w, WM_USER + 3, None, None);
            }
        }
        if data_flag(&s.data, "IsShowingLayered") {
            unsafe {
                if let Ok(c) = LoadCursorW(None, IDC_ARROW) {
                    SetCursor(c);
                }
            }
            S_OK
        } else {
            DRAGDROP_S_USEDEFAULTCURSORS
        }
    }
}

fn clip_format(name: &str) -> u16 {
    let w = wide(name);
    unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(PCWSTR(w.as_ptr())) as u16 }
}

fn hglobal_format(name: &str) -> windows::Win32::System::Com::FORMATETC {
    use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
    FORMATETC { cfFormat: clip_format(name), ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

/// Reads an HGLOBAL format of the data object as bytes.
fn data_bytes(data: &windows::Win32::System::Com::IDataObject, name: &str) -> Option<Vec<u8>> {
    use windows::Win32::System::Ole::ReleaseStgMedium;
    unsafe {
        let fmt = hglobal_format(name);
        let mut medium = data.GetData(&fmt).ok()?;
        let out = crate::win::Locked::new(medium.u.hGlobal).map(|l| l.bytes().to_vec());
        ReleaseStgMedium(&mut medium);
        out
    }
}

fn data_flag(data: &windows::Win32::System::Com::IDataObject, name: &str) -> bool {
    data_bytes(data, name).is_some_and(|b| b.len() >= 4 && i32::from_ne_bytes([b[0], b[1], b[2], b[3]]) != 0)
}

fn drag_window(data: &windows::Win32::System::Com::IDataObject) -> Option<HWND> {
    let b = data_bytes(data, "DragWindow")?;
    (b.len() >= 4).then(|| HWND(u32::from_ne_bytes([b[0], b[1], b[2], b[3]]) as usize as *mut _))
}

/// The drop description on the data object: (image type, message).
fn drop_description(data: &windows::Win32::System::Com::IDataObject) -> Option<(i32, String)> {
    use windows::Win32::UI::Shell::DROPDESCRIPTION;
    let b = data_bytes(data, "DropDescription")?;
    if b.len() < std::mem::size_of::<DROPDESCRIPTION>() {
        return None;
    }
    let d: DROPDESCRIPTION = unsafe { std::ptr::read_unaligned(b.as_ptr() as *const DROPDESCRIPTION) };
    let m = d.szMessage;
    Some((d.r#type.0, String::from_utf16_lossy(&m[..m.iter().position(|c| *c == 0).unwrap_or(m.len())])))
}

fn set_drop_description(data: &windows::Win32::System::Com::IDataObject, kind: i32, message: &str) {
    use windows::Win32::System::Com::{STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL};
    use windows::Win32::UI::Shell::{DROPDESCRIPTION, DROPIMAGETYPE};
    let mut d = DROPDESCRIPTION { r#type: DROPIMAGETYPE(kind), szMessage: [0; 260], szInsert: [0; 260] };
    for (i, c) in message.encode_utf16().take(259).enumerate() {
        d.szMessage[i] = c;
    }
    unsafe {
        let bytes = std::slice::from_raw_parts(&d as *const DROPDESCRIPTION as *const u8, std::mem::size_of::<DROPDESCRIPTION>());
        let Some(h) = crate::win::global_from_bytes(bytes) else { return };
        let fmt = hglobal_format("DropDescription");
        let medium = STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: *h }, pUnkForRelease: std::mem::ManuallyDrop::new(None) };
        // With fRelease the data object takes the memory.
        if data.SetData(&fmt, &medium, true).is_ok() {
            crate::win::hand_over(h);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn items_of_different_folders_have_no_menu_together() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(common_parent(&[p(r"C:\A\x.txt"), p(r"C:\A\y.txt")]), Some(Path::new(r"C:\A")));
        assert_eq!(common_parent(&[p(r"C:\A\x.txt"), p(r"C:\A\sub\y.txt")]), None);
        assert_eq!(common_parent(&[]), None);
        let e = ShellMenu::for_items(0, &[p(r"C:\A\x.txt"), p(r"C:\A\sub\y.txt")]).err().unwrap();
        assert_eq!(e.code(), windows::Win32::Foundation::E_INVALIDARG);
    }

    #[test]
    #[ignore = "loads every registered overlay handler; the PS4 SDK one can block in a windowless test process (run with --ignored)"]
    fn overlay_handlers_load() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        // On a helper thread with a deadline: a blocked extension must fail
        // the test rather than hang the run.
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            com_init();
            let o = Overlays::load();
            let _ = tx.send((o.count(), o.index_for(r"C:\Windows\no-such-file.xyz")));
            std::mem::forget(o);
        });
        let (count, index) = rx.recv_timeout(std::time::Duration::from_secs(30)).expect("overlay handlers did not load within 30 s");
        // Every Windows install registers a few (EnhancedStorageShell, Offline Files, ...).
        assert!(count > 0);
        assert_eq!(index, 0);
    }

    #[test]
    fn a_drag_carries_items_of_different_folders() {
        use windows::Win32::System::Com::{DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
        use windows::Win32::System::Ole::ReleaseStgMedium;
        use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        struct Remove(PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = std::env::temp_dir().join(format!("filer-drag-mixed-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _remove = Remove(dir.clone());
        std::fs::create_dir_all(dir.join("aaa")).unwrap();
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        std::fs::write(dir.join("sub").join("b.txt"), "b").unwrap();
        let carried = |paths: &[PathBuf]| -> Vec<PathBuf> {
            unsafe {
                let (_pidls, data) = data_object(HWND::default(), paths).unwrap();
                let fmt = FORMATETC { cfFormat: 15, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 };
                let mut medium = data.GetData(&fmt).unwrap();
                let h = HDROP(medium.u.hGlobal.0);
                let n = DragQueryFileW(h, u32::MAX, None);
                let mut out = Vec::new();
                for i in 0..n {
                    let mut buf = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
                    let len = DragQueryFileW(h, i, Some(&mut buf)) as usize;
                    out.push(PathBuf::from(String::from_utf16_lossy(&buf[..len])));
                }
                ReleaseStgMedium(&mut medium);
                out
            }
        };
        let same = [dir.join("aaa"), dir.join("a.txt")];
        assert_eq!(carried(&same), same);
        let mixed = [dir.join("aaa"), dir.join("sub").join("b.txt"), dir.join("a.txt")];
        assert_eq!(carried(&mixed), mixed);
    }

    #[test]
    fn accelerator_markers_are_removed() {
        assert_eq!(clean_text("&Open"), "Open");
        assert_eq!(clean_text("開く(&O)"), "開く(O)");
        assert_eq!(clean_text("Cut && paste\tCtrl+X"), "Cut & paste");
    }

    #[test]
    fn icons_for_files_and_virtual_folders() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let exe = std::env::current_exe().unwrap();
        let img = item_image(&exe.to_string_lossy(), 32, false, false).expect("exe icon");
        assert!(img.width >= 16 && img.rgba.len() == img.width * img.height * 4);
        assert!(item_image("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 16, false, false).is_some());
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

// ---------------------------------------------------------------- drop handlers

/// Files of this kind take drops (a drop handler is registered for them, as
/// for programs, scripts and shortcuts), as Explorer decides. By the kind's
/// effective class (the user's choice of program included); remembered per
/// extension.
pub fn has_drop_handler(ext: &str) -> bool {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use windows::Win32::System::Registry::{HKEY, HKEY_CLASSES_ROOT};
    use windows::Win32::UI::Shell::{AssocQueryKeyW, ASSOCF_NONE, ASSOCKEY_CLASS};
    static CACHE: OnceLock<Mutex<HashMap<String, bool>>> = OnceLock::new();
    let ext = ext.to_lowercase();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(v) = cache.lock().ok().and_then(|c| c.get(&ext).copied()) {
        return v;
    }
    let has = |root: HKEY| open_key(root, "shellex\\DropHandler").is_some();
    let dotted = wide(format!(".{ext}"));
    let v = !ext.is_empty()
        && unsafe {
            // The kind's class, then the extension's own key and the
            // association shared by every program for it.
            let class = AssocQueryKeyW(ASSOCF_NONE, ASSOCKEY_CLASS, PCWSTR(dotted.as_ptr()), PCWSTR::null()).ok().map(|k| Owned::new(k));
            class.is_some_and(|k| has(*k))
                || [format!(".{ext}"), format!("SystemFileAssociations\\.{ext}")]
                    .into_iter()
                    .any(|p| open_key(HKEY_CLASSES_ROOT, &p).is_some_and(|k| has(*k)))
        };
    if let Ok(mut c) = cache.lock() {
        c.insert(ext, v);
    }
    v
}

/// Drops `paths` on the file `target` through its own drop handler (a
/// program runs with them, a script gets them...), as Explorer does. The
/// modifier keys pick copy (Ctrl), move (Shift) or link (Alt). Returns the
/// effect the handler took (0: refused).
pub fn drop_on(target: &Path, paths: &[PathBuf], ctrl: bool, shift: bool, alt: bool) -> windows::core::Result<u32> {
    use windows::Win32::Foundation::POINTL;
    use windows::Win32::System::Ole::{IDropTarget, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_CONTROL, MK_LBUTTON, MK_SHIFT};
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    unsafe {
        // What is dropped: all of them, from whatever folders.
        let (_pidls, data) = data_object(HWND::default(), paths)?;
        // Where it is dropped: the file's drop handler.
        let (_tp, drop_target) = ui_object::<IDropTarget>(HWND::default(), &[target])?;
        let mut keys = 0u32;
        if ctrl {
            keys |= MK_CONTROL.0;
        }
        if shift {
            keys |= MK_SHIFT.0;
        }
        if alt {
            keys |= 0x20;
        }
        let mut cur = windows::Win32::Foundation::POINT::default();
        let _ = GetCursorPos(&mut cur);
        let pt = POINTL { x: cur.x, y: cur.y };
        let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
        let mut effect: DROPEFFECT = all;
        drop_target.DragEnter(&data, MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0), pt, &mut effect)?;
        if effect.0 == 0 {
            let _ = drop_target.DragLeave();
            return Ok(0);
        }
        let mut effect = all;
        drop_target.DragOver(MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0), pt, &mut effect)?;
        let mut effect = all;
        drop_target.Drop(&data, MODIFIERKEYS_FLAGS(keys), pt, &mut effect)?;
        Ok(effect.0)
    }
}
