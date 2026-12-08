//! The shell's context menu of items or of a folder's empty area: asking
//! the shell for it, reading its items (to draw them with our own UI) and
//! running one of them. A menu is used on the thread that made it;
//! `crate::shell_menu` runs it on a thread of its own, off the UI thread.

use std::path::{Path, PathBuf};

use windows::core::{Interface, PCSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::HBITMAP;
use windows::Win32::UI::Shell::{
    IContextMenu, IContextMenu2, IShellFolder, SHGetDesktopFolder, CMF_CANRENAME, CMF_EXPLORE,
    CMF_NORMAL, CMINVOKECOMMANDINFO, CMINVOKECOMMANDINFOEX, GCS_VERBW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreatePopupMenu, GetMenuItemCount, GetMenuItemInfoW, HMENU, MENUITEMINFOW,
    MFS_DISABLED, MFT_OWNERDRAW, MFT_SEPARATOR, MIIM_BITMAP, MIIM_FTYPE, MIIM_ID, MIIM_STATE,
    MIIM_STRING, MIIM_SUBMENU, SW_SHOWNORMAL, WM_INITMENUPOPUP,
};

use super::dnd::common_parent;
use super::image::{bitmap_to_image, Image};
use super::{parse, ui_object, Pidls};
use crate::win::{wide, Owned};

const CMIC_MASK_UNICODE: u32 = 0x4000;

/// The command ids given to `QueryContextMenu`; a command is named by its
/// offset from the first.
const FIRST_ID: u32 = 1;
const LAST_ID: u32 = 0x7FFF;
/// Submenus deeper than this are not read; an item opening one is dropped.
const MAX_DEPTH: u32 = 4;

/// The offset of a command id, or `None` when the id is not one the menu
/// was given (0 for an item added without `MIIM_ID`, the submenu's handle
/// for one added with `MF_POPUP`): the shell would take a larger "offset"
/// for a pointer to a verb string.
fn command_offset(id: u32) -> Option<usize> {
    (FIRST_ID..=LAST_ID).contains(&id).then(|| (id - FIRST_ID) as usize)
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
    bitmap_to_image(h).map(std::sync::Arc::new)
}

unsafe fn verb_of(cm: &IContextMenu, offset: usize) -> String {
    let mut buf = [0u16; 128];
    let ok = cm
        .GetCommandString(
            offset,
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

/// Reads the items of `hmenu`; `verb` gives the verb of a command offset.
unsafe fn read_menu(
    cm2: Option<&IContextMenu2>,
    hmenu: HMENU,
    depth: u32,
    verb: &mut dyn FnMut(usize) -> String,
) -> Vec<MenuItem> {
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
        if !full.hSubMenu.is_invalid() {
            if depth >= MAX_DEPTH {
                continue;
            }
            if let Some(cm2) = cm2 {
                let _ = cm2.HandleMenuMsg(
                    WM_INITMENUPOPUP,
                    WPARAM(full.hSubMenu.0 as usize),
                    LPARAM(i as isize),
                );
            }
            submenu = read_menu(cm2, full.hSubMenu, depth + 1, verb);
            if submenu.iter().all(|m| m.separator) {
                continue;
            }
        }
        if text.is_empty() {
            continue;
        }
        let id = full.wID;
        let verb = if submenu.is_empty() {
            let Some(offset) = command_offset(id) else { continue };
            verb(offset)
        } else {
            String::new()
        };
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
            cm.QueryContextMenu(*hmenu, 0, FIRST_ID, LAST_ID, CMF_NORMAL | CMF_EXPLORE | CMF_CANRENAME)?;
            let cm2: Option<IContextMenu2> = cm.cast().ok();
            let items = read_menu(cm2.as_ref(), *hmenu, 0, &mut |offset| verb_of(&cm, offset));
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

    /// Runs command `id` in this process. It may go on on threads of its own
    /// once this returns (Send to > Compressed (zipped) folder writes the
    /// zip so): the process waits for it as it ends (`keep_process`, #560).
    pub fn invoke(&self, hwnd: isize, id: u32) -> windows::core::Result<()> {
        let Some(offset) = command_offset(id) else {
            return Err(windows::Win32::Foundation::E_INVALIDARG.into());
        };
        let dir_w = wide(&self.dir);
        let ici = CMINVOKECOMMANDINFOEX {
            cbSize: std::mem::size_of::<CMINVOKECOMMANDINFOEX>() as u32,
            fMask: CMIC_MASK_UNICODE,
            hwnd: HWND(hwnd as *mut _),
            lpVerb: PCSTR(offset as *const u8),
            lpVerbW: PCWSTR(offset as *const u16),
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

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::UI::WindowsAndMessaging::{AppendMenuW, InsertMenuItemW, MF_POPUP};

    #[test]
    fn items_of_different_folders_have_no_menu_together() {
        let p = |s: &str| PathBuf::from(s);
        assert_eq!(common_parent(&[p(r"C:\A\x.txt"), p(r"C:\A\y.txt")]), Some(Path::new(r"C:\A")));
        assert_eq!(common_parent(&[p(r"C:\A\x.txt"), p(r"C:\A\sub\y.txt")]), None);
        assert_eq!(common_parent(&[]), None);
        let e = ShellMenu::for_items(0, &[p(r"C:\A\x.txt"), p(r"C:\A\sub\y.txt")]).err().unwrap();
        assert_eq!(e.code(), windows::Win32::Foundation::E_INVALIDARG);
    }

    unsafe fn add(menu: HMENU, text: &str, id: Option<u32>, sub: Option<HMENU>) {
        let w = wide(text);
        let mut mii = MENUITEMINFOW {
            cbSize: std::mem::size_of::<MENUITEMINFOW>() as u32,
            fMask: MIIM_STRING,
            dwTypeData: PWSTR(w.as_ptr() as *mut u16),
            ..Default::default()
        };
        if let Some(id) = id {
            mii.fMask |= MIIM_ID;
            mii.wID = id;
        }
        if let Some(sub) = sub {
            mii.fMask |= MIIM_SUBMENU;
            mii.hSubMenu = sub;
        }
        let at = GetMenuItemCount(menu) as u32;
        InsertMenuItemW(menu, at, true, &mii).unwrap();
    }

    fn names(items: &[MenuItem]) -> Vec<String> {
        items.iter().map(|m| m.text.clone()).collect()
    }

    #[test]
    fn items_without_a_command_id_of_the_menu_are_dropped() {
        unsafe {
            let root = Owned::new(CreatePopupMenu().unwrap());
            add(*root, "Open", Some(1), None);
            add(*root, "Last", Some(LAST_ID), None);
            add(*root, "No id", None, None);
            add(*root, "Past last", Some(LAST_ID + 1), None);
            let popup = CreatePopupMenu().unwrap();
            add(popup, "Inside", Some(2), None);
            AppendMenuW(*root, MF_POPUP, popup.0 as usize, PCWSTR(wide("Popup").as_ptr())).unwrap();
            let empty = CreatePopupMenu().unwrap();
            AppendMenuW(*root, MF_POPUP, empty.0 as usize, PCWSTR(wide("Empty popup").as_ptr())).unwrap();
            // Nested deeper than the menus that are read.
            let mut deepest = CreatePopupMenu().unwrap();
            add(deepest, "Too deep", Some(3), None);
            for level in (0..=MAX_DEPTH).rev() {
                let parent = CreatePopupMenu().unwrap();
                add(parent, &format!("Level {level}"), Some(4), None);
                AppendMenuW(parent, MF_POPUP, deepest.0 as usize, PCWSTR(wide(format!("Sub {level}")).as_ptr())).unwrap();
                deepest = parent;
            }
            AppendMenuW(*root, MF_POPUP, deepest.0 as usize, PCWSTR(wide("Deep").as_ptr())).unwrap();

            let mut asked = Vec::new();
            let items = read_menu(None, *root, 0, &mut |offset| {
                asked.push(offset);
                format!("verb{offset}")
            });
            assert_eq!(names(&items), ["Open", "Last", "Popup", "Deep"]);
            assert_eq!((items[0].id, items[0].verb.as_str()), (1, "verb0"));
            assert_eq!((items[1].id, items[1].verb.as_str()), (LAST_ID, "verb32766"));
            assert_eq!(names(&items[2].submenu), ["Inside"]);
            assert!(items[2].verb.is_empty());
            let mut level = &items[3];
            for n in 0..MAX_DEPTH - 1 {
                assert_eq!(names(&level.submenu), [format!("Level {n}"), format!("Sub {n}")]);
                level = &level.submenu[1];
            }
            // The submenu below the deepest one read is dropped with its item.
            assert_eq!(names(&level.submenu), [format!("Level {}", MAX_DEPTH - 1)]);
            assert!(asked.iter().all(|&o| o < LAST_ID as usize), "{asked:?}");
            let mut all = items.clone();
            while let Some(it) = all.pop() {
                assert!(it.separator || !it.submenu.is_empty() || command_offset(it.id).is_some(), "{} {}", it.text, it.id);
                all.extend(it.submenu);
            }
        }
    }

    #[test]
    fn only_the_menu_command_ids_are_invoked() {
        assert_eq!(command_offset(1), Some(0));
        assert_eq!(command_offset(LAST_ID), Some(LAST_ID as usize - 1));
        assert_eq!(command_offset(0), None);
        assert_eq!(command_offset(LAST_ID + 1), None);
        assert_eq!(command_offset(u32::MAX), None);
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        crate::shell::com_init();
        let menu = ShellMenu::for_background(0, &std::env::temp_dir()).unwrap();
        for id in [0, LAST_ID + 1, 0x1234_5678] {
            assert_eq!(menu.invoke(0, id).unwrap_err().code(), windows::Win32::Foundation::E_INVALIDARG);
        }
        menu.keep_extensions();
    }

    #[test]
    fn accelerator_markers_are_removed() {
        assert_eq!(clean_text("&Open"), "Open");
        assert_eq!(clean_text("開く(&O)"), "開く(O)");
        assert_eq!(clean_text("Cut && paste\tCtrl+X"), "Cut & paste");
    }
}
