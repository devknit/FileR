use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::DeleteObject;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::UI::Shell::Common::ITEMIDLIST;

use super::image::{image_to_hbitmap, Image};
use super::{ui_object, Pidls};
use crate::win::{open_key, wide, Owned};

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

/// How a drag handed to Windows goes on by the keys alone (None: it goes
/// on, unless the pointer is back over our window). Escape cancels it, and
/// so does the right or middle button pressed, as in Explorer; the left
/// button let go drops it.
fn next_by_keys(escape: bool, keys: u32) -> Option<windows::core::HRESULT> {
    use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP};
    use windows::Win32::System::SystemServices::{MK_LBUTTON, MK_MBUTTON, MK_RBUTTON};
    if escape || keys & (MK_RBUTTON.0 | MK_MBUTTON.0) != 0 {
        Some(DRAGDROP_S_CANCEL)
    } else if keys & MK_LBUTTON.0 == 0 {
        Some(DRAGDROP_S_DROP)
    } else {
        None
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
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, POINT, S_OK};
        use windows::Win32::UI::WindowsAndMessaging::{GetAncestor, GetCursorPos, WindowFromPoint, GA_ROOT};
        if let Some(next) = next_by_keys(escape.as_bool(), keys.0) {
            return next;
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
/// effect the handler told on the drop (None: it refused them, not dropped
/// on). The items and the file are opened, and the handler called, with the
/// end of the process held off (see `platform::PathAsks`): on a thread of
/// FileR's, one on Google Drive's drive would leave FileR behind for good
/// were it closed meanwhile (#555). Not once FileR is ending. What the
/// handler goes on doing on threads of its own is not waited for.
pub fn drop_on(target: &Path, paths: &[PathBuf], ctrl: bool, shift: bool, alt: bool) -> windows::core::Result<Option<u32>> {
    use windows::Win32::Foundation::{E_ABORT, POINTL};
    use windows::Win32::System::Ole::IDropTarget;
    use windows::Win32::System::SystemServices::{MK_CONTROL, MK_SHIFT};
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;
    let asks = crate::platform::PathAsks::of_any(std::iter::once(target).chain(paths.iter().map(PathBuf::as_path)));
    let Some(_ask) = asks.ask() else { return Err(E_ABORT.into()) };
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
        hand_drop(&drop_target, &data, keys, pt)
    }
}

/// Drags `data` onto `target` and drops it there (with the modifier `keys`
/// at `pt`), calling the target as `DoDragDrop` does. Returns the effect the
/// target told on the drop, None when it refused them before (none of copy,
/// move and link): it is then left (`DragLeave`), not dropped on. The effect
/// told on the drop may be none though the target took them (a move done
/// as an optimized one, a drop done later). A target that fails once
/// entered is left too; one that fails on entering was never entered.
unsafe fn hand_drop(target: &windows::Win32::System::Ole::IDropTarget, data: &windows::Win32::System::Com::IDataObject, keys: u32, pt: windows::Win32::Foundation::POINTL) -> windows::core::Result<Option<u32>> {
    use windows::Win32::System::Ole::{DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE};
    use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_LBUTTON};
    let all = DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK;
    let mut effect: DROPEFFECT = all;
    target.DragEnter(data, MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0), pt, &mut effect)?;
    if effect.0 & all.0 == 0 {
        let _ = target.DragLeave();
        return Ok(None);
    }
    let mut effect = all;
    if let Err(e) = target.DragOver(MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0), pt, &mut effect) {
        let _ = target.DragLeave();
        return Err(e);
    }
    if effect.0 & all.0 == 0 {
        let _ = target.DragLeave();
        return Ok(None);
    }
    let mut effect = all;
    target.Drop(data, MODIFIERKEYS_FLAGS(keys), pt, &mut effect)?;
    Ok(Some(effect.0 & all.0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::com_init;

    #[test]
    fn another_button_pressed_cancels_a_drag_out() {
        use windows::Win32::Foundation::{DRAGDROP_S_CANCEL, DRAGDROP_S_DROP};
        use windows::Win32::System::SystemServices::{MK_CONTROL, MK_LBUTTON, MK_MBUTTON, MK_RBUTTON, MK_SHIFT};
        let (left, alt) = (MK_LBUTTON.0, 0x20);
        // The left button held, with modifiers or not: it goes on.
        for keys in [left, left | MK_CONTROL.0, left | MK_SHIFT.0, left | alt] {
            assert_eq!(next_by_keys(false, keys), None, "{keys:#x}");
        }
        // Let go: dropped.
        assert_eq!(next_by_keys(false, 0), Some(DRAGDROP_S_DROP));
        assert_eq!(next_by_keys(false, MK_CONTROL.0), Some(DRAGDROP_S_DROP));
        // Escape, or the right or middle button pressed (the left one let go
        // with it or not): cancelled.
        assert_eq!(next_by_keys(true, left), Some(DRAGDROP_S_CANCEL));
        for keys in [left | MK_RBUTTON.0, left | MK_MBUTTON.0, MK_RBUTTON.0, MK_MBUTTON.0] {
            assert_eq!(next_by_keys(false, keys), Some(DRAGDROP_S_CANCEL), "{keys:#x}");
        }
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
        // The temporary folder may be named short (8.3, as on GitHub's runners)
        // and the drag carries the long names.
        let long = |paths: &[PathBuf]| -> Vec<PathBuf> { paths.iter().map(|p| std::fs::canonicalize(p).unwrap()).collect() };
        let same = [dir.join("aaa"), dir.join("a.txt")];
        assert_eq!(long(&carried(&same)), long(&same));
        let mixed = [dir.join("aaa"), dir.join("sub").join("b.txt"), dir.join("a.txt")];
        assert_eq!(long(&carried(&mixed)), long(&mixed));
    }

    /// The shell takes a name ending in a dot or a space for another item
    /// (`x` for `x.`, `\\?\` it refuses): the menus, a drag out, a drop on
    /// a file and the images are not made of such an item, nor of one
    /// inside a folder so named, but refused as a name it does not take
    /// (#592). The item without them is as before.
    #[test]
    fn the_shell_is_handed_no_name_it_takes_for_another() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let dir = std::env::temp_dir().join(format!("filer-shell-dot-names-{}", std::process::id()));
        let whole = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
        let _ = std::fs::remove_dir_all(whole(&dir));
        let (x, x_dot, d_dot) = (dir.join("x"), dir.join("x."), dir.join("d."));
        for d in [&x, &x_dot, &d_dot] {
            std::fs::create_dir_all(whole(d)).unwrap();
        }
        std::fs::write(whole(&x.join("in.txt")), "x").unwrap();
        std::fs::write(whole(&x_dot.join("in.txt")), "x.").unwrap();
        std::fs::write(whole(&d_dot.join("in.txt")), "d.").unwrap();
        let (note, note_dot) = (dir.join("note.txt"), dir.join("note.txt."));
        std::fs::write(whole(&note), "n").unwrap();
        std::fs::write(whole(&note_dot), "n.").unwrap();
        let invalid_name = windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_INVALID_NAME.0);
        let refused = |r: windows::core::Result<()>, what: &str| assert_eq!(r.map_err(|e| e.code()), Err(invalid_name), "{what}");
        refused(crate::shell::ShellMenu::for_items(0, &[x_dot.clone()]).map(|m| m.keep_extensions()), "the menu of x.");
        refused(crate::shell::ShellMenu::for_items(0, &[x.clone(), x_dot.clone()]).map(|m| m.keep_extensions()), "the menu of x and x.");
        refused(crate::shell::ShellMenu::for_items(0, &[d_dot.join("in.txt")]).map(|m| m.keep_extensions()), "the menu of an item in d.");
        refused(crate::shell::ShellMenu::for_background(0, &x_dot).map(|m| m.keep_extensions()), "the menu of x.'s empty area");
        refused(unsafe { data_object(HWND::default(), &[x_dot.clone()]) }.map(|_| ()), "a drag out of x.");
        refused(unsafe { data_object(HWND::default(), &[x.join("in.txt"), d_dot.join("in.txt")]) }.map(|_| ()), "a drag out of items of folders, one in d.");
        // A text file takes no drop: nothing is run, before or after.
        refused(drop_on(&note_dot, &[x.join("in.txt")], false, false, false).map(|_| ()), "a drop on note.txt.");
        refused(drop_on(&note, &[x_dot.clone()], false, false, false).map(|_| ()), "a drop of x.");
        assert!(crate::shell::item_image(&x_dot.to_string_lossy(), 32, false).is_none(), "an icon of x.");
        assert!(crate::shell::item_image(&note_dot.to_string_lossy(), 32, true).is_none(), "a thumbnail of note.txt.");
        // The items without the dot.
        crate::shell::ShellMenu::for_items(0, &[x.clone()]).expect("the menu of x").keep_extensions();
        assert!(unsafe { data_object(HWND::default(), &[x.clone(), note.clone()]) }.is_ok(), "a drag out of x");
        assert!(crate::shell::item_image(&x.to_string_lossy(), 32, false).is_some(), "an icon of x");
        // Nothing was changed: removed by their exact names.
        assert_eq!(std::fs::read_to_string(whole(&x.join("in.txt"))).unwrap(), "x");
        assert_eq!(std::fs::read_dir(whole(&x)).unwrap().count(), 1, "nothing dropped in x");
        std::fs::remove_dir_all(whole(&dir)).unwrap();
    }

    /// Nor one named as a device alone (`CON`, `nul`), nor one inside a
    /// folder so named: the shell takes no item by such a name (it fails
    /// with ERROR_BAD_DEVICE, in any folder of the path), and what it is
    /// handed by other programs (`nul` dropped in Explorer) it takes for
    /// copied while copying nothing (#608). Refused as a name it does not
    /// take, before it is asked. With an extension (`CON.txt`), the shell
    /// takes the item (Windows 11): handed as before.
    #[test]
    fn the_shell_is_handed_no_name_kept_for_a_device_alone() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let dir = std::env::temp_dir().join(format!("filer-shell-device-names-{}", std::process::id()));
        let whole = |p: &Path| PathBuf::from(format!(r"\\?\{}", p.display()));
        let _ = std::fs::remove_dir_all(whole(&dir));
        let (con, nul, con_txt) = (dir.join("CON"), dir.join("nul"), dir.join("CON.txt"));
        std::fs::create_dir_all(whole(&con)).unwrap();
        std::fs::write(whole(&con.join("in.txt")), "in CON").unwrap();
        std::fs::write(whole(&nul), "nul").unwrap();
        std::fs::write(whole(&con_txt), "CON.txt").unwrap();
        let invalid_name = windows::core::HRESULT::from_win32(windows::Win32::Foundation::ERROR_INVALID_NAME.0);
        let refused = |r: windows::core::Result<()>, what: &str| assert_eq!(r.map_err(|e| e.code()), Err(invalid_name), "{what}");
        refused(crate::shell::ShellMenu::for_items(0, &[nul.clone()]).map(|m| m.keep_extensions()), "the menu of nul");
        refused(crate::shell::ShellMenu::for_items(0, &[con.clone()]).map(|m| m.keep_extensions()), "the menu of CON");
        refused(crate::shell::ShellMenu::for_items(0, &[con.join("in.txt")]).map(|m| m.keep_extensions()), "the menu of an item in CON");
        refused(crate::shell::ShellMenu::for_background(0, &con).map(|m| m.keep_extensions()), "the menu of CON's empty area");
        refused(unsafe { data_object(HWND::default(), &[nul.clone()]) }.map(|_| ()), "a drag out of nul");
        refused(unsafe { data_object(HWND::default(), &[con_txt.clone(), con.join("in.txt")]) }.map(|_| ()), "a drag out of items of folders, one in CON");
        // A text file takes no drop: nothing is run.
        refused(drop_on(&con_txt, &[nul.clone()], false, false, false).map(|_| ()), "a drop of nul");
        assert!(crate::shell::item_image(&nul.to_string_lossy(), 32, false).is_none(), "an icon of nul");
        // With an extension, as before.
        crate::shell::ShellMenu::for_items(0, &[con_txt.clone()]).expect("the menu of CON.txt").keep_extensions();
        assert!(unsafe { data_object(HWND::default(), &[con_txt.clone()]) }.is_ok(), "a drag out of CON.txt");
        assert!(crate::shell::item_image(&con_txt.to_string_lossy(), 32, false).is_some(), "an icon of CON.txt");
        assert_eq!(std::fs::read_to_string(whole(&nul)).unwrap(), "nul");
        std::fs::remove_dir_all(whole(&dir)).unwrap();
    }

    /// A drop target that answers as told and notes what it is called with.
    #[windows::core::implement(windows::Win32::System::Ole::IDropTarget)]
    struct Target {
        enter: Result<u32, windows::core::HRESULT>,
        over: Result<u32, windows::core::HRESULT>,
        /// What the drop tells, when not as `over`.
        dropped: Option<u32>,
        calls: std::rc::Rc<std::cell::RefCell<Vec<&'static str>>>,
    }

    impl Target_Impl {
        fn answer(&self, name: &'static str, with: Result<u32, windows::core::HRESULT>, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
            self.calls.borrow_mut().push(name);
            let e = with.map_err(windows::core::Error::from)?;
            unsafe { *effect = windows::Win32::System::Ole::DROPEFFECT(e) };
            Ok(())
        }
    }

    impl windows::Win32::System::Ole::IDropTarget_Impl for Target_Impl {
        fn DragEnter(&self, _: Option<&windows::Win32::System::Com::IDataObject>, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
            self.answer("DragEnter", self.enter, effect)
        }
        fn DragOver(&self, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
            self.answer("DragOver", self.over, effect)
        }
        fn DragLeave(&self) -> windows::core::Result<()> {
            self.calls.borrow_mut().push("DragLeave");
            Ok(())
        }
        fn Drop(&self, _: Option<&windows::Win32::System::Com::IDataObject>, _: windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS, _: &windows::Win32::Foundation::POINTL, effect: *mut windows::Win32::System::Ole::DROPEFFECT) -> windows::core::Result<()> {
            self.answer("Drop", self.dropped.map(Ok).unwrap_or(self.over), effect)
        }
    }

    /// A drop on a file is made (the items and the file opened, the
    /// handler called) with the end of the process held off: on a thread of
    /// FileR's, an item on Google Drive's drive would leave FileR behind for
    /// good were it closed meanwhile (#555). (The file is not there: no
    /// handler runs in tests.)
    #[test]
    fn a_drop_on_a_file_is_made_with_the_end_of_the_process_held_off() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("filer-drop-on-held-off-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("a.txt");
        std::fs::write(&file, "a").unwrap();
        let (f, target) = (file.clone(), dir.join("gone.exe"));
        let (held, dropped) = crate::platform::held_off(&file, move || {
            com_init();
            drop_on(&target, &[f], false, false, false).is_ok()
        });
        assert_eq!((held, dropped), (true, false));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_drop_is_handed_over_only_when_the_target_takes_it() {
        use windows::Win32::Foundation::{E_UNEXPECTED, POINTL};
        use windows::Win32::System::Ole::IDropTarget;
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let (_pidls, data) = unsafe { data_object(HWND::default(), &[std::env::temp_dir()]) }.unwrap();
        let drop_as = |enter: Result<u32, windows::core::HRESULT>, over: Result<u32, windows::core::HRESULT>, dropped: Option<u32>| {
            let calls = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
            let target: IDropTarget = Target { enter, over, dropped, calls: calls.clone() }.into();
            let r = unsafe { hand_drop(&target, &data, 0, POINTL::default()) }.map_err(|e| e.code());
            let calls = calls.borrow().clone();
            (r, calls)
        };
        let run = |enter, over| drop_as(enter, over, None);
        // Taken: copy.
        assert_eq!(run(Ok(1), Ok(1)), (Ok(Some(1)), vec!["DragEnter", "DragOver", "Drop"]));
        // Taken with scrolling too: only the copy is told.
        assert_eq!(run(Ok(1), Ok(0x8000_0001)), (Ok(Some(1)), vec!["DragEnter", "DragOver", "Drop"]));
        // Dropped on, telling none (an optimized move, a drop done later):
        // dropped all the same, not refused.
        assert_eq!(drop_as(Ok(2), Ok(2), Some(0)), (Ok(Some(0)), vec!["DragEnter", "DragOver", "Drop"]));
        // Refused on entering: it is left.
        assert_eq!(run(Ok(0), Ok(1)), (Ok(None), vec!["DragEnter", "DragLeave"]));
        // Refused over it: it is left, not dropped on.
        assert_eq!(run(Ok(1), Ok(0)), (Ok(None), vec!["DragEnter", "DragOver", "DragLeave"]));
        // Only scrolling over it: none of copy, move and link.
        assert_eq!(run(Ok(1), Ok(0x8000_0000)), (Ok(None), vec!["DragEnter", "DragOver", "DragLeave"]));
        // Failed over it: it is left all the same.
        assert_eq!(run(Ok(1), Err(E_UNEXPECTED)), (Err(E_UNEXPECTED), vec!["DragEnter", "DragOver", "DragLeave"]));
        // Failed on entering: never entered, so not left.
        assert_eq!(run(Err(E_UNEXPECTED), Ok(1)), (Err(E_UNEXPECTED), vec!["DragEnter"]));
    }
}
