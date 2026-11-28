//! Windows Shell integration through COM: file icons and thumbnails, and the
//! system context menu (enumerated so it can be drawn with our own UI).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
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
use windows::Win32::System::Registry::{RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_LOCAL_MACHINE, KEY_READ, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::{IShellIconOverlayIdentifier, ISIOI_ICONFILE, ISIOI_ICONINDEX};
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, GetIconInfo, PrivateExtractIconsW, HICON, ICONINFO};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, DestroyMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUITEMINFOW,
    MFS_DISABLED, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
    MIIM_STRING, MIIM_SUBMENU, SW_SHOWNORMAL, WM_INITMENUPOPUP,
};

const CMIC_MASK_UNICODE: u32 = 0x4000;

fn wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(Some(0)).collect()
}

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
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    // Ignored shell extensions are kept out of every thread that talks to the shell.
    crate::shell_block::register_on_this_thread();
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
        let w = wide(OsStr::new(path));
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
            let key = wide(OsStr::new(OVERLAY_KEY));
            let mut hkey = HKEY::default();
            if RegOpenKeyExW(HKEY_LOCAL_MACHINE, PCWSTR(key.as_ptr()), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
                return Self { handlers };
            }
            let mut names = Vec::new();
            for i in 0.. {
                let mut buf = [0u16; 256];
                let mut len = buf.len() as u32;
                if RegEnumKeyExW(hkey, i, PWSTR(buf.as_mut_ptr()), &mut len, None, PWSTR::null(), None, None) != ERROR_SUCCESS {
                    break;
                }
                names.push(buf[..len as usize].to_vec());
            }
            for name in names {
                let mut sub = name.clone();
                sub.push(0);
                let mut data = [0u16; 64];
                let mut size = (data.len() * 2) as u32;
                if RegGetValueW(hkey, PCWSTR(sub.as_ptr()), PCWSTR::null(), RRF_RT_REG_SZ, None, Some(data.as_mut_ptr() as *mut _), Some(&mut size)) != ERROR_SUCCESS {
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
            let _ = RegCloseKey(hkey);
        }
        Self { handlers }
    }

    #[cfg_attr(not(test), allow(dead_code))]
    pub fn count(&self) -> usize {
        self.handlers.len()
    }

    /// 1-based handler number of the overlay to show on `path`, 0 for none.
    pub fn index_for(&self, path: &str) -> u8 {
        let w = wide(OsStr::new(path));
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
        let img = unsafe { icon_to_image(icons[0]) };
        unsafe {
            let _ = DestroyIcon(icons[0]);
        }
        img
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
    cm: IContextMenu,
    hmenu: HMENU,
    pub items: Vec<MenuItem>,
    dir: PathBuf,
}

impl Drop for ShellMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.hmenu);
        }
    }
}

struct Pidls(Vec<*mut ITEMIDLIST>);

impl Drop for Pidls {
    fn drop(&mut self) {
        for p in &self.0 {
            unsafe { ILFree(Some(*p as *const _)) };
        }
    }
}

fn parse(path: &Path) -> windows::core::Result<*mut ITEMIDLIST> {
    let w = wide(path.as_os_str());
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
            let _ = DestroyMenu(this.hmenu);
            std::mem::forget(std::ptr::read(&this.cm));
            drop(std::ptr::read(&this.items));
            drop(std::ptr::read(&this.dir));
        }
    }

    fn build(cm: IContextMenu, dir: PathBuf) -> windows::core::Result<Self> {
        unsafe {
            let hmenu = CreatePopupMenu()?;
            cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME)?;
            let cm2: Option<IContextMenu2> = cm.cast().ok();
            let items = read_menu(&cm, cm2.as_ref(), hmenu, 0);
            Ok(Self { cm, hmenu, items, dir })
        }
    }

    /// Menu for one or more items sharing the same parent folder.
    pub fn for_items(hwnd: isize, paths: &[PathBuf]) -> windows::core::Result<Self> {
        unsafe {
            let pidls = Pidls(paths.iter().map(|p| parse(p)).collect::<windows::core::Result<_>>()?);
            let first = *pidls.0.first().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
            let parent: IShellFolder = SHBindToParent(first, None)?;
            let children: Vec<*const ITEMIDLIST> =
                pidls.0.iter().map(|p| ILFindLastID(*p) as *const _).collect();
            let cm: IContextMenu = parent.GetUIObjectOf(HWND(hwnd as *mut _), &children, None)?;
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
        let dir_w = wide(self.dir.as_os_str());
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
        let l = wide(lnk.as_os_str());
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
        let t = wide(target.as_os_str());
        link.SetPath(PCWSTR(t.as_ptr()))?;
        if let Some(dir) = target.parent() {
            let d = wide(dir.as_os_str());
            let _ = link.SetWorkingDirectory(PCWSTR(d.as_ptr()));
        }
        let file: IPersistFile = link.cast()?;
        let l = wide(lnk.as_os_str());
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
pub fn drag_out(hwnd: isize, paths: &[PathBuf], image: Option<&Image>) -> windows::core::Result<u32> {
    use windows::Win32::Foundation::{COLORREF, POINT};
    use windows::Win32::System::Com::IDataObject;
    use windows::Win32::System::Ole::{IDropSource, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::UI::Shell::{IDragSourceHelper, IDragSourceHelper2, SHDoDragDrop, CLSID_DragDropHelper, DSH_ALLOWDROPDESCRIPTIONTEXT, SHDRAGIMAGE};
    unsafe {
        let parent_dir = paths.first().and_then(|p| p.parent()).map(Path::to_path_buf);
        let same: Vec<&PathBuf> = paths.iter().filter(|p| p.parent().map(Path::to_path_buf) == parent_dir).collect();
        let pidls = Pidls(same.iter().map(|p| parse(p)).collect::<windows::core::Result<_>>()?);
        let first = *pidls.0.first().ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_INVALIDARG))?;
        let parent: IShellFolder = SHBindToParent(first, None)?;
        let children: Vec<*const ITEMIDLIST> = pidls.0.iter().map(|p| ILFindLastID(*p) as *const _).collect();
        let data: IDataObject = parent.GetUIObjectOf(HWND(hwnd as *mut _), &children, None)?;
        if let Some(img) = image {
            if let (Ok(helper), Some(hbmp)) = (
                CoCreateInstance::<_, IDragSourceHelper>(&CLSID_DragDropHelper, None, CLSCTX_INPROC_SERVER),
                image_to_hbitmap(img),
            ) {
                let shdi = SHDRAGIMAGE {
                    sizeDragImage: SIZE { cx: img.width as i32, cy: img.height as i32 },
                    ptOffset: POINT { x: img.width as i32 / 2, y: img.height as i32 / 2 },
                    hbmpDragImage: hbmp,
                    crColorKey: COLORREF(0xFFFF_FFFF),
                };
                // Lets the drop target show what the drop does ("Move to ...").
                if let Ok(h2) = helper.cast::<IDragSourceHelper2>() {
                    let _ = h2.SetFlags(DSH_ALLOWDROPDESCRIPTIONTEXT.0 as u32);
                }
                // On success the helper owns the bitmap.
                if helper.InitializeFromBitmap(&shdi, &data).is_err() {
                    let _ = DeleteObject(hbmp);
                }
            }
        }
        let effect = SHDoDragDrop(HWND(hwnd as *mut _), &data, None::<&IDropSource>, DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK)?;
        Ok(effect.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
}
