//! Files dropped on FileR's windows by other programs, taken by a drop
//! target of FileR's own in place of winit's (#595). winit's loses the
//! modifier keys of the drop (the window not having the focus, the keys it
//! last saw are none), and hands the paths over only once `Drop` returned:
//! a source that removes what it dropped as the drop ends (7-Zip, its
//! temporary files) wins the race against the job that takes them.
//!
//! The rest is as winit had it: a drag with files (`CF_HDROP`) shows a copy
//! over the window whatever the keys, one without nothing; the effects the
//! source allowed go back from `Drop` as they came; the drag image is left
//! to the source (no `IDropTargetHelper`). The paths, the keys held as the
//! button was let go and where go to the window's frame (`DropInbox`),
//! which drops them as before (`App::handle_os_drop`): into the panel
//! there.
//!
//! 7-Zip extracts what is dragged out of an archive into a temporary folder
//! of its own as the target first asks for the paths (in `Drop`), and
//! removes that folder as soon as `DoDragDrop` returns, a few milliseconds
//! after `Drop` did. Told so by its own format (`7-Zip::GetTransfer`, its
//! flag for temporary files), the items are moved, still in `Drop`, into a
//! folder of FileR's (`Held`) and dropped from there: a rename on the same
//! volume, whatever their size. One not to be renamed (another volume, held
//! open) is copied there instead, or left where it is if that fails too.
//! The folder goes once the job the items went into ends, or the drop came
//! to nothing; one FileR left behind (ended meanwhile) goes as the next
//! starts. Any other drop is asked one question more: whether the format
//! is there.

use std::cell::Cell;
use std::ffi::OsString;
use std::os::windows::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, POINTL, S_OK};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{IDropTarget, IDropTarget_Impl, ReleaseStgMedium, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_NONE};
use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_CONTROL, MK_SHIFT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

use crate::fsutil::verbatim;

/// The Alt key in the keys of a drop (`MK_ALT`).
const MK_ALT: u32 = 0x20;

/// 7-Zip's format telling a target about the drag (7-Zip 23 and later,
/// `CPP/7zip/UI/FileManager/PanelDrag.cpp`): a `CDataObject_GetTransfer`,
/// its id first, then its size; its flags after the 64 bytes all its
/// transfers begin with.
const SEVEN_ZIP_TRANSFER: &str = "7-Zip::GetTransfer";
const TRANSFER_ID: u32 = 3;
const TRANSFER_FLAGS_AT: usize = 64;
/// The paths are of files it extracted for the drag (`k_SourceFlags_TempFiles`).
const TEMP_FILES: u32 = 1 << 6;
/// The paths are of the folder they will be extracted into, not of them
/// (`k_SourceFlags_NamesAreParent`): only before the drop.
const NAMES_ARE_PARENT: u32 = 1 << 7;

/// How many times an item is renamed while something holds it a moment
/// (a virus scanner reading what was just extracted), and how long apart.
const RENAME_TRIES: u32 = 5;
const RENAME_WAIT: Duration = Duration::from_millis(10);

/// The names of the folders the items are held in (`Held`), in the
/// temporary folder: then the process's id, when it started and a number.
const HELD_PREFIX: &str = "FileR-drop-";

/// How many times a folder held is removed while something holds what is
/// in it, and how long apart.
const REMOVE_TRIES: u32 = 10;
const REMOVE_WAIT: Duration = Duration::from_millis(100);

/// OLE for the UI thread: the drop target, dragging out, the clipboard of
/// the shell's commands. winit did it, taking drops itself.
pub fn ole_init() {
    let r = unsafe { windows::Win32::System::Ole::OleInitialize(None) };
    debug_assert!(r.is_ok(), "OLE not initialized: {r:?}");
}

/// What was dropped on a window: the paths, the modifier keys held as the
/// button was let go and where (screen pixels), and the folder holding
/// them, if they are held (see `Held`).
pub struct OsDrop {
    pub paths: Vec<PathBuf>,
    pub mods: egui::Modifiers,
    pub at: Option<(i32, i32)>,
    pub held: Option<Held>,
}

/// The drops on an app's windows, by window, each taken by its frame.
#[derive(Clone, Default)]
pub struct DropInbox(Arc<Mutex<Vec<(isize, OsDrop)>>>);

impl DropInbox {
    fn put(&self, hwnd: isize, dropped: OsDrop) {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).push((hwnd, dropped));
    }

    /// The drops on window `hwnd`, taken.
    pub fn take(&self, hwnd: isize) -> Vec<OsDrop> {
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(h, _)| *h == hwnd);
        *all = rest;
        mine.into_iter().map(|(_, d)| d).collect()
    }

    /// The folders of the drops not taken yet.
    #[cfg(test)]
    pub fn held_dirs(&self) -> Vec<PathBuf> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(|(_, d)| d.held.as_ref().map(|h| h.dir.clone())).collect()
    }
}

/// Window `hwnd` takes drops from other programs, into `inbox`, its frame
/// (of `viewport`) drawn once one comes. Once its window is destroyed (by
/// winit, which revokes it), the target goes.
pub fn accept_drops(hwnd: isize, inbox: &DropInbox, ctx: &egui::Context, viewport: egui::ViewportId) {
    if hwnd == 0 {
        return;
    }
    let target: IDropTarget = DropTarget::new(hwnd, inbox, ctx, viewport).into();
    let r = unsafe { windows::Win32::System::Ole::RegisterDragDrop(HWND(hwnd as *mut _), &target) };
    debug_assert!(r.is_ok(), "drops not taken: {r:?}");
}

#[windows::core::implement(IDropTarget)]
struct DropTarget {
    hwnd: isize,
    inbox: DropInbox,
    ctx: egui::Context,
    viewport: egui::ViewportId,
    /// What the drag over the window shows.
    effect: Cell<DROPEFFECT>,
}

impl DropTarget {
    fn new(hwnd: isize, inbox: &DropInbox, ctx: &egui::Context, viewport: egui::ViewportId) -> Self {
        Self { hwnd, inbox: inbox.clone(), ctx: ctx.clone(), viewport, effect: Cell::new(DROPEFFECT_NONE) }
    }
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Option<&IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let files = data.is_some_and(|d| unsafe { has_files(d) });
        self.effect.set(if files { DROPEFFECT_COPY } else { DROPEFFECT_NONE });
        if !effect.is_null() {
            unsafe { *effect = self.effect.get() };
        }
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        if !effect.is_null() {
            unsafe { *effect = self.effect.get() };
        }
        Ok(())
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        Ok(())
    }

    fn Drop(&self, data: Option<&IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, _effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        if let Some(dropped) = data.and_then(|d| received(d, keys.0, *pt)) {
            self.inbox.put(self.hwnd, dropped);
            self.ctx.request_repaint_of(egui::ViewportId::ROOT);
            if self.viewport != egui::ViewportId::ROOT {
                self.ctx.request_repaint_of(self.viewport);
            }
        }
        Ok(())
    }
}

/// What `data`, dropped with `keys` at `pt`, drops: its files, held first
/// when they are 7-Zip's temporary ones. Those are not linked to (the
/// shortcuts would lead to what goes once dropped; 7-Zip allows a copy or
/// a move only): with the keys for a link, they go as with none.
fn received(data: &IDataObject, keys: u32, pt: POINTL) -> Option<OsDrop> {
    let paths = unsafe { hdrop_paths(data) }.filter(|p| !p.is_empty())?;
    let mut mods = mods_of(keys);
    let (paths, held) = if unsafe { from_7zip_temp(data) } { hold(paths) } else { (paths, None) };
    if held.is_some() && (mods.alt || (mods.ctrl && mods.shift)) {
        mods = egui::Modifiers::NONE;
    }
    Some(OsDrop { paths, mods, at: Some((pt.x, pt.y)), held })
}

/// The modifier keys of a drop's `keys` (`MK_*`).
fn mods_of(keys: u32) -> egui::Modifiers {
    let ctrl = keys & MK_CONTROL.0 != 0;
    egui::Modifiers { alt: keys & MK_ALT != 0, ctrl, shift: keys & MK_SHIFT.0 != 0, mac_cmd: false, command: ctrl }
}

fn hglobal(cf: u16) -> FORMATETC {
    FORMATETC { cfFormat: cf, ptd: std::ptr::null_mut(), dwAspect: DVASPECT_CONTENT.0, lindex: -1, tymed: TYMED_HGLOBAL.0 as u32 }
}

/// 7-Zip's format (registered once).
fn transfer_format() -> FORMATETC {
    static CF: OnceLock<u16> = OnceLock::new();
    hglobal(*CF.get_or_init(|| {
        let name = crate::win::wide(SEVEN_ZIP_TRANSFER);
        unsafe { windows::Win32::System::DataExchange::RegisterClipboardFormatW(PCWSTR(name.as_ptr())) as u16 }
    }))
}

/// `data` has files: it gives `CF_HDROP` (as winit asked, the paths not
/// read).
unsafe fn has_files(data: &IDataObject) -> bool {
    match data.GetData(&hglobal(CF_HDROP.0)) {
        Ok(mut medium) => {
            ReleaseStgMedium(&mut medium);
            true
        }
        Err(_) => false,
    }
}

/// The paths of `data`'s files (`CF_HDROP`), of any length, as they are
/// spelled there (`\\?\`, a share's, a name ending in a dot).
unsafe fn hdrop_paths(data: &IDataObject) -> Option<Vec<PathBuf>> {
    let mut medium = data.GetData(&hglobal(CF_HDROP.0)).ok()?;
    let h = HDROP(medium.u.hGlobal.0);
    let n = DragQueryFileW(h, u32::MAX, None);
    let mut paths = Vec::with_capacity(n as usize);
    for i in 0..n {
        let mut buf = vec![0u16; DragQueryFileW(h, i, None) as usize + 1];
        let len = DragQueryFileW(h, i, Some(&mut buf)) as usize;
        paths.push(PathBuf::from(OsString::from_wide(&buf[..len.min(buf.len())])));
    }
    ReleaseStgMedium(&mut medium);
    Some(paths)
}

/// `data` is 7-Zip's, of files it extracted for the drag, which it removes
/// once the drop ends. Asked whether it has 7-Zip's format first: that
/// alone is asked of any other.
unsafe fn from_7zip_temp(data: &IDataObject) -> bool {
    let format = transfer_format();
    if data.QueryGetData(&format) != S_OK {
        return false;
    }
    let Ok(mut medium) = data.GetData(&format) else { return false };
    let bytes = crate::win::Locked::new(medium.u.hGlobal).map(|l| l.bytes().to_vec());
    ReleaseStgMedium(&mut medium);
    bytes.is_some_and(|b| temp_files(&b))
}

/// 7-Zip's transfer `b` tells of the files it extracted for the drag.
fn temp_files(b: &[u8]) -> bool {
    let at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    let flags = at(TRANSFER_FLAGS_AT).filter(|_| at(0) == Some(TRANSFER_ID) && at(4).is_some_and(|size| size as usize >= TRANSFER_FLAGS_AT + 4));
    flags.is_some_and(|f| f & TEMP_FILES != 0 && f & NAMES_ARE_PARENT == 0)
}

/// `paths` moved into a folder of FileR's (copied, not to be moved), and
/// that folder; each one that could be neither left where it is. No
/// folder without one held. A path given twice (7-Zip names an item by
/// the folder it extracts to and its name: two of one name in the
/// archive) is held once.
fn hold(mut paths: Vec<PathBuf>) -> (Vec<PathBuf>, Option<Held>) {
    let Some(held) = Held::make() else { return (paths, None) };
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    let mut any = false;
    let paths = paths
        .into_iter()
        .map(|p| {
            let Some(name) = p.file_name() else { return p };
            let to = held.dir.join(name);
            if take_over(&p, &to) {
                any = true;
                to
            } else {
                p
            }
        })
        .collect();
    if any {
        (paths, Some(held))
    } else {
        held.remove_now();
        (paths, None)
    }
}

/// `from` moved to `to`: renamed, tried again a few times while something
/// holds it, or else copied whole. Not when something is at `to` already
/// (another item of that name held): it is left as it is.
fn take_over(from: &Path, to: &Path) -> bool {
    if std::fs::symlink_metadata(verbatim(to)).is_ok() {
        return false;
    }
    let mut tries = 0;
    loop {
        tries += 1;
        match crate::fsutil::rename_no_replace(from, to) {
            Ok(()) => return true,
            Err(e) if tries < RENAME_TRIES && busy(&e) => std::thread::sleep(RENAME_WAIT),
            Err(_) => break,
        }
    }
    if copy_whole(from, to).is_ok() {
        return true;
    }
    remove_whole(to);
    false
}

/// Something holds the item a moment (shared, locked, being scanned).
fn busy(e: &std::io::Error) -> bool {
    use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION};
    e.raw_os_error().is_some_and(|c| [ERROR_ACCESS_DENIED.0, ERROR_SHARING_VIOLATION.0, ERROR_LOCK_VIOLATION.0].contains(&(c as u32)))
}

/// `from` copied to `to`, a folder with all it holds. A link (or a
/// junction) is not followed, nor copied.
fn copy_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(verbatim(from))?;
    if md.file_type().is_symlink() {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    if !md.is_dir() {
        return std::fs::copy(verbatim(from), verbatim(to)).map(|_| ());
    }
    std::fs::create_dir(verbatim(to))?;
    for e in std::fs::read_dir(verbatim(from))? {
        let name = e?.file_name();
        copy_whole(&from.join(&name), &to.join(&name))?;
    }
    Ok(())
}

fn remove_whole(path: &Path) {
    match std::fs::symlink_metadata(verbatim(path)) {
        Ok(md) if md.is_dir() => {
            let _ = std::fs::remove_dir_all(verbatim(path));
        }
        Ok(_) => {
            let _ = std::fs::remove_file(verbatim(path));
        }
        Err(_) => {}
    }
}

/// A folder of FileR's, in the temporary folder, holding the items of a
/// drop: removed with all it holds once let go (on a thread of its own),
/// or at once (`remove_now`).
pub struct Held {
    dir: PathBuf,
}

impl Held {
    fn make() -> Option<Self> {
        Self::make_in(&std::env::temp_dir())
    }

    fn make_in(root: &Path) -> Option<Self> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let started = this_process_started()?;
        for _ in 0..3 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let dir = root.join(format!("{HELD_PREFIX}{}-{started}-{n}", std::process::id()));
            match std::fs::create_dir(&dir) {
                Ok(()) => return Some(Self { dir }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
        None
    }

    /// Removed now, on this thread: a job's, as it ends (FileR waiting for
    /// its jobs to close would not wait for a thread of its own).
    pub fn remove_now(mut self) {
        remove_held(&std::mem::take(&mut self.dir));
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dir
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let dir = std::mem::take(&mut self.dir);
        if !dir.as_os_str().is_empty() {
            std::thread::spawn(move || remove_held(&dir));
        }
    }
}

fn remove_held(dir: &Path) {
    for _ in 0..REMOVE_TRIES {
        match std::fs::remove_dir_all(verbatim(dir)) {
            Ok(()) => return,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return,
            Err(_) => std::thread::sleep(REMOVE_WAIT),
        }
    }
}

/// When this process started (see `unfinished::running`).
fn this_process_started() -> Option<u64> {
    static STARTED: OnceLock<Option<u64>> = OnceLock::new();
    *STARTED.get_or_init(|| crate::ops::unfinished::started(unsafe { windows_sys::Win32::System::Threading::GetCurrentProcess() }))
}

/// The folders a FileR no longer running left holding items (ended in the
/// middle of a job, see `Held`), removed on a thread of their own.
pub fn remove_held_leftovers() {
    std::thread::spawn(|| removed_leftovers_in(&std::env::temp_dir(), crate::ops::unfinished::running));
}

/// The folders of `root` left by processes not `running`, removed: how
/// many.
fn removed_leftovers_in(root: &Path, running: impl Fn(u32, u64) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else { return 0 };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(HELD_PREFIX)) else { continue };
        let mut parts = rest.splitn(3, '-');
        let (Some(Ok(pid)), Some(Ok(started))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u64>)) else { continue };
        if !running(pid, started) && e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_held(&e.path());
            removed += 1;
        }
    }
    removed
}

/// A drop target for tests: of window 0, into `inbox`.
#[cfg(test)]
pub fn test_target(inbox: &DropInbox, ctx: &egui::Context) -> IDropTarget {
    DropTarget::new(0, inbox, ctx, egui::ViewportId::ROOT).into()
}

/// Drops `data` on `target` as `DoDragDrop` does (entered, dragged over,
/// dropped with `keys` at `pt`), the source allowing `allowed`: the
/// effect shown over it, and the one `Drop` gave back.
#[cfg(test)]
pub fn test_drop(target: &IDropTarget, data: &IDataObject, keys: u32, pt: (i32, i32), allowed: u32) -> (u32, u32) {
    use windows::Win32::System::SystemServices::MK_LBUTTON;
    let pt = POINTL { x: pt.0, y: pt.1 };
    let held = MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0);
    unsafe {
        let mut shown = DROPEFFECT(allowed);
        target.DragEnter(data, held, pt, &mut shown).unwrap();
        let mut over = DROPEFFECT(allowed);
        target.DragOver(held, pt, &mut over).unwrap();
        assert_eq!(over, shown, "the same over the window");
        let mut done = DROPEFFECT(allowed);
        target.Drop(data, MODIFIERKEYS_FLAGS(keys), pt, &mut done).unwrap();
        (shown.0, done.0)
    }
}

/// A drop source's data object for tests: its files (`CF_HDROP`), and
/// 7-Zip's transfer with `flags`, as 7-Zip has it; what it is asked noted.
#[cfg(test)]
pub mod fake {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use windows::Win32::Foundation::{BOOL, DV_E_FORMATETC, E_NOTIMPL};
    use windows::Win32::System::Com::{IAdviseSink, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, STGMEDIUM, STGMEDIUM_0};

    /// 7-Zip's flags for its temporary files: also waiting for the end
    /// (`WaitFinish`), extracted (`NeedExtractOpToFs`), the left button.
    pub const SEVEN_ZIP_TEMP: u32 = TEMP_FILES | (1 << 4) | (1 << 10) | (1 << 14);
    /// 7-Zip's flags for files of a folder (not an archive's).
    pub const SEVEN_ZIP_FILES: u32 = (1 << 3) | (1 << 14);

    #[windows::core::implement(IDataObject)]
    pub struct Data {
        pub paths: Vec<PathBuf>,
        pub transfer: Option<u32>,
        pub asked: Rc<RefCell<Vec<String>>>,
    }

    impl Data {
        /// The data of `paths`, with 7-Zip's transfer of `flags` if any,
        /// and what it is asked.
        pub fn of(paths: Vec<PathBuf>, transfer: Option<u32>) -> (IDataObject, Rc<RefCell<Vec<String>>>) {
            let asked = Rc::new(RefCell::new(Vec::new()));
            (Data { paths, transfer, asked: asked.clone() }.into(), asked)
        }
    }

    fn named(cf: u16) -> String {
        if cf == CF_HDROP.0 {
            "CF_HDROP".into()
        } else if cf == transfer_format().cfFormat {
            SEVEN_ZIP_TRANSFER.into()
        } else {
            format!("{cf}")
        }
    }

    fn hdrop(paths: &[PathBuf]) -> Vec<u8> {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::UI::Shell::DROPFILES;
        let header = std::mem::size_of::<DROPFILES>();
        let mut list: Vec<u16> = Vec::new();
        for p in paths {
            list.extend(p.as_os_str().encode_wide());
            list.push(0);
        }
        list.push(0);
        let mut bytes = vec![0u8; header];
        let df = DROPFILES { pFiles: header as u32, fWide: true.into(), ..Default::default() };
        unsafe { std::ptr::write_unaligned(bytes.as_mut_ptr() as *mut DROPFILES, df) };
        bytes.extend(list.iter().flat_map(|c| c.to_le_bytes()));
        bytes
    }

    fn transfer(flags: u32) -> Vec<u8> {
        let mut b = vec![0u8; 112];
        b[0..4].copy_from_slice(&TRANSFER_ID.to_le_bytes());
        b[4..8].copy_from_slice(&112u32.to_le_bytes());
        b[8..16].copy_from_slice(&1u64.to_le_bytes());
        b[TRANSFER_FLAGS_AT..TRANSFER_FLAGS_AT + 4].copy_from_slice(&flags.to_le_bytes());
        b
    }

    impl Data_Impl {
        fn bytes(&self, cf: u16) -> Option<Vec<u8>> {
            if cf == CF_HDROP.0 {
                Some(hdrop(&self.paths))
            } else if cf == transfer_format().cfFormat {
                self.transfer.map(transfer)
            } else {
                None
            }
        }
    }

    impl IDataObject_Impl for Data_Impl {
        fn GetData(&self, format: *const FORMATETC) -> windows::core::Result<STGMEDIUM> {
            let cf = unsafe { (*format).cfFormat };
            self.asked.borrow_mut().push(format!("GetData {}", named(cf)));
            let bytes = self.bytes(cf).ok_or(windows::core::Error::from(DV_E_FORMATETC))?;
            let h = crate::win::global_from_bytes(&bytes).ok_or(windows::core::Error::from(E_NOTIMPL))?;
            Ok(STGMEDIUM { tymed: TYMED_HGLOBAL.0 as u32, u: STGMEDIUM_0 { hGlobal: crate::win::hand_over(h) }, pUnkForRelease: std::mem::ManuallyDrop::new(None) })
        }
        fn GetDataHere(&self, _: *const FORMATETC, _: *mut STGMEDIUM) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn QueryGetData(&self, format: *const FORMATETC) -> windows::core::HRESULT {
            let cf = unsafe { (*format).cfFormat };
            self.asked.borrow_mut().push(format!("QueryGetData {}", named(cf)));
            if self.bytes(cf).is_some() {
                S_OK
            } else {
                DV_E_FORMATETC
            }
        }
        fn GetCanonicalFormatEtc(&self, _: *const FORMATETC, _: *mut FORMATETC) -> windows::core::HRESULT {
            E_NOTIMPL
        }
        fn SetData(&self, _: *const FORMATETC, _: *const STGMEDIUM, _: BOOL) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn EnumFormatEtc(&self, _: u32) -> windows::core::Result<IEnumFORMATETC> {
            Err(E_NOTIMPL.into())
        }
        fn DAdvise(&self, _: *const FORMATETC, _: u32, _: Option<&IAdviseSink>) -> windows::core::Result<u32> {
            Err(E_NOTIMPL.into())
        }
        fn DUnadvise(&self, _: u32) -> windows::core::Result<()> {
            Err(E_NOTIMPL.into())
        }
        fn EnumDAdvise(&self) -> windows::core::Result<IEnumSTATDATA> {
            Err(E_NOTIMPL.into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::fake::{Data, SEVEN_ZIP_FILES, SEVEN_ZIP_TEMP};
    use super::*;
    use windows::Win32::System::Ole::{DROPEFFECT_LINK, DROPEFFECT_MOVE};

    /// A folder of a test, removed (whatever its names) when dropped.
    struct Dir(PathBuf);

    impl Dir {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let dir = std::env::temp_dir().join(format!("filer_{name}_{}_{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
            let _ = std::fs::remove_dir_all(verbatim(&dir));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(verbatim(&self.0));
        }
    }

    /// What 7-Zip extracts for a drag of three items out of an archive (in
    /// `%TEMP%\7zE...`): a file, a folder with folders in it, and a folder
    /// whose name ends in a dot (#592).
    fn extracted(temp: &Path) -> Vec<PathBuf> {
        let write = |p: PathBuf, b: &[u8]| {
            std::fs::create_dir_all(verbatim(p.parent().unwrap())).unwrap();
            std::fs::write(verbatim(&p), b).unwrap();
        };
        write(temp.join("small.txt"), b"small");
        write(temp.join("dir1").join("a.txt"), b"a");
        write(temp.join("dir1").join("sub").join("deep").join("b.bin"), &[7u8; 70_000]);
        write(temp.join("x.").join("in.txt"), b"x.");
        vec![temp.join("small.txt"), temp.join("dir1"), temp.join("x.")]
    }

    fn read(p: &Path) -> Vec<u8> {
        std::fs::read(verbatim(p)).unwrap()
    }

    /// Dropped from 7-Zip out of an archive, the items are moved into a
    /// folder of FileR's before `Drop` returns: 7-Zip removing its folder
    /// at once then (as `DoDragDrop` returns) takes nothing away. The keys
    /// for a link drop them as none (#595).
    #[test]
    fn what_7zip_extracts_for_a_drop_is_held_before_drop_returns() {
        crate::shell::com_init();
        let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        for (keys, mods) in [(0, egui::Modifiers::NONE), (MK_CONTROL.0, ctrl), (MK_ALT, egui::Modifiers::NONE), (MK_CONTROL.0 | MK_SHIFT.0, egui::Modifiers::NONE)] {
            let temp = Dir::new("7zE");
            let paths = extracted(&temp.0);
            let (data, asked) = Data::of(paths.clone(), Some(SEVEN_ZIP_TEMP));
            let inbox = DropInbox::default();
            let target = test_target(&inbox, &egui::Context::default());
            let (shown, done) = test_drop(&target, &data, keys, (10, 20), (DROPEFFECT_COPY | DROPEFFECT_MOVE).0);
            // 7-Zip removes its folder as the drop ends.
            std::fs::remove_dir_all(verbatim(&temp.0)).unwrap();
            assert_eq!((shown, done), (DROPEFFECT_COPY.0, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0), "{keys:#x}: shown and given back as before");
            assert!(asked.borrow().iter().any(|a| a == "GetData 7-Zip::GetTransfer"), "{keys:#x}");
            let mut dropped = inbox.take(0);
            assert_eq!(dropped.len(), 1, "{keys:#x}");
            let d = dropped.remove(0);
            let gone: Vec<&PathBuf> = d.paths.iter().filter(|p| std::fs::symlink_metadata(verbatim(p)).is_err()).collect();
            assert!(gone.is_empty(), "{keys:#x}: gone once 7-Zip removed its folder: {gone:?}");
            assert_eq!(read(&d.paths[0]), b"small");
            assert_eq!(read(&d.paths[1].join("a.txt")), b"a");
            assert_eq!(read(&d.paths[1].join("sub").join("deep").join("b.bin")), vec![7u8; 70_000]);
            assert_eq!(read(&d.paths[2].join("in.txt")), b"x.");
            assert_eq!((d.mods, d.at), (mods, Some((10, 20))), "{keys:#x}");
            let held = d.held.expect("held");
            assert_eq!(d.paths, paths.iter().map(|p| held.dir().join(p.file_name().unwrap())).collect::<Vec<_>>(), "{keys:#x}");
            let dir = held.dir().to_path_buf();
            held.remove_now();
            assert!(!dir.exists(), "{keys:#x}: the folder removed");
        }
    }

    /// The keys held as the button is let go are the drop's modifiers (the
    /// window does not have the focus: egui saw none), from Explorer as
    /// from any program (#595).
    #[test]
    fn the_keys_of_a_drop_are_its_modifiers() {
        crate::shell::com_init();
        let dir = Dir::new("drop_keys");
        std::fs::write(dir.0.join("a.txt"), "a").unwrap();
        let ctrl = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
        let cases = [
            (0, egui::Modifiers::NONE),
            (MK_CONTROL.0, ctrl),
            (MK_SHIFT.0, egui::Modifiers::SHIFT),
            (MK_ALT, egui::Modifiers::ALT),
            (MK_CONTROL.0 | MK_SHIFT.0, ctrl | egui::Modifiers::SHIFT),
        ];
        for (keys, mods) in cases {
            assert_eq!(mods_of(keys), mods, "{keys:#x}");
            let (data, _) = Data::of(vec![dir.0.join("a.txt")], None);
            let inbox = DropInbox::default();
            test_drop(&test_target(&inbox, &egui::Context::default()), &data, keys, (0, 0), (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0);
            let dropped = inbox.take(0);
            assert_eq!(dropped.iter().map(|d| d.mods).collect::<Vec<_>>(), vec![mods], "{keys:#x}");
        }
    }

    /// A drop of anything else is asked whether it has 7-Zip's format, and
    /// that alone: its paths are as it gives them, nothing moved. So is
    /// 7-Zip's of files of a folder (not of an archive). One without files
    /// shows nothing and drops nothing.
    #[test]
    fn any_other_drop_is_asked_only_whether_it_is_7zips() {
        crate::shell::com_init();
        let dir = Dir::new("drop_plain");
        std::fs::write(dir.0.join("a.txt"), "a").unwrap();
        let paths = vec![dir.0.join("a.txt"), PathBuf::from(r"\\server\share\b.txt"), PathBuf::from(format!(r"\\?\{}", dir.0.join("c.").display()))];
        for transfer in [None, Some(SEVEN_ZIP_FILES)] {
            let (data, asked) = Data::of(paths.clone(), transfer);
            let inbox = DropInbox::default();
            let (shown, done) = test_drop(&test_target(&inbox, &egui::Context::default()), &data, 0, (0, 0), 7);
            assert_eq!((shown, done), (DROPEFFECT_COPY.0, 7), "{transfer:?}");
            let dropped = inbox.take(0);
            assert_eq!(dropped.len(), 1);
            assert_eq!(dropped[0].paths, paths, "{transfer:?}");
            assert!(dropped[0].held.is_none(), "{transfer:?}");
            let mut want = vec!["GetData CF_HDROP", "GetData CF_HDROP", "QueryGetData 7-Zip::GetTransfer"];
            if transfer.is_some() {
                want.push("GetData 7-Zip::GetTransfer");
            }
            assert_eq!(*asked.borrow(), want, "{transfer:?}");
        }
        assert!(dir.0.join("a.txt").exists(), "nothing moved");
        let (data, _) = Data::of(Vec::new(), None);
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &egui::Context::default());
        let mut shown = DROPEFFECT(7);
        unsafe { target.DragEnter(&data, MODIFIERKEYS_FLAGS(1), POINTL::default(), &mut shown) }.unwrap();
        assert_eq!(shown, DROPEFFECT_COPY, "an empty list is still files, as winit had it");
        assert!(inbox.take(0).is_empty(), "nothing dropped");
    }

    /// An item held open (not to be renamed) is copied into the folder
    /// instead; one not to be read either is left where it is.
    #[test]
    fn an_item_not_to_be_renamed_is_copied() {
        use std::os::windows::fs::OpenOptionsExt;
        crate::shell::com_init();
        let temp = Dir::new("7zE_open");
        std::fs::create_dir_all(temp.0.join("dir")).unwrap();
        std::fs::write(temp.0.join("dir").join("open.txt"), "open").unwrap();
        std::fs::write(temp.0.join("locked.txt"), "locked").unwrap();
        // The folder open to be read only (not renamed, still read), the
        // file open to no one else.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(temp.0.join("dir")).unwrap();
        let locked = std::fs::OpenOptions::new().read(true).share_mode(0).open(temp.0.join("locked.txt")).unwrap();
        let (dir, locked_path) = (temp.0.join("dir"), temp.0.join("locked.txt"));
        let (paths, held) = hold(vec![dir.clone(), locked_path.clone()]);
        let held = held.expect("held");
        assert_eq!(paths, vec![held.dir().join("dir"), locked_path.clone()]);
        assert_eq!(read(&held.dir().join("dir").join("open.txt")), b"open", "copied");
        assert!(dir.join("open.txt").exists(), "the copy's source left");
        assert!(!held.dir().join("locked.txt").exists(), "nothing half copied left");
        drop((open, locked));
        let folder = held.dir().to_path_buf();
        drop(held);
        let start = std::time::Instant::now();
        while folder.exists() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!folder.exists(), "let go: removed on a thread of its own");
    }

    /// A path given twice (two items of one name in 7-Zip's archive) is
    /// held once, not removed by the second as it fails; one of a name
    /// held already is left where it is, not written over.
    #[test]
    fn a_path_given_twice_is_held_once() {
        crate::shell::com_init();
        let temp = Dir::new("7zE_twice");
        std::fs::create_dir_all(temp.0.join("one")).unwrap();
        std::fs::create_dir_all(temp.0.join("two")).unwrap();
        std::fs::write(temp.0.join("one").join("a.txt"), "one").unwrap();
        std::fs::write(temp.0.join("two").join("a.txt"), "two").unwrap();
        let (one, two) = (temp.0.join("one").join("a.txt"), temp.0.join("two").join("a.txt"));
        let (paths, held) = hold(vec![one.clone(), one.clone(), two.clone()]);
        let held = held.expect("held");
        assert_eq!(paths, vec![held.dir().join("a.txt"), two.clone()]);
        assert_eq!(read(&held.dir().join("a.txt")), b"one", "held, not written over");
        assert_eq!(read(&two), b"two", "left where it is");
        held.remove_now();
    }

    /// The folders left by a FileR no longer running are removed as the
    /// next starts; those of one running, and what is not FileR's, stay.
    #[test]
    fn the_folders_of_a_filer_ended_are_removed() {
        let root = Dir::new("held_leftovers");
        let made = |name: &str| {
            let d = root.0.join(name);
            std::fs::create_dir_all(d.join("dir1")).unwrap();
            std::fs::write(d.join("dir1").join("a.txt"), "a").unwrap();
            d
        };
        let (ended, running, other, not_a_pid) = (made("FileR-drop-11-22-0"), made("FileR-drop-33-44-5"), made("7zE12345678"), made("FileR-drop-x-44-5"));
        let removed = removed_leftovers_in(&root.0, |pid, started| (pid, started) == (33, 44));
        assert_eq!(removed, 1);
        assert!(!ended.exists() && running.exists() && other.exists() && not_a_pid.exists());
        // Its own name holds this process's.
        let held = Held::make_in(&root.0).unwrap();
        let name = held.dir().file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(&format!("{HELD_PREFIX}{}-{}-", std::process::id(), this_process_started().unwrap())), "{name}");
        removed_leftovers_in(&root.0, crate::ops::unfinished::running);
        assert!(held.dir().exists(), "this process runs");
        held.remove_now();
    }

    #[test]
    fn only_7zips_transfer_of_temporary_files_is_held() {
        let mut b = vec![0u8; 112];
        b[0..4].copy_from_slice(&3u32.to_le_bytes());
        b[4..8].copy_from_slice(&112u32.to_le_bytes());
        let with = |b: &[u8], flags: u32| {
            let mut b = b.to_vec();
            b[64..68].copy_from_slice(&flags.to_le_bytes());
            b
        };
        assert!(temp_files(&with(&b, SEVEN_ZIP_TEMP)));
        assert!(!temp_files(&with(&b, SEVEN_ZIP_FILES)), "files of a folder");
        assert!(!temp_files(&with(&b, SEVEN_ZIP_TEMP | NAMES_ARE_PARENT)), "the folder they go into");
        let mut other = with(&b, SEVEN_ZIP_TEMP);
        other[0..4].copy_from_slice(&2u32.to_le_bytes());
        assert!(!temp_files(&other), "another transfer");
        assert!(!temp_files(&with(&b, SEVEN_ZIP_TEMP)[..66]), "too short");
    }
}
