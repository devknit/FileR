//! Files dropped on FileR's windows by other programs, taken by a drop
//! target of FileR's own in place of winit's (#595). winit's loses the
//! modifier keys of the drop (the window not having the focus, the keys it
//! last saw are none), and hands the paths over only once `Drop` returned:
//! a source that removes what it dropped as the drop ends (7-Zip, its
//! temporary files) wins the race against the job that takes them.
//!
//! A drag with files (`CF_HDROP`) shows over the window what dropping it
//! there does, as a drag in FileR shows it (`tab::drop_op`): into the
//! folder of the panel under the pointer, as the window's last frame drew
//! it (`DropPlaces`), with the keys held; the volumes as found out so far,
//! nothing asked meanwhile (#599). Over a folder's item in a listing, into
//! that folder, the item tinted; over one of the items dragged, or one
//! being worked on, nothing (#604): as a drag in FileR has it
//! (`ui_panel::interact::item_drop`), the items as the frames drawn while
//! the drag is over the window drew them. Where that is not known (no
//! frame drawn yet), and for what the source does not allow, it shows a
//! copy, as winit did, and a move or a link not allowed drops as a copy
//! (`Allowed`, #602); one without files, nothing. Each frame, the window
//! is made to take no files the File Manager's way, as winit makes it take
//! them (`refuse_dropped_files`): OLE would show a copy for what the target
//! shows as nothing. The rest is as winit had it: the effects the source
//! allowed go back from `Drop` as they came; the drag image is left to the
//! source (no `IDropTargetHelper`). The paths, the keys held as the button
//! was let go and where go to the window's frame (`DropInbox`), which drops
//! them as before (`App::handle_os_drop`): into the panel there, or the
//! folder of the item there.
//!
//! 7-Zip extracts what is dragged out of an archive into a temporary folder
//! of its own as the target first asks for the paths (in `Drop`), and
//! removes that folder as soon as `DoDragDrop` returns, a few milliseconds
//! after `Drop` did. Told so by its own format (`7-Zip::GetTransfer`, its
//! flag for temporary files), the items are moved, still in `Drop`, into a
//! folder of FileR's (`Held`) and dropped from there: a rename, whatever
//! their size. On another volume than the temporary folder, they go into a
//! folder of FileR's beside 7-Zip's instead, on theirs. One not to be
//! renamed (held open: a virus scanner reading what was just extracted) is
//! linked there, a folder taken apart: its folders renamed there whole but
//! those on the way to what is held open, made, their files linked (#599,
//! #602): nothing waited for nor copied. Only what cannot be linked (a file
//! system without links) is copied, or left where it is if that fails too;
//! what was renamed stays, what was left of a folder is told as the job it
//! drops into ends (`Held::missed`). The folders go once the job the items
//! went into ends, or the drop came to nothing; those a FileR left behind
//! (ended meanwhile) go as the next starts. Any other drop is asked one
//! question more: whether the format is there; its drag is asked it only
//! for the keys of a link, or over the folder its items are in (7-Zip's are
//! not linked to, nor in that folder as they drop).

use std::cell::{OnceCell, RefCell};
use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_NOT_SAME_DEVICE, HWND, POINTL, S_OK};
use windows::Win32::System::Com::{IDataObject, DVASPECT_CONTENT, FORMATETC, TYMED_HGLOBAL};
use windows::Win32::System::Ole::{IDropTarget, IDropTarget_Impl, ReleaseStgMedium, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK, DROPEFFECT_MOVE, DROPEFFECT_NONE};
use windows::Win32::System::SystemServices::{MODIFIERKEYS_FLAGS, MK_CONTROL, MK_SHIFT};
use windows::Win32::UI::Shell::{DragQueryFileW, HDROP};

use crate::fsutil::verbatim;
use crate::tab::DropOp;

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

/// The names of the folders the items are held in (`Held`), in the
/// temporary folder: then the process's id, when it started and a number.
const HELD_PREFIX: &str = "FileR-drop-";

/// The extension of the file beside a folder holding items (in the
/// temporary folder) that names the folders of the same drop elsewhere
/// (beside 7-Zip's, on another volume).
const ELSEWHERE: &str = "elsewhere";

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
/// button was let go and where (screen pixels), the folders holding them,
/// if they are held (see `Held`), the folder of the item they were dropped
/// on, if a folder's (else the panel's, see `DropOn`), and what the source
/// allows of them (all, held).
pub struct OsDrop {
    pub paths: Vec<PathBuf>,
    pub mods: egui::Modifiers,
    pub at: (i32, i32),
    pub held: Option<Held>,
    pub into: Option<PathBuf>,
    pub allowed: Allowed,
}

/// The effects a drop's source allows (`DROPEFFECT_*`), told as its drag
/// comes in, over the window and as it drops: a move or a link it does not
/// allow is a copy, shown so (`effect_of`) and done so (`App::os_dropped`).
/// Before, shown so and done as the keys had it (#602).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Allowed(u32);

impl Allowed {
    /// Anything: a drag in FileR, or the items held (FileR's own).
    pub const ALL: Self = Self(DROPEFFECT_COPY.0 | DROPEFFECT_MOVE.0 | DROPEFFECT_LINK.0);

    /// `op` as the source allows it: a move or a link it does not, a copy;
    /// a copy as it is, allowed or not (as winit showed it).
    pub fn op(self, op: DropOp) -> DropOp {
        let effect = match op {
            DropOp::Move => DROPEFFECT_MOVE,
            DropOp::Link => DROPEFFECT_LINK,
            DropOp::Copy | DropOp::Nothing => return op,
        };
        if self.0 & effect.0 != 0 {
            op
        } else {
            DropOp::Copy
        }
    }
}

/// Where a drop on a window goes, as its last frame drew it (see
/// `App::os_dropped`): into the folder of the item under the pointer
/// (`items`), else of the panel under it, else of the active one. The
/// panels and the items in points, and the pixels of one.
#[derive(Clone, Default, PartialEq, Debug)]
pub struct DropPlaces {
    pub ppp: f32,
    pub panels: Vec<(egui::Rect, PathBuf)>,
    pub active: PathBuf,
    pub items: Vec<DropItem>,
}

/// An item of a listing that takes a drop otherwise than its panel, as a
/// drag in FileR has it (`ui_panel::interact::item_drop`): a folder's,
/// into it; one being worked on (`busy`), nothing. Where it takes the
/// pointer (clipped to its listing), as drawn by a frame while a drag from
/// another program was over the window (see `OsDragFrame`): none else.
#[derive(Clone, PartialEq, Debug)]
pub struct DropItem {
    pub rect: egui::Rect,
    pub path: PathBuf,
    pub busy: bool,
}

/// What a drop at a point of a window goes into (see `DropPlaces::on`).
#[derive(Clone, PartialEq, Debug)]
enum DropOn {
    /// The folder of the panel there (the active one's elsewhere).
    Panel(PathBuf),
    /// The folder of the item there, and its middle (points of the
    /// window).
    Item(PathBuf, egui::Pos2),
    /// Nothing: the item there is one of those dragged, or being worked on.
    Nothing,
}

impl DropPlaces {
    /// Where a drop at `at` (pixels of the window) of `dragged` goes.
    fn on(&self, at: (i32, i32), dragged: &[PathBuf]) -> DropOn {
        let ppp = if self.ppp > 0.0 { self.ppp } else { 1.0 };
        let pos = egui::pos2(at.0 as f32 / ppp, at.1 as f32 / ppp);
        match self.items.iter().find(|i| i.rect.contains(pos)) {
            Some(i) if i.busy || dragged.contains(&i.path) => DropOn::Nothing,
            Some(i) => DropOn::Item(i.path.clone(), i.rect.center()),
            None => DropOn::Panel(self.panels.iter().find(|(r, _)| r.contains(pos)).map_or(&self.active, |(_, p)| p).clone()),
        }
    }
}

/// A drag from another program over a window, as its drop target last saw
/// it: the folder's item it goes into, if any, by its path and its middle
/// as drawn (points of the window): the same while the pointer moves over
/// it, the window not drawn again for each move. Its frames tint that item
/// (see `OsDragFrame`).
#[derive(Clone, Default, PartialEq, Debug)]
pub struct OsDrag {
    pub into: Option<(egui::Pos2, PathBuf)>,
}

/// What a frame drawn while a drag from another program is over its window
/// gathers (see `DropInbox::dragged_over`): the items that take a drop
/// otherwise than their panel (`DropItem`), as drawn, the one the drag goes
/// into to tint.
#[derive(Default)]
pub struct OsDragFrame {
    pub into: Option<(egui::Pos2, PathBuf)>,
    pub items: Vec<DropItem>,
}

impl OsDragFrame {
    /// Item `path` (a folder's, if `is_dir`; being worked on, if `busy`),
    /// taking the pointer at `rect` (clipped to its listing), as drawn:
    /// noted if it takes a drop otherwise than its panel. Whether the drag
    /// goes into it.
    pub fn note(&mut self, rect: egui::Rect, path: &Path, is_dir: bool, busy: bool) -> bool {
        if (is_dir || busy) && rect.is_positive() {
            self.items.push(DropItem { rect, path: path.to_path_buf(), busy });
        }
        self.goes_into(rect, path)
    }

    /// Whether the drag goes into item `path`, taking the pointer at `rect`
    /// (the same folder may be listed in two panels).
    pub fn goes_into(&self, rect: egui::Rect, path: &Path) -> bool {
        self.into.as_ref().is_some_and(|(at, p)| p == path && rect.contains(*at))
    }
}

/// The drops on an app's windows, by window, each taken by its frame;
/// where a drop goes on each (`DropPlaces`); and the drags from other
/// programs over them (`OsDrag`).
#[derive(Clone, Default)]
pub struct DropInbox(Arc<Inbox>);

#[derive(Default)]
struct Inbox {
    drops: Mutex<Vec<(isize, OsDrop)>>,
    places: Mutex<Vec<(isize, DropPlaces)>>,
    over: Mutex<Vec<(isize, OsDrag)>>,
}

impl DropInbox {
    fn put(&self, hwnd: isize, dropped: OsDrop) {
        self.0.drops.lock().unwrap_or_else(PoisonError::into_inner).push((hwnd, dropped));
    }

    /// The drops on window `hwnd`, taken.
    pub fn take(&self, hwnd: isize) -> Vec<OsDrop> {
        let mut all = self.0.drops.lock().unwrap_or_else(PoisonError::into_inner);
        let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *all).into_iter().partition(|(h, _)| *h == hwnd);
        *all = rest;
        mine.into_iter().map(|(_, d)| d).collect()
    }

    /// Where a drop on window `hwnd` goes, as its frame drew it: `panels`
    /// (each where it is, in points, and the folder it shows), `active`'s
    /// folder elsewhere, `ppp` pixels a point, and the `items` that take a
    /// drop otherwise (none unless a drag from another program is over the
    /// window). Kept as it is when the same (each frame draws it): nothing
    /// made anew. The window takes no files the File Manager's way
    /// (`refuse_dropped_files`).
    pub fn set_places<'a>(&self, hwnd: isize, ppp: f32, panels: impl Iterator<Item = (egui::Rect, &'a Path)> + Clone, active: &Path, items: Vec<DropItem>) {
        refuse_dropped_files(hwnd);
        let mut all = self.0.places.lock().unwrap_or_else(PoisonError::into_inner);
        let same = |p: &DropPlaces| {
            let mut now = panels.clone();
            p.ppp == ppp && p.active == active && p.panels.iter().all(|(r, d)| now.next().is_some_and(|(nr, nd)| *r == nr && d == nd)) && now.next().is_none()
        };
        let places = |items| DropPlaces { ppp, panels: panels.clone().map(|(r, d)| (r, d.to_path_buf())).collect(), active: active.to_path_buf(), items };
        match all.iter_mut().find(|(h, _)| *h == hwnd) {
            Some((_, p)) if same(p) => {
                if p.items != items {
                    p.items = items;
                }
            }
            Some((_, p)) => *p = places(items),
            None => all.push((hwnd, places(items))),
        }
    }

    /// Window `hwnd` is gone: its drops not taken are let go (their
    /// folders held go), where a drop on it goes is forgotten.
    pub fn forget(&self, hwnd: isize) {
        drop(self.take(hwnd));
        self.0.places.lock().unwrap_or_else(PoisonError::into_inner).retain(|(h, _)| *h != hwnd);
        self.0.over.lock().unwrap_or_else(PoisonError::into_inner).retain(|(h, _)| *h != hwnd);
    }

    /// Where a drop of `dragged` on window `hwnd` at `pt` (screen pixels)
    /// goes, if a frame of it told: nothing is asked of the file system.
    fn on(&self, hwnd: isize, pt: POINTL, dragged: &[PathBuf]) -> Option<DropOn> {
        let all = self.0.places.lock().unwrap_or_else(PoisonError::into_inner);
        let places = all.iter().find(|(h, _)| *h == hwnd).map(|(_, p)| p)?;
        Some(places.on(crate::platform::screen_to_client(hwnd, pt.x, pt.y), dragged))
    }

    /// The drag from another program over window `hwnd`, if one is: for
    /// its frame to gather the items it may go into (see `OsDragFrame`).
    pub fn dragged_over(&self, hwnd: isize) -> Option<OsDrag> {
        let all = self.0.over.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|(h, _)| *h == hwnd).map(|(_, d)| d.clone())
    }

    /// The drag over window `hwnd` (`None`: none, the items gathered for
    /// it forgotten): whether that changed.
    fn set_over(&self, hwnd: isize, drag: Option<OsDrag>) -> bool {
        let mut all = self.0.over.lock().unwrap_or_else(PoisonError::into_inner);
        let at = all.iter().position(|(h, _)| *h == hwnd);
        match (at, drag) {
            (Some(i), Some(d)) if all[i].1 == d => false,
            (Some(i), Some(d)) => {
                all[i].1 = d;
                true
            }
            (None, Some(d)) => {
                all.push((hwnd, d));
                true
            }
            (Some(i), None) => {
                all.remove(i);
                drop(all);
                let mut places = self.0.places.lock().unwrap_or_else(PoisonError::into_inner);
                if let Some((_, p)) = places.iter_mut().find(|(h, _)| *h == hwnd) {
                    p.items.clear();
                }
                true
            }
            (None, None) => false,
        }
    }

    /// The items that take a drop on window `hwnd` otherwise than their
    /// panel, as its frames gathered them (see `set_places`).
    #[cfg(test)]
    pub fn items_of(&self, hwnd: isize) -> Vec<DropItem> {
        let all = self.0.places.lock().unwrap_or_else(PoisonError::into_inner);
        all.iter().find(|(h, _)| *h == hwnd).map(|(_, p)| p.items.clone()).unwrap_or_default()
    }

    /// The folders of the drops not taken yet.
    #[cfg(test)]
    pub fn held_dirs(&self) -> Vec<PathBuf> {
        self.0.drops.lock().unwrap_or_else(PoisonError::into_inner).iter().filter_map(|(_, d)| d.held.as_ref()).flat_map(|h| h.dirs.clone()).collect()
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

/// Window `hwnd` does not take files the File Manager's way
/// (`WM_DROPFILES`), which winit makes its windows take
/// (`WS_EX_ACCEPTFILES`, again each time it changes their styles: shown,
/// maximized), though nothing takes them. Else a drag the drop target
/// shows as doing nothing (into the folder its items are in, into This PC)
/// shows a copy, OLE handing it over that way instead (decided as the drag
/// comes in), and the drop does nothing (#599). Asked of the window alone,
/// nothing of the file system: each frame (see `DropInbox::set_places`).
fn refuse_dropped_files(hwnd: isize) {
    use windows_sys::Win32::UI::Shell::DragAcceptFiles;
    use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowLongPtrW, GWL_EXSTYLE, WS_EX_ACCEPTFILES};
    let h = hwnd as windows_sys::Win32::Foundation::HWND;
    if hwnd != 0 && unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_ACCEPTFILES != 0 {
        unsafe { DragAcceptFiles(h, 0) };
    }
}

#[windows::core::implement(IDropTarget)]
struct DropTarget {
    hwnd: isize,
    inbox: DropInbox,
    ctx: egui::Context,
    viewport: egui::ViewportId,
    /// The drag over the window, from its coming in until it leaves or
    /// drops.
    drag: RefCell<Option<Drag>>,
}

/// A drag over a window, as it came in.
struct Drag {
    data: IDataObject,
    /// The paths of its files (what an item is told to be dragged by);
    /// none without files.
    paths: Option<Vec<PathBuf>>,
    /// One item of each folder of those (what `tab::drop_op` asks about).
    items: Vec<PathBuf>,
    /// 7-Zip's flags for it (none: 0), asked once needed (see `shown`).
    seven_zip: OnceCell<u32>,
    /// Where it was last shown to go (see `show`): where it drops, the
    /// frames drawn since (the items gathered, the listing changed) not
    /// sending it elsewhere unseen.
    on: Option<DropOn>,
}

impl Drag {
    fn seven_zip(&self) -> u32 {
        *self.seven_zip.get_or_init(|| unsafe { flags_7zip(&self.data) }.unwrap_or(0))
    }
}

impl DropTarget {
    fn new(hwnd: isize, inbox: &DropInbox, ctx: &egui::Context, viewport: egui::ViewportId) -> Self {
        Self { hwnd, inbox: inbox.clone(), ctx: ctx.clone(), viewport, drag: RefCell::new(None) }
    }

    /// The window's frame drawn again (by the main window's, which draws
    /// the others).
    fn repaint(&self) {
        self.ctx.request_repaint_of(egui::ViewportId::ROOT);
        if self.viewport != egui::ViewportId::ROOT {
            self.ctx.request_repaint_of(self.viewport);
        }
    }

    /// Where the drag with files over the window goes at `pt` (see
    /// `DropInbox::on`), if a frame told.
    fn on(&self, pt: POINTL) -> Option<DropOn> {
        let drag = self.drag.borrow();
        let paths = drag.as_ref().and_then(|d| d.paths.as_ref())?;
        self.inbox.on(self.hwnd, pt, paths)
    }

    /// Shows over the window what the drag at `pt` does (see `shown`), and
    /// tells its frame which item it goes into, drawn again to tint it once
    /// that changes.
    fn show(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let on = self.on(*pt);
        if let Some(d) = self.drag.borrow_mut().as_mut() {
            d.on = on.clone();
        }
        let into = match &on {
            Some(DropOn::Item(p, middle)) => Some((*middle, p.clone())),
            _ => None,
        };
        let files = self.drag.borrow().as_ref().is_some_and(|d| d.paths.is_some());
        if files && self.inbox.set_over(self.hwnd, Some(OsDrag { into })) {
            self.repaint();
        }
        if !effect.is_null() {
            unsafe { *effect = self.shown(keys.0, on, *effect) };
        }
        Ok(())
    }

    /// The drag is no longer over the window: its frame drawn again, to
    /// tint no item.
    fn leave(&self) {
        self.drag.take();
        if self.inbox.set_over(self.hwnd, None) {
            self.repaint();
        }
    }

    /// What the drag shows over the window with `keys`, going `on` (see
    /// `on`), the source allowing `allowed`: what dropping it there does,
    /// as a drag in FileR shows it (`tab::drop_op`: the volumes as found
    /// out so far, on threads of their own, from their roots until then).
    /// 7-Zip's temporary files, held before they drop (see `received`), are
    /// never in the folder they drop into, nor linked to: what it is asked
    /// only for the keys of a link, or over the folder the items are in.
    fn shown(&self, keys: u32, on: Option<DropOn>, allowed: DROPEFFECT) -> DROPEFFECT {
        let drag = self.drag.borrow();
        let Some(drag) = drag.as_ref().filter(|d| d.paths.is_some()) else { return DROPEFFECT_NONE };
        let items = &drag.items;
        let dest = match on.filter(|_| !items.is_empty()) {
            None => return DROPEFFECT_COPY,
            Some(DropOn::Nothing) => return DROPEFFECT_NONE,
            Some(DropOn::Panel(dest) | DropOn::Item(dest, _)) => dest,
        };
        if crate::fsutil::is_this_pc(&dest) || crate::fsutil::unc_server(&dest).is_some() {
            return DROPEFFECT_NONE;
        }
        let mods = mods_of(keys);
        let mut op = crate::tab::drop_op(&self.ctx, items, &dest, mods);
        if matches!(op, DropOp::Link | DropOp::Nothing) {
            let flags = drag.seven_zip();
            if flags & TEMP_FILES != 0 {
                let mods = if op == DropOp::Link { egui::Modifiers::NONE } else { mods };
                let held: Vec<PathBuf> = if flags & NAMES_ARE_PARENT != 0 { items.iter().map(|p| p.join(HELD_PREFIX)).collect() } else { items.clone() };
                op = crate::tab::drop_op(&self.ctx, &held, &dest, mods);
            }
        }
        effect_of(op, allowed)
    }
}

/// The effect of `op`, if the source allows it; else a copy, as winit
/// showed, and as the drop does (see `Allowed::op`).
fn effect_of(op: DropOp, allowed: DROPEFFECT) -> DROPEFFECT {
    match Allowed(allowed.0).op(op) {
        DropOp::Copy => DROPEFFECT_COPY,
        DropOp::Move => DROPEFFECT_MOVE,
        DropOp::Link => DROPEFFECT_LINK,
        DropOp::Nothing => DROPEFFECT_NONE,
    }
}

/// One item of each folder of `paths`, in their order.
fn one_of_each_folder(paths: &[PathBuf]) -> Vec<PathBuf> {
    let mut folders = std::collections::HashSet::new();
    paths.iter().filter(|p| folders.insert(p.parent())).cloned().collect()
}

impl IDropTarget_Impl for DropTarget_Impl {
    fn DragEnter(&self, data: Option<&IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let drag = data.map(|d| {
            let paths = unsafe { hdrop_paths(d) };
            let items = paths.as_deref().map(one_of_each_folder).unwrap_or_default();
            Drag { data: d.clone(), paths, items, seven_zip: OnceCell::new(), on: None }
        });
        *self.drag.borrow_mut() = drag;
        self.show(keys, pt, effect)
    }

    fn DragOver(&self, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        self.show(keys, pt, effect)
    }

    fn DragLeave(&self) -> windows::core::Result<()> {
        self.leave();
        Ok(())
    }

    /// Dropped where the drag showed (see `show`), not where the frames
    /// drawn since would send it: over an item that takes nothing, nothing
    /// is read nor held.
    fn Drop(&self, data: Option<&IDataObject>, keys: MODIFIERKEYS_FLAGS, pt: &POINTL, effect: *mut DROPEFFECT) -> windows::core::Result<()> {
        let on = self.drag.borrow().as_ref().and_then(|d| d.on.clone());
        self.leave();
        let allowed = if effect.is_null() { Allowed::ALL } else { Allowed(unsafe { *effect }.0) };
        let dropped = match on {
            Some(DropOn::Nothing) => None,
            Some(DropOn::Item(into, _)) => data.and_then(|d| received(d, keys.0, *pt, Some(into), allowed)),
            _ => data.and_then(|d| received(d, keys.0, *pt, None, allowed)),
        };
        if !effect.is_null() {
            // FileR moves what it moves itself, once `Drop` returns (an
            // optimized move): a source told of a move would remove what
            // is still to be read. A copy, as winit gave back.
            unsafe { *effect = if dropped.is_some() { DROPEFFECT_COPY } else { DROPEFFECT_NONE } };
        }
        if let Some(dropped) = dropped {
            self.inbox.put(self.hwnd, dropped);
            self.repaint();
        }
        Ok(())
    }
}

/// What `data`, dropped with `keys` at `pt` (`into` the folder of the item
/// there, if a folder's), the source allowing `allowed`, drops: its files,
/// held first when they are 7-Zip's temporary ones. Those are not linked
/// to (the shortcuts would lead to what goes once dropped; 7-Zip allows a
/// copy or a move only): with the keys for a link, they go as with none,
/// held or not, as shown (by its flag for temporary files, as `shown`).
/// Before, only once held: those that could not be, shown moved, were
/// linked, or copied (#602). Held, they are FileR's own, moved out of its
/// folder as the keys and the volumes have it, whatever 7-Zip allows (were
/// it a copy alone): its own are not touched, a copy to it; copied, they
/// would only take longer (#602).
fn received(data: &IDataObject, keys: u32, pt: POINTL, into: Option<PathBuf>, allowed: Allowed) -> Option<OsDrop> {
    let paths = unsafe { hdrop_paths(data) }.filter(|p| !p.is_empty())?;
    let mut mods = mods_of(keys);
    let flags = unsafe { flags_7zip(data) }.unwrap_or(0);
    if flags & TEMP_FILES != 0 && (mods.alt || (mods.ctrl && mods.shift)) {
        mods = egui::Modifiers::NONE;
    }
    let (paths, held) = if temp_files_dropped(flags) { hold(paths) } else { (paths, None) };
    let allowed = if held.is_some() { Allowed::ALL } else { allowed };
    Some(OsDrop { paths, mods, at: (pt.x, pt.y), held, into, allowed })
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

/// The paths of `data`'s files (`CF_HDROP`), of any length, as they are
/// spelled there (`\\?\`, a share's, a name ending in a dot). Read as
/// winit read them as a drag came in.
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

/// 7-Zip's flags for `data`'s drag, if it is 7-Zip's. Asked whether it
/// has 7-Zip's format first: that alone is asked of any other.
unsafe fn flags_7zip(data: &IDataObject) -> Option<u32> {
    let format = transfer_format();
    if data.QueryGetData(&format) != S_OK {
        return None;
    }
    let mut medium = data.GetData(&format).ok()?;
    let bytes = crate::win::Locked::new(medium.u.hGlobal).map(|l| l.bytes().to_vec());
    ReleaseStgMedium(&mut medium);
    transfer_flags(&bytes?)
}

/// The flags of 7-Zip's transfer `b`.
fn transfer_flags(b: &[u8]) -> Option<u32> {
    let at = |i: usize| b.get(i..i + 4).map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]));
    at(TRANSFER_FLAGS_AT).filter(|_| at(0) == Some(TRANSFER_ID) && at(4).is_some_and(|size| size as usize >= TRANSFER_FLAGS_AT + 4))
}

/// 7-Zip's `flags` tell of the files it extracted for the drop, which it
/// removes once the drop ends.
fn temp_files_dropped(flags: u32) -> bool {
    flags & TEMP_FILES != 0 && flags & NAMES_ARE_PARENT == 0
}

/// `paths` moved into a folder of FileR's in the temporary folder (see
/// `take_over`), and the folders holding them; each one that could not be
/// held left where it is, and what could not of a folder taken apart noted
/// with them (`Held::missed`). No folder without one held. A path given
/// twice (7-Zip names an item by the folder it extracts to and its name:
/// two of one name in the archive) is held once.
fn hold(paths: Vec<PathBuf>) -> (Vec<PathBuf>, Option<Held>) {
    hold_in(paths, &std::env::temp_dir())
}

/// `hold`, the folder made in `root`. An item on another volume goes into
/// a folder beside 7-Zip's (the one it is in), on its volume: copied, only
/// if there is none.
fn hold_in(mut paths: Vec<PathBuf>, root: &Path) -> (Vec<PathBuf>, Option<Held>) {
    let Some(mut held) = Held::make_in(root) else { return (paths, None) };
    let mut seen = std::collections::HashSet::new();
    paths.retain(|p| seen.insert(p.clone()));
    let mut any = false;
    let mut missed = Vec::new();
    let paths = paths
        .into_iter()
        .map(|p| {
            let Some(name) = p.file_name().map(std::ffi::OsStr::to_os_string) else { return p };
            let mut to = held.dirs[0].join(&name);
            let start = missed.len();
            let taken = match take_over(&p, &to, &mut missed) {
                Taken::Over => true,
                Taken::Not => false,
                Taken::OtherVolume => match held.beside(&p).map(|dir| dir.join(&name)) {
                    Some(beside) => match take_over(&p, &beside, &mut missed) {
                        Taken::Over => {
                            to = beside;
                            true
                        }
                        Taken::Not => false,
                        Taken::OtherVolume => placed(&p, &to),
                    },
                    None => placed(&p, &to),
                },
            };
            if let Some(dir) = p.parent() {
                for m in &mut missed[start..] {
                    if let Ok(name) = m.strip_prefix(dir) {
                        *m = name.to_path_buf();
                    }
                }
            }
            any |= taken;
            if taken {
                to
            } else {
                p
            }
        })
        .collect();
    if any {
        held.missed = missed;
        (paths, Some(held))
    } else {
        held.remove_now();
        (paths, None)
    }
}

/// How an item was taken over (`take_over`).
#[derive(PartialEq, Debug)]
enum Taken {
    Over,
    /// Not, being on another volume.
    OtherVolume,
    Not,
}

/// `from` moved to `to`: renamed, whatever its size. Not to be renamed
/// (held open: a virus scanner reading what was just extracted, a file in
/// a folder), a folder is taken apart (see `taken_apart`), a file placed
/// there as it is (see `placed`), at once: what holds it is not waited
/// for. Not when something is at `to` already (another item of that name
/// held): it is left as it is. On another volume, nothing placed: a file
/// held open is refused before the volumes are compared, and placing it
/// would copy it. What of a folder taken apart could not be is added to
/// `missed`.
fn take_over(from: &Path, to: &Path, missed: &mut Vec<PathBuf>) -> Taken {
    if std::fs::symlink_metadata(verbatim(to)).is_ok() {
        return Taken::Not;
    }
    match crate::fsutil::rename_no_replace(from, to) {
        Ok(()) => Taken::Over,
        Err(e) if e.raw_os_error() == Some(ERROR_NOT_SAME_DEVICE.0 as i32) => Taken::OtherVolume,
        Err(_) if to.parent().is_some_and(|dir| crate::platform::volume_of(from) != crate::platform::volume_of(dir)) => Taken::OtherVolume,
        Err(_) if is_folder(from) => {
            if taken_apart(from, to, missed) {
                Taken::Over
            } else {
                Taken::Not
            }
        }
        Err(_) if placed(from, to) => Taken::Over,
        Err(_) => Taken::Not,
    }
}

/// Whether `path` is a folder (not a link to one, nor a junction).
fn is_folder(path: &Path) -> bool {
    std::fs::symlink_metadata(verbatim(path)).is_ok_and(|md| md.is_dir())
}

/// The folder `from`, not to be renamed whole (something in it held open),
/// moved to `to` on its volume piece by piece (see `moved_apart`), at
/// once, what could not be added to `missed`. Whether anything of it is
/// there, or nothing was to be: else nothing is left there (the folders
/// made alone, none moved in), nor added (the folder is left where it is,
/// not held).
fn taken_apart(from: &Path, to: &Path, missed: &mut Vec<PathBuf>) -> bool {
    if std::fs::create_dir(verbatim(to)).is_err() {
        return false;
    }
    let start = missed.len();
    if moved_apart(from, to, missed) || missed.len() == start {
        return true;
    }
    missed.truncate(start);
    remove_whole(to);
    false
}

/// The items of the folder `from` moved into the folder `to`, made: each
/// folder renamed there whole, or, not to be (what is held open is in it),
/// made there and moved so in turn; each file placed there (see
/// `file_placed`), left where it is. Only the folders on the way to what
/// is held open are gone through, not the files of the others: in a
/// folder of many, each linked one by one held the window in `Drop` a
/// while, a file a tenth of a millisecond (#602). What each is, is read
/// with the names: nothing asked of each file but its link. What cannot
/// be moved (a link, not followed nor placed; a name taken) is passed
/// over, added to `missed`, the rest moved still: what was renamed is
/// there alone, and stays (removed, it would be lost, 7-Zip removing the
/// rest). A folder not read whole is added too. Whether any was moved.
fn moved_apart(from: &Path, to: &Path, missed: &mut Vec<PathBuf>) -> bool {
    let Ok(entries) = std::fs::read_dir(verbatim(from)) else {
        missed.push(from.to_path_buf());
        return false;
    };
    // All of them first: the folder changes as they go.
    let (mut items, mut unread) = (Vec::new(), false);
    for e in entries {
        match e.and_then(|e| Ok((e.file_name(), e.file_type()?))) {
            Ok(item) => items.push(item),
            Err(_) => unread = true,
        }
    }
    if unread {
        missed.push(from.to_path_buf());
    }
    let mut any = false;
    for (name, kind) in items {
        let (from, to) = (from.join(&name), to.join(&name));
        if kind.is_dir() && crate::fsutil::rename_no_replace(&from, &to).is_ok() {
            any = true;
        } else if kind.is_dir() && std::fs::create_dir(verbatim(&to)).is_ok() {
            any |= moved_apart(&from, &to, missed);
        } else if kind.is_file() && file_placed(&from, &to) {
            any = true;
        } else {
            missed.push(from);
        }
    }
    any
}

/// The file `from` placed at `to`, left where it is: linked there (the same
/// file under another name, which 7-Zip removing its own leaves: nothing
/// copied, whatever its size, and linked whoever holds it open), or copied
/// where it cannot be (a file system without links). Not over what is
/// there already (a name taken: two that differ in case alone), nor any of
/// it left there if that fails.
fn file_placed(from: &Path, to: &Path) -> bool {
    match std::fs::hard_link(verbatim(from), verbatim(to)) {
        Ok(()) => true,
        Err(_) if std::fs::symlink_metadata(verbatim(to)).is_ok() => false,
        Err(_) if std::fs::copy(verbatim(from), verbatim(to)).is_ok() => true,
        Err(_) => {
            let _ = std::fs::remove_file(verbatim(to));
            false
        }
    }
}

/// `from` placed at `to` (see `place_whole`), or nothing of it left there.
fn placed(from: &Path, to: &Path) -> bool {
    if place_whole(from, to).is_ok() {
        return true;
    }
    remove_whole(to);
    false
}

/// `from` placed at `to`, left where it is: each file linked there (the
/// same file under another name, which 7-Zip removing its own leaves:
/// nothing copied, whatever its size, and linked whoever holds it open),
/// or copied where it cannot be (another volume, a file system without
/// links); each folder made. A link (or a junction) is not followed, nor
/// placed.
fn place_whole(from: &Path, to: &Path) -> std::io::Result<()> {
    let md = std::fs::symlink_metadata(verbatim(from))?;
    if md.file_type().is_symlink() {
        return Err(std::io::ErrorKind::Unsupported.into());
    }
    if !md.is_dir() {
        return match std::fs::hard_link(verbatim(from), verbatim(to)) {
            Err(e) if e.kind() != std::io::ErrorKind::AlreadyExists => std::fs::copy(verbatim(from), verbatim(to)).map(|_| ()),
            linked => linked,
        };
    }
    std::fs::create_dir(verbatim(to))?;
    for e in std::fs::read_dir(verbatim(from))? {
        let name = e?.file_name();
        place_whole(&from.join(&name), &to.join(&name))?;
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

/// The folders of FileR's holding the items of a drop: one in the
/// temporary folder, and one beside each folder of 7-Zip's on another
/// volume, named in the file beside the first (`ELSEWHERE`). Removed with
/// all they hold once let go (on a thread of their own), or at once
/// (`remove_now`). With them, what of the items they hold could not be
/// (`missed`).
pub struct Held {
    dirs: Vec<PathBuf>,
    missed: Vec<PathBuf>,
}

impl Held {
    fn make_in(root: &Path) -> Option<Self> {
        for _ in 0..3 {
            let dir = held_name_in(root)?;
            match std::fs::create_dir(verbatim(&dir)) {
                Ok(()) => return Some(Self { dirs: vec![dir], missed: Vec::new() }),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(_) => return None,
            }
        }
        None
    }

    /// The folder beside 7-Zip's (the one `item` is in), on its volume:
    /// made the first time, named first in the file beside the first
    /// folder, for the next FileR to remove should this one end meanwhile.
    fn beside(&mut self, item: &Path) -> Option<PathBuf> {
        let root = item.parent()?.parent()?;
        if let Some(dir) = self.dirs[1..].iter().find(|d| d.parent() == Some(root)) {
            return Some(dir.clone());
        }
        let dir = held_name_in(root)?;
        note_elsewhere(&self.dirs[0], &dir).ok()?;
        std::fs::create_dir(verbatim(&dir)).ok()?;
        self.dirs.push(dir.clone());
        Some(dir)
    }

    /// The folders, the one in the temporary folder first.
    pub fn dirs(&self) -> &[PathBuf] {
        &self.dirs
    }

    /// What was passed over in the folders taken apart (see `moved_apart`:
    /// a link, a file neither linked nor copied, what could not be read),
    /// by its path in 7-Zip's folder: gone with it, the rest dropped. Told
    /// with the errors of the job they drop into (`ops::start_holding`):
    /// before, the job ended as if all were there (#602).
    pub fn missed(&self) -> &[PathBuf] {
        &self.missed
    }

    /// Removed now, on this thread: a job's, as it ends (FileR waiting for
    /// its jobs to close would not wait for a thread of its own).
    pub fn remove_now(mut self) {
        remove_all(std::mem::take(&mut self.dirs));
    }

    #[cfg(test)]
    pub fn dir(&self) -> &Path {
        &self.dirs[0]
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let dirs = std::mem::take(&mut self.dirs);
        if !dirs.is_empty() {
            std::thread::spawn(move || remove_all(dirs));
        }
    }
}

/// A new name for a drop's folder in `root`: of this process, and when it
/// started.
fn held_name_in(root: &Path) -> Option<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let started = this_process_started()?;
    Some(root.join(format!("{HELD_PREFIX}{}-{started}-{}", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed))))
}

/// The file beside a drop's first folder naming its folders elsewhere.
fn elsewhere_file(first: &Path) -> PathBuf {
    first.with_extension(ELSEWHERE)
}

/// `dir` added to the folders elsewhere of the drop whose first folder is
/// `first`: its path in UTF-16 units, ended by a 0.
fn note_elsewhere(first: &Path, dir: &Path) -> std::io::Result<()> {
    use std::io::Write;
    let units: Vec<u8> = dir.as_os_str().encode_wide().chain([0]).flat_map(u16::to_le_bytes).collect();
    std::fs::OpenOptions::new().append(true).create(true).open(elsewhere_file(first))?.write_all(&units)
}

/// The folders elsewhere named in `file`.
fn elsewhere(file: &Path) -> Vec<PathBuf> {
    let Ok(bytes) = std::fs::read(file) else { return Vec::new() };
    let units: Vec<u16> = bytes.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    units.split(|u| *u == 0).filter(|s| !s.is_empty()).map(|s| PathBuf::from(OsString::from_wide(s))).collect()
}

/// The folders `file` names elsewhere: `dirs`, or none (the file removed).
fn name_elsewhere(file: &Path, dirs: &[PathBuf]) {
    if dirs.is_empty() {
        let _ = std::fs::remove_file(file);
    } else {
        let units: Vec<u8> = dirs.iter().flat_map(|d| d.as_os_str().encode_wide().chain([0])).flat_map(u16::to_le_bytes).collect();
        let _ = std::fs::write(file, units);
    }
}

/// A drop's folders removed, those elsewhere first, then the file naming
/// them: naming still those not removed, for the next FileR to remove
/// (out of the temporary folder, it would not find them else).
fn remove_all(dirs: Vec<PathBuf>) {
    let Some((first, others)) = dirs.split_first() else { return };
    let left: Vec<PathBuf> = others.iter().filter(|d| !remove_held(d)).cloned().collect();
    remove_held(first);
    name_elsewhere(&elsewhere_file(first), &left);
}

/// `dir` removed with all it holds, tried a while as something holds what
/// is in it: whether it is gone (not when its volume cannot be reached,
/// as a drive taken away).
fn remove_held(dir: &Path) -> bool {
    for _ in 0..REMOVE_TRIES {
        match std::fs::remove_dir_all(verbatim(dir)) {
            Ok(()) => return true,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return volume_reached(dir),
            Err(_) => std::thread::sleep(REMOVE_WAIT),
        }
    }
    false
}

/// Whether the volume `path` is on can be reached (its root).
fn volume_reached(path: &Path) -> bool {
    path.ancestors().last().is_some_and(|root| std::fs::metadata(root).is_ok())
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

/// The folders of `root` left by processes not `running`, removed, with
/// those elsewhere their files name (of the same process alone): how many.
/// Those not removed (held, or their volume not reached) stay named.
fn removed_leftovers_in(root: &Path, running: impl Fn(u32, u64) -> bool) -> usize {
    let Ok(entries) = std::fs::read_dir(root) else { return 0 };
    let mut removed = 0;
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(rest) = name.to_str().and_then(|n| n.strip_prefix(HELD_PREFIX)) else { continue };
        let mut parts = rest.splitn(3, '-');
        let (Some(Ok(pid)), Some(Ok(started))) = (parts.next().map(str::parse::<u32>), parts.next().map(str::parse::<u64>)) else { continue };
        if running(pid, started) {
            continue;
        }
        let path = e.path();
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            if remove_held(&path) {
                removed += 1;
            }
        } else if path.extension().is_some_and(|x| x == ELSEWHERE) {
            let of_it = format!("{HELD_PREFIX}{pid}-{started}-");
            let mut left = Vec::new();
            for dir in elsewhere(&path).into_iter().filter(|d| d.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with(&of_it))) {
                if std::fs::symlink_metadata(verbatim(&dir)).is_ok() {
                    if remove_held(&dir) {
                        removed += 1;
                    } else {
                        left.push(dir);
                    }
                } else if !volume_reached(&dir) {
                    left.push(dir);
                }
            }
            name_elsewhere(&path, &left);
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

/// Drags `data` over `target` as `DoDragDrop` does, with `keys` at each
/// of `at`, the source allowing `allowed`, then away: what it showed
/// there (as it came in, then over each).
#[cfg(test)]
pub fn test_drag(target: &IDropTarget, data: &IDataObject, at: &[(u32, (i32, i32))], allowed: u32) -> Vec<u32> {
    use windows::Win32::System::SystemServices::MK_LBUTTON;
    let held = |keys: u32| MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0);
    let mut shown = Vec::new();
    unsafe {
        let Some(&(keys, (x, y))) = at.first() else { return shown };
        let mut effect = DROPEFFECT(allowed);
        target.DragEnter(data, held(keys), POINTL { x, y }, &mut effect).unwrap();
        shown.push(effect.0);
        for &(keys, (x, y)) in at {
            let mut effect = DROPEFFECT(allowed);
            target.DragOver(held(keys), POINTL { x, y }, &mut effect).unwrap();
            shown.push(effect.0);
        }
        target.DragLeave().unwrap();
    }
    shown
}

/// A step of a drag over a drop target, as `DoDragDrop` takes it: coming
/// in, over, dropped (each with the keys held, at a point of the screen),
/// or away.
#[cfg(test)]
pub enum Step {
    Enter(u32, (i32, i32)),
    Over(u32, (i32, i32)),
    Drop(u32, (i32, i32)),
    Leave,
}

/// Takes `step` of a drag of `data` over `target`, the source allowing
/// `allowed`: the effect shown (or given back, dropped). For a test to
/// draw frames between the steps, as Windows does.
#[cfg(test)]
pub fn test_step(target: &IDropTarget, data: &IDataObject, step: Step, allowed: u32) -> u32 {
    use windows::Win32::System::SystemServices::MK_LBUTTON;
    let held = |keys: u32| MODIFIERKEYS_FLAGS(keys | MK_LBUTTON.0);
    let mut effect = DROPEFFECT(allowed);
    unsafe {
        match step {
            Step::Enter(keys, (x, y)) => target.DragEnter(data, held(keys), POINTL { x, y }, &mut effect).unwrap(),
            Step::Over(keys, (x, y)) => target.DragOver(held(keys), POINTL { x, y }, &mut effect).unwrap(),
            Step::Drop(keys, (x, y)) => target.Drop(data, MODIFIERKEYS_FLAGS(keys), POINTL { x, y }, &mut effect).unwrap(),
            Step::Leave => target.DragLeave().unwrap(),
        }
    }
    effect.0
}

/// The file `p` is (its volume and number), whoever holds it open: for a
/// test to tell a file moved (renamed) or linked from one copied.
#[cfg(test)]
pub fn file_id(p: &Path) -> Option<(u32, u32, u32)> {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION, FILE_FLAG_BACKUP_SEMANTICS};
    let f = std::fs::OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(verbatim(p)).ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) } != 0;
    ok.then_some((info.dwVolumeSerialNumber, info.nFileIndexHigh, info.nFileIndexLow))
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
            assert_eq!((shown, done), (DROPEFFECT_COPY.0, DROPEFFECT_COPY.0), "{keys:#x}: shown as before, given back as a copy");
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
            assert_eq!((d.mods, d.at), (mods, (10, 20)), "{keys:#x}");
            let held = d.held.expect("held");
            assert_eq!(d.paths, paths.iter().map(|p| held.dir().join(p.file_name().unwrap())).collect::<Vec<_>>(), "{keys:#x}");
            let dir = held.dir().to_path_buf();
            held.remove_now();
            assert!(!dir.exists(), "{keys:#x}: the folder removed");
        }
    }

    /// A window taking drops does not take files the File Manager's way
    /// (`WS_EX_ACCEPTFILES`, which winit gives its windows, again as it
    /// changes their styles, and nothing takes): taken off each frame, as
    /// it tells where a drop goes. Before, OLE handed a drag the target
    /// shows as doing nothing over that way instead, showing a copy (#599).
    #[test]
    fn a_window_taking_drops_takes_no_files_the_file_managers_way() {
        use windows_sys::Win32::UI::WindowsAndMessaging::{CreateWindowExW, DestroyWindow, GetWindowLongPtrW, SetWindowLongPtrW, GWL_EXSTYLE, WS_EX_ACCEPTFILES, WS_OVERLAPPEDWINDOW};
        let class = crate::win::wide("STATIC");
        let h = unsafe { CreateWindowExW(WS_EX_ACCEPTFILES, class.as_ptr(), std::ptr::null(), WS_OVERLAPPEDWINDOW, 0, 0, 200, 200, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null()) };
        assert!(!h.is_null(), "a window");
        let takes_files = || unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) } as u32 & WS_EX_ACCEPTFILES != 0;
        assert!(takes_files(), "as winit makes it");
        let inbox = DropInbox::default();
        let frame = || inbox.set_places(h as isize, 1.0, std::iter::once((egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(200.0, 200.0)), Path::new(r"C:\a"))), Path::new(r"C:\a"), Vec::new());
        frame();
        assert!(!takes_files(), "taken off as a frame is drawn");
        // winit puts it back as it changes the window's styles (shown,
        // maximized), then draws a frame.
        unsafe { SetWindowLongPtrW(h, GWL_EXSTYLE, GetWindowLongPtrW(h, GWL_EXSTYLE) | WS_EX_ACCEPTFILES as isize) };
        assert!(takes_files());
        frame();
        assert!(!takes_files(), "taken off again");
        unsafe { DestroyWindow(h) };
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
            assert_eq!((shown, done), (DROPEFFECT_COPY.0, DROPEFFECT_COPY.0), "{transfer:?}");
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
        let mut done = DROPEFFECT(7);
        unsafe { target.Drop(&data, MODIFIERKEYS_FLAGS(0), POINTL::default(), &mut done) }.unwrap();
        assert_eq!(done, DROPEFFECT_NONE, "nothing done");
        assert!(inbox.take(0).is_empty(), "nothing dropped");
    }

    /// The source is never told of a move: FileR moves the items itself
    /// once `Drop` returns (an optimized move), and a source told of one
    /// removes them (an unoptimized move) before FileR reads them. Given
    /// back as a copy, whatever the keys, as winit did. Before, what the
    /// source allowed, a move with it (#599).
    #[test]
    fn a_drop_never_tells_the_source_of_a_move() {
        crate::shell::com_init();
        let dir = Dir::new("drop_effect");
        std::fs::write(dir.0.join("a.txt"), "a").unwrap();
        let all = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
        for keys in [0, MK_SHIFT.0, MK_CONTROL.0, MK_ALT, MK_CONTROL.0 | MK_SHIFT.0] {
            for allowed in [all, DROPEFFECT_MOVE.0, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0] {
                let (data, _) = Data::of(vec![dir.0.join("a.txt")], None);
                let inbox = DropInbox::default();
                let (_, done) = test_drop(&test_target(&inbox, &egui::Context::default()), &data, keys, (0, 0), allowed);
                assert_eq!(done, DROPEFFECT_COPY.0, "{keys:#x}, allowing {allowed:#x}");
                assert_eq!(inbox.take(0).len(), 1, "{keys:#x}, allowing {allowed:#x}");
            }
        }
        assert!(dir.0.join("a.txt").exists(), "nothing moved in Drop");
    }

    /// What the source allows (as `Drop` is told it) goes with the drop,
    /// and is done as the drag showed it: a move or a link it does not
    /// allow, a copy; a copy, allowed or not. 7-Zip's temporary files, held,
    /// are FileR's own: anything is allowed of them (were 7-Zip to allow a
    /// copy alone), moved out of its folder as the keys have it (shown over
    /// a panel: `ui_tests`). Before, nothing of it went with the drop, done
    /// as the keys had it (#602).
    #[test]
    fn what_the_source_allows_goes_with_the_drop() {
        let (copy, moves, link) = (DROPEFFECT_COPY.0, DROPEFFECT_MOVE.0, DROPEFFECT_LINK.0);
        for (allowed, op, done) in [
            (copy, DropOp::Move, DropOp::Copy),
            (copy | link, DropOp::Move, DropOp::Copy),
            (copy | moves, DropOp::Link, DropOp::Copy),
            (copy, DropOp::Link, DropOp::Copy),
            (copy | moves, DropOp::Move, DropOp::Move),
            (copy | link, DropOp::Link, DropOp::Link),
            (moves, DropOp::Copy, DropOp::Copy),
            (copy, DropOp::Nothing, DropOp::Nothing),
        ] {
            assert_eq!(Allowed(allowed).op(op), done, "{op:?}, allowing {allowed:#x}");
            assert_eq!(effect_of(op, DROPEFFECT(allowed)), effect_of(done, DROPEFFECT(copy | moves | link)), "{op:?}, allowing {allowed:#x}: shown as done");
        }
        crate::shell::com_init();
        let dir = Dir::new("drop_allowed");
        std::fs::write(dir.0.join("a.txt"), "a").unwrap();
        for allowed in [copy, copy | moves, copy | link, copy | moves | link] {
            let (data, _) = Data::of(vec![dir.0.join("a.txt")], None);
            let inbox = DropInbox::default();
            test_drop(&test_target(&inbox, &egui::Context::default()), &data, 0, (0, 0), allowed);
            assert_eq!(inbox.take(0).iter().map(|d| d.allowed).collect::<Vec<_>>(), [Allowed(allowed)], "allowing {allowed:#x}");
        }
        let temp = Dir::new("7zE_allowed");
        std::fs::write(temp.0.join("small.txt"), "small").unwrap();
        let (data, _) = Data::of(vec![temp.0.join("small.txt")], Some(SEVEN_ZIP_TEMP));
        let inbox = DropInbox::default();
        test_drop(&test_target(&inbox, &egui::Context::default()), &data, 0, (0, 0), copy);
        let d = inbox.take(0).remove(0);
        assert_eq!(d.allowed, Allowed::ALL, "held: FileR's own");
        d.held.expect("held").remove_now();
    }

    /// 7-Zip's temporary files with the keys for a link (Alt, Ctrl+Shift)
    /// go as with none, as shown (see `shown`), held or not: those it
    /// removed before they could be held too. Any other's keep the keys.
    /// Before, only once held: shown moved, they were linked, or copied
    /// where a link is not allowed (#602).
    #[test]
    fn seven_zips_keys_for_a_link_are_none_held_or_not() {
        crate::shell::com_init();
        let temp = Dir::new("7zE_gone");
        let gone = temp.0.join("gone.txt");
        for keys in [MK_ALT, MK_CONTROL.0 | MK_SHIFT.0] {
            for (transfer, mods) in [(Some(SEVEN_ZIP_TEMP), egui::Modifiers::NONE), (None, mods_of(keys))] {
                let (data, _) = Data::of(vec![gone.clone()], transfer);
                let inbox = DropInbox::default();
                test_drop(&test_target(&inbox, &egui::Context::default()), &data, keys, (0, 0), (DROPEFFECT_COPY | DROPEFFECT_MOVE).0);
                let d = inbox.take(0).remove(0);
                assert!(d.held.is_none(), "{keys:#x}: not held (gone)");
                assert_eq!(d.mods, mods, "{keys:#x}, 7-Zip's: {}", transfer.is_some());
            }
        }
    }

    /// `a` and `b` are one file (the same, or linked).
    fn one_file(a: &Path, b: &Path) -> bool {
        file_id(a).is_some() && file_id(a) == file_id(b)
    }

    /// Waits a few seconds at most for `dir` to go.
    fn gone(dir: &Path) -> bool {
        let start = std::time::Instant::now();
        while std::fs::symlink_metadata(verbatim(dir)).is_ok() && start.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(10));
        }
        std::fs::symlink_metadata(verbatim(dir)).is_err()
    }

    /// An item held open (not to be renamed: a virus scanner reading what
    /// 7-Zip just extracted, a file in a folder) is linked into the folder
    /// at once, a folder holding it taken apart (its other folders renamed
    /// whole, #602): the same files, nothing copied whatever their size,
    /// open to no one else too. 7-Zip removing its folder once they are let
    /// go takes nothing away. Before, each was tried again for 40 ms, then
    /// copied in `Drop` (the window still), or left where it is, to be
    /// removed (#599).
    #[test]
    fn an_item_held_open_is_linked_at_once_not_copied() {
        use std::os::windows::fs::OpenOptionsExt;
        crate::shell::com_init();
        let temp = Dir::new("7zE_open");
        let (dir, locked) = (temp.0.join("dir"), temp.0.join("locked.txt"));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("open.txt"), "open").unwrap();
        std::fs::write(dir.join("sub").join("big.bin"), vec![5u8; 3_000_000]).unwrap();
        std::fs::write(&locked, "locked").unwrap();
        let big = file_id(&dir.join("sub").join("big.bin"));
        // A file of the folder open to be read only (the folder not to be
        // renamed), the other open to no one else.
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(dir.join("open.txt")).unwrap();
        let held_open = std::fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap();
        let (paths, held) = hold(vec![dir.clone(), locked.clone()]);
        let held = held.expect("held");
        assert_eq!(paths, vec![held.dir().join("dir"), held.dir().join("locked.txt")], "both held");
        for name in [r"dir\open.txt", "locked.txt"] {
            assert!(one_file(&held.dir().join(name), &temp.0.join(name)), "{name}: linked, not copied");
        }
        assert_eq!(file_id(&held.dir().join(r"dir\sub\big.bin")), big, "renamed with its folder, not copied");
        assert!(!dir.join("sub").exists(), "renamed with its folder, not linked");
        drop((open, held_open));
        // 7-Zip removes its folder.
        std::fs::remove_dir_all(&temp.0).unwrap();
        assert_eq!(read(&held.dir().join("dir").join("open.txt")), b"open");
        assert_eq!(read(&held.dir().join("dir").join("sub").join("big.bin")), vec![5u8; 3_000_000]);
        assert_eq!(read(&held.dir().join("locked.txt")), b"locked");
        let folder = held.dir().to_path_buf();
        drop(held);
        assert!(gone(&folder), "let go: removed on a thread of its own");
    }

    /// Each file under `dir` (by its path there) with what it holds.
    fn files_in(dir: &Path) -> Vec<(String, Vec<u8>)> {
        let root = verbatim(dir).into_owned();
        let mut all: Vec<(String, Vec<u8>)> = walkdir::WalkDir::new(&root).into_iter().flatten().filter(|e| e.file_type().is_file()).map(|e| (e.path().strip_prefix(&root).unwrap().display().to_string(), read(e.path()))).collect();
        all.sort();
        all
    }

    /// A folder not to be renamed whole (a file in it held open) is taken
    /// apart: each folder in it renamed into FileR's whole, but those on
    /// the way to the file held open, made there and gone through so; the
    /// files of those linked, the one held open too. The files of the
    /// others are not gone through one by one: renamed with their folders,
    /// nothing of them left in 7-Zip's. A folder on the way named with a
    /// dot at its end, and a file in it with a space, are made and linked
    /// by their names (not as `p`, `z`). Once 7-Zip removed its folder, all
    /// are held as they were. Before, each file of the folder was linked
    /// one by one in `Drop`, the window held a while for a folder of many
    /// (#602).
    #[test]
    fn a_folder_held_open_is_taken_apart_by_its_folders() {
        use std::os::windows::fs::OpenOptionsExt;
        crate::shell::com_init();
        let temp = Dir::new("7zE_apart");
        let top = temp.0.join("top");
        let write = |p: PathBuf, b: &[u8]| {
            std::fs::create_dir_all(verbatim(p.parent().unwrap())).unwrap();
            std::fs::write(verbatim(&p), b).unwrap();
        };
        for i in 0..50 {
            write(top.join("a").join(format!("f{i}.txt")), format!("a{i}").as_bytes());
            write(top.join("b").join("c").join(format!("f{i}.txt")), format!("c{i}").as_bytes());
        }
        write(top.join("b").join("p.").join("held.txt"), b"held");
        write(top.join("b").join("p.").join("x.txt"), b"x");
        write(top.join("b").join("p.").join("z "), b"z ");
        write(top.join("b").join("f.txt"), b"f");
        write(top.join("d.").join("in.txt"), b"d.");
        write(top.join("g.txt"), b"g");
        let before = files_in(&top);
        let renamed = [r"a\f0.txt", r"b\c\f49.txt", r"d.\in.txt"].map(|n| (n, file_id(&top.join(n))));
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(verbatim(&top.join("b").join("p.").join("held.txt"))).unwrap();
        let (paths, held) = hold(vec![top.clone()]);
        let held = held.expect("held");
        let got = held.dir().join("top");
        assert_eq!(paths, [got.clone()]);
        for (name, id) in renamed {
            assert_eq!(file_id(&got.join(name)), id, "{name}: renamed with its folder");
        }
        for name in ["a", r"b\c", "d."] {
            assert!(std::fs::symlink_metadata(verbatim(&top.join(name))).is_err(), "{name}: renamed whole, not gone through");
        }
        for name in [r"b\p.\held.txt", r"b\p.\x.txt", r"b\p.\z ", r"b\f.txt", "g.txt"] {
            assert!(one_file(&got.join(name), &top.join(name)), "{name}: on the way to the one held open, linked");
        }
        for name in [r"b\p", r"b\p.\z"] {
            assert!(std::fs::symlink_metadata(verbatim(&got.join(name))).is_err(), "{name}: not made");
        }
        drop(open);
        // 7-Zip removes its folder.
        std::fs::remove_dir_all(verbatim(&temp.0)).unwrap();
        assert_eq!(files_in(&got), before, "all held, as they were");
        held.remove_now();
    }

    /// What cannot be moved out of a folder taken apart (a link in it, not
    /// placed) is passed over, noted to be told: the rest is moved still,
    /// and what was renamed stays, there alone. Once 7-Zip removed its
    /// folder, all but the link are held. Where nothing could be moved,
    /// nothing is left in FileR's folder, the item where it is, as before.
    /// Before, all placed was removed as the link failed, the item left in
    /// 7-Zip's folder to go with it (#602).
    #[test]
    fn what_was_renamed_out_of_a_folder_stays_when_the_rest_cannot_be() {
        use std::os::windows::fs::OpenOptionsExt;
        use windows_sys::Win32::Storage::FileSystem::FILE_FLAG_BACKUP_SEMANTICS;
        crate::shell::com_init();
        let (temp, elsewhere) = (Dir::new("7zE_link"), Dir::new("7zE_link_to"));
        std::fs::write(elsewhere.0.join("kept.txt"), "kept").unwrap();
        let top = temp.0.join("top");
        std::fs::create_dir_all(top.join("a")).unwrap();
        std::fs::write(top.join("a").join("f.txt"), "f").unwrap();
        std::fs::write(top.join("open.txt"), "open").unwrap();
        crate::fsutil::make_junction(&top.join("j"), &elsewhere.0);
        let f = file_id(&top.join("a").join("f.txt"));
        let open = std::fs::OpenOptions::new().read(true).share_mode(1).open(top.join("open.txt")).unwrap();
        let (paths, held) = hold(vec![top.clone()]);
        let held = held.expect("held");
        let got = held.dir().join("top");
        assert_eq!(paths, [got.clone()], "held, all but the link");
        assert_eq!(file_id(&got.join(r"a\f.txt")), f, "renamed, kept");
        assert!(one_file(&got.join("open.txt"), &top.join("open.txt")), "linked");
        assert!(std::fs::symlink_metadata(got.join("j")).is_err(), "the link not placed");
        assert_eq!(held.missed(), [PathBuf::from(r"top\j")], "the link told of, by its path in 7-Zip's folder");
        drop(open);
        // 7-Zip removes its folder (the link, not what it leads to).
        std::fs::remove_dir_all(verbatim(&temp.0)).unwrap();
        assert_eq!(files_in(&got), [(r"a\f.txt".to_string(), b"f".to_vec()), ("open.txt".to_string(), b"open".to_vec())], "all but the link held");
        assert_eq!(read(&elsewhere.0.join("kept.txt")), b"kept", "what the link leads to as it was");
        held.remove_now();
        // The folder itself held open, a link alone in it: nothing moved.
        let temp = Dir::new("7zE_link_only");
        let top = temp.0.join("top");
        std::fs::create_dir_all(&top).unwrap();
        crate::fsutil::make_junction(&top.join("j"), &elsewhere.0);
        let open = std::fs::OpenOptions::new().read(true).share_mode(3).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(&top).unwrap();
        let (paths, held) = hold(vec![top.clone()]);
        assert!(held.is_none(), "nothing held");
        assert_eq!(paths, [top.clone()], "left where it is");
        drop(open);
        assert!(std::fs::symlink_metadata(top.join("j")).is_ok(), "the link where it was");
    }

    /// A folder of a test on another volume than the temporary folder (by
    /// the test's build), if there is one.
    fn on_another_volume(name: &str) -> Option<Dir> {
        let root = std::env::current_exe().ok()?.parent()?.parent()?.to_path_buf();
        if crate::platform::volume_of(&root) == crate::platform::volume_of(&std::env::temp_dir()) {
            return None;
        }
        let dir = root.join(format!("filer_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(verbatim(&dir));
        std::fs::create_dir_all(&dir).ok()?;
        Some(Dir(dir))
    }

    /// Items 7-Zip extracted on another volume than the temporary folder
    /// (its own temporary folder is there) are moved into a folder of
    /// FileR's beside 7-Zip's, on their volume: renamed, nothing copied;
    /// one held open, linked there; a folder with one held open, taken
    /// apart there (its folders renamed, #602). That folder goes with the
    /// drop's, and the file beside it naming it. Before, they were copied
    /// into the temporary folder, in `Drop` (#599).
    #[test]
    fn items_on_another_volume_are_held_beside_7zips_folder() {
        use std::os::windows::fs::OpenOptionsExt;
        crate::shell::com_init();
        let Some(root) = on_another_volume("7z_temp") else {
            eprintln!("no volume but the temporary folder's: not tried");
            return;
        };
        let temp = root.0.join("7zE12345678");
        let mut paths = extracted(&temp);
        let locked = temp.join("locked.txt");
        std::fs::write(&locked, "locked").unwrap();
        paths.push(locked.clone());
        let apart = temp.join("apart");
        std::fs::create_dir_all(apart.join("sub")).unwrap();
        std::fs::write(apart.join("sub").join("s.txt"), "s").unwrap();
        std::fs::write(apart.join("open.txt"), "open").unwrap();
        paths.push(apart.clone());
        let held_open = std::fs::OpenOptions::new().read(true).share_mode(0).open(&locked).unwrap();
        let open_in = std::fs::OpenOptions::new().read(true).share_mode(1).open(apart.join("open.txt")).unwrap();
        let before = file_id(&temp.join("dir1").join("sub").join("deep").join("b.bin"));
        let s = file_id(&apart.join("sub").join("s.txt"));
        let (got, held) = hold(paths.clone());
        let held = held.expect("held");
        let beside = got[0].parent().unwrap().to_path_buf();
        assert_eq!(beside.parent(), Some(root.0.as_path()), "beside 7-Zip's folder: {got:?}");
        assert!(beside.file_name().unwrap().to_string_lossy().starts_with(HELD_PREFIX), "{beside:?}");
        assert_eq!(got, paths.iter().map(|p| beside.join(p.file_name().unwrap())).collect::<Vec<_>>());
        assert_eq!(file_id(&beside.join("dir1").join("sub").join("deep").join("b.bin")), before, "renamed, not copied");
        assert!(!temp.join("dir1").exists(), "moved");
        assert!(one_file(&beside.join("locked.txt"), &locked), "linked");
        assert_eq!(file_id(&beside.join("apart").join("sub").join("s.txt")), s, "apart: its folder renamed there");
        assert!(!apart.join("sub").exists(), "apart: its folder renamed, not gone through");
        assert!(one_file(&beside.join("apart").join("open.txt"), &apart.join("open.txt")), "apart: the one held open linked there");
        drop((held_open, open_in));
        // 7-Zip removes its folder.
        std::fs::remove_dir_all(verbatim(&temp)).unwrap();
        assert_eq!(read(&beside.join("small.txt")), b"small");
        assert_eq!(read(&beside.join("x.").join("in.txt")), b"x.");
        assert_eq!(read(&beside.join("locked.txt")), b"locked");
        assert_eq!(read(&beside.join("apart").join("open.txt")), b"open");
        assert_eq!(read(&beside.join("apart").join("sub").join("s.txt")), b"s");
        let first = held.dir().to_path_buf();
        assert!(first.with_extension("elsewhere").exists(), "named beside the first folder");
        held.remove_now();
        assert!(!beside.exists() && !first.exists() && !first.with_extension("elsewhere").exists(), "all gone");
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
        // Its folders beside 7-Zip's (on other volumes), named in the file
        // beside it, go too; one named there that is not of it stays, and
        // those of one running (#599).
        let elsewhere_root = Dir::new("held_elsewhere");
        let beside = |name: &str| {
            let d = elsewhere_root.0.join(name);
            std::fs::create_dir_all(d.join("dir1")).unwrap();
            std::fs::write(d.join("dir1").join("a.txt"), "a").unwrap();
            d
        };
        let (its, not_its, of_running) = (beside("FileR-drop-11-22-1"), beside("FileR-drop-12-22-1"), beside("FileR-drop-33-44-6"));
        let note = |dirs: &[&PathBuf]| -> Vec<u8> { dirs.iter().flat_map(|d| d.as_os_str().encode_wide().chain([0])).flat_map(u16::to_le_bytes).collect() };
        std::fs::write(root.0.join("FileR-drop-11-22-0.elsewhere"), note(&[&its, &not_its])).unwrap();
        std::fs::write(root.0.join("FileR-drop-33-44-5.elsewhere"), note(&[&of_running])).unwrap();
        let removed = removed_leftovers_in(&root.0, |pid, started| (pid, started) == (33, 44));
        assert_eq!(removed, 2);
        assert!(!ended.exists() && running.exists() && other.exists() && not_a_pid.exists());
        assert!(!its.exists() && not_its.exists() && of_running.exists());
        assert!(!root.0.join("FileR-drop-11-22-0.elsewhere").exists() && root.0.join("FileR-drop-33-44-5.elsewhere").exists());
        // Its own name holds this process's.
        let held = Held::make_in(&root.0).unwrap();
        let name = held.dir().file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with(&format!("{HELD_PREFIX}{}-{}-", std::process::id(), this_process_started().unwrap())), "{name}");
        removed_leftovers_in(&root.0, crate::ops::unfinished::running);
        assert!(held.dir().exists(), "this process runs");
        held.remove_now();
    }

    /// A folder elsewhere not removed as its drop ends (something holds
    /// what is in it) stays named beside the first, for the next FileR to
    /// remove; so does one whose volume is not reached as that starts (a
    /// drive taken away), out of the temporary folder found by the name
    /// alone. Before, the file naming them went all the same, and they
    /// stayed for good (#599).
    #[test]
    fn a_folder_elsewhere_not_removed_stays_named() {
        use std::os::windows::fs::OpenOptionsExt;
        let (temp, other) = (Dir::new("held_named"), Dir::new("held_named_beside"));
        let mut held = Held::make_in(&temp.0).unwrap();
        let beside = held.beside(&other.0.join("7zE12345678").join("a.txt")).unwrap();
        std::fs::write(beside.join("a.txt"), "a").unwrap();
        let first = held.dir().to_path_buf();
        let file = elsewhere_file(&first);
        let open = std::fs::OpenOptions::new().read(true).share_mode(0).open(beside.join("a.txt")).unwrap();
        held.remove_now();
        assert!(!first.exists() && beside.exists(), "the first gone, the one held left");
        assert_eq!(elsewhere(&file), vec![beside.clone()], "still named");
        let mask = unsafe { windows_sys::Win32::Storage::FileSystem::GetLogicalDrives() };
        let Some(drive) = (b'D'..=b'Z').rev().find(|c| mask & (1 << (c - b'A')) == 0) else {
            eprintln!("no drive letter free: a volume away not tried");
            drop(open);
            assert_eq!(removed_leftovers_in(&temp.0, |_, _| false), 1);
            return;
        };
        let name = beside.file_name().unwrap().to_string_lossy().into_owned();
        let away = PathBuf::from(format!("{}:", drive as char)).join(std::path::MAIN_SEPARATOR_STR).join(format!("{name}0"));
        name_elsewhere(&file, &[beside.clone(), away.clone()]);
        assert_eq!(removed_leftovers_in(&temp.0, |_, _| false), 0, "held still, and away");
        assert_eq!(elsewhere(&file), vec![beside.clone(), away.clone()]);
        drop(open);
        assert_eq!(removed_leftovers_in(&temp.0, |_, _| false), 1);
        assert!(!beside.exists());
        assert_eq!(elsewhere(&file), vec![away], "the one away still named");
        // Once its volume is back and it is gone, no longer.
        let back = other.0.join(format!("{name}1"));
        name_elsewhere(&file, &[back]);
        assert_eq!(removed_leftovers_in(&temp.0, |_, _| false), 0);
        assert!(!file.exists(), "nothing left to name");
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
        let temp_files = |b: &[u8]| transfer_flags(b).is_some_and(temp_files_dropped);
        assert!(temp_files(&with(&b, SEVEN_ZIP_TEMP)));
        assert!(!temp_files(&with(&b, SEVEN_ZIP_FILES)), "files of a folder");
        assert!(!temp_files(&with(&b, SEVEN_ZIP_TEMP | NAMES_ARE_PARENT)), "the folder they go into");
        assert_eq!(transfer_flags(&with(&b, SEVEN_ZIP_TEMP | NAMES_ARE_PARENT)), Some(SEVEN_ZIP_TEMP | NAMES_ARE_PARENT), "read before the drop");
        let mut other = with(&b, SEVEN_ZIP_TEMP);
        other[0..4].copy_from_slice(&2u32.to_le_bytes());
        assert!(!temp_files(&other), "another transfer");
        assert!(!temp_files(&with(&b, SEVEN_ZIP_TEMP)[..66]), "too short");
    }

    /// The drag shows what dropping it there does, as a drag in FileR
    /// shows it (`tab::drop_op`): into the folder of the panel under the
    /// pointer (the active one's elsewhere), by the keys held and the
    /// volumes; nothing into This PC or a computer on the network, nor
    /// into the folder the items are in but for a copy; a copy where that is not known, or the source does
    /// not allow it, as before. A volume being found out is not waited
    /// for: from its root until then. Before, a copy whatever the keys and
    /// the place (#599).
    #[test]
    fn the_drag_shows_what_the_drop_does() {
        crate::shell::com_init();
        let dir = Dir::new("drag_over");
        let (from, into) = (dir.0.join("from"), dir.0.join("into"));
        std::fs::create_dir_all(&from).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        std::fs::write(from.join("a.txt"), "a").unwrap();
        let ctx = egui::Context::default();
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &ctx);
        let (left, right, third) = (egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0)), egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(100.0, 100.0)), egui::Rect::from_min_size(egui::pos2(200.0, 0.0), egui::vec2(100.0, 100.0)));
        let (data, asked) = Data::of(vec![from.join("a.txt")], None);
        let all = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
        let shown = |keys: u32, at: (i32, i32), allowed: u32| test_drag(&target, &data, &[(keys, at)], allowed);
        assert_eq!(shown(0, (150, 50), all), [DROPEFFECT_COPY.0; 2], "no frame drawn: as before");
        inbox.set_places(0, 2.0, [(left, from.as_path()), (right, into.as_path()), (third, Path::new(""))].into_iter(), &into, Vec::new());
        let (over_into, over_from, over_pc, elsewhere) = ((300, 100), (100, 100), (500, 100), (100, 300));
        let ctrl_shift = MK_CONTROL.0 | MK_SHIFT.0;
        for (keys, at, effect, what) in [
            (0, over_into, DROPEFFECT_MOVE, "the same volume"),
            (MK_CONTROL.0, over_into, DROPEFFECT_COPY, "Ctrl"),
            (MK_SHIFT.0, over_into, DROPEFFECT_MOVE, "Shift"),
            (MK_ALT, over_into, DROPEFFECT_LINK, "Alt"),
            (ctrl_shift, over_into, DROPEFFECT_LINK, "Ctrl+Shift"),
            (0, over_from, DROPEFFECT_NONE, "the folder it is in"),
            (MK_CONTROL.0, over_from, DROPEFFECT_COPY, "the folder it is in, Ctrl"),
            (0, elsewhere, DROPEFFECT_MOVE, "the active panel's elsewhere"),
            (MK_CONTROL.0, over_pc, DROPEFFECT_NONE, "This PC"),
        ] {
            assert_eq!(shown(keys, at, all), [effect.0; 2], "{what}");
        }
        assert_eq!(shown(MK_ALT, over_into, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0), [DROPEFFECT_COPY.0; 2], "a link not allowed: as before");
        // A computer on the network (its shared folders listed) takes no
        // drop, as This PC.
        inbox.set_places(0, 2.0, [(left, from.as_path()), (right, Path::new(r"\\server"))].into_iter(), &into, Vec::new());
        for keys in [0, MK_CONTROL.0, MK_SHIFT.0, MK_ALT] {
            assert_eq!(shown(keys, over_into, all), [DROPEFFECT_NONE.0; 2], "{keys:#x}: a computer on the network");
        }
        inbox.set_places(0, 2.0, [(left, from.as_path()), (right, into.as_path()), (third, Path::new(""))].into_iter(), &into, Vec::new());
        // The keys as they change over the window.
        let moves = [(0, over_into), (MK_CONTROL.0, over_into), (MK_SHIFT.0, over_from), (0, over_from), (MK_ALT, elsewhere)];
        assert_eq!(test_drag(&target, &data, &moves, all), [DROPEFFECT_MOVE.0, DROPEFFECT_MOVE.0, DROPEFFECT_COPY.0, DROPEFFECT_NONE.0, DROPEFFECT_NONE.0, DROPEFFECT_LINK.0]);
        let other = [PathBuf::from(r"Z:\from\b.txt")];
        let (data_z, _) = Data::of(other.to_vec(), None);
        assert_eq!(test_drag(&target, &data_z, &[(0, over_into), (MK_SHIFT.0, over_into)], all), [DROPEFFECT_COPY.0, DROPEFFECT_COPY.0, DROPEFFECT_MOVE.0], "another volume, by its root");
        // Each drag reads the paths once as it comes in; whether it is
        // 7-Zip's is asked only for the keys of a link, or over the folder
        // the items are in, once.
        let (plain, asked_plain) = Data::of(vec![from.join("a.txt")], None);
        test_drag(&target, &plain, &[(0, over_into), (MK_CONTROL.0, over_into), (MK_SHIFT.0, elsewhere)], all);
        assert_eq!(*asked_plain.borrow(), ["GetData CF_HDROP"]);
        asked.borrow_mut().clear();
        test_drag(&target, &data, &[(MK_ALT, over_into), (0, over_from), (MK_ALT, over_into)], all);
        assert_eq!(*asked.borrow(), ["GetData CF_HDROP", "QueryGetData 7-Zip::GetTransfer"]);

        // A folder whose volume is being found out (a share that does not
        // answer): not waited for.
        let slow = dir.0.join("slow");
        std::fs::create_dir_all(&slow).unwrap();
        crate::fsutil::HELD_PATHS.lock().unwrap().push(slow.clone());
        inbox.set_places(0, 2.0, [(right, slow.as_path())].into_iter(), &slow, Vec::new());
        let start = std::time::Instant::now();
        let while_held = test_drag(&target, &data, &[(0, over_into)], all);
        let took = start.elapsed();
        crate::fsutil::HELD_PATHS.lock().unwrap().retain(|p| *p != slow);
        assert_eq!(while_held, [DROPEFFECT_MOVE.0; 2], "by its root");
        assert!(took < Duration::from_millis(500), "waited {took:?}");
    }

    /// 7-Zip's temporary files are not linked to, and are held elsewhere
    /// before they drop: the drag shows them as dropped with none of the
    /// keys of a link, and into the folder its own is in as into any other
    /// (#599, as the drop does since #595).
    #[test]
    fn the_drag_of_7zips_temporary_files_shows_no_link() {
        crate::shell::com_init();
        let dir = Dir::new("drag_7z");
        let (seven, into) = (dir.0.join("7zE12345678"), dir.0.join("into"));
        std::fs::create_dir_all(&seven).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        let ctx = egui::Context::default();
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &ctx);
        let (left, right) = (egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0)), egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(100.0, 100.0)));
        inbox.set_places(0, 1.0, [(left, dir.0.as_path()), (right, into.as_path())].into_iter(), &into, Vec::new());
        let (over_into, over_its_folder) = ((150, 50), (50, 50));
        // Before the drop, 7-Zip gives the folder it extracts into.
        let (data, asked) = Data::of(vec![seven.clone()], Some(SEVEN_ZIP_TEMP | NAMES_ARE_PARENT));
        let all = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
        for (keys, at, effect, what) in [
            (MK_ALT, over_into, DROPEFFECT_MOVE, "Alt: as none"),
            (MK_CONTROL.0 | MK_SHIFT.0, over_into, DROPEFFECT_MOVE, "Ctrl+Shift: as none"),
            (0, over_its_folder, DROPEFFECT_MOVE, "into the folder its own is in"),
            (MK_CONTROL.0, over_into, DROPEFFECT_COPY, "Ctrl"),
        ] {
            assert_eq!(test_drag(&target, &data, &[(keys, at)], all), [effect.0; 2], "{what}");
        }
        assert_eq!(asked.borrow().iter().filter(|a| a.contains("7-Zip")).count(), 6, "asked once a drag, for the keys of a link or over its folder");
    }

    /// An item of a listing, as a frame gathers it (see `OsDragFrame`).
    fn item(rect: egui::Rect, path: &Path, busy: bool) -> DropItem {
        DropItem { rect, path: path.to_path_buf(), busy }
    }

    /// A frame drawn while a drag from another program is over the window
    /// gathers the folders' items and those being worked on, where they
    /// take the pointer; not the files, nor an item out of view. The one the
    /// drag goes into is told by its path and the pointer (#604).
    #[test]
    fn a_frame_gathers_the_items_a_drag_may_go_into() {
        let (a, sub, file, busy) = (Path::new(r"C:\d\a"), Path::new(r"C:\d\sub"), Path::new(r"C:\d\b.txt"), Path::new(r"C:\d\c.txt"));
        let mut f = OsDragFrame { into: Some((egui::pos2(50.0, 30.0), sub.to_path_buf())), items: Vec::new() };
        let row = |y: f32| egui::Rect::from_min_size(egui::pos2(0.0, y), egui::vec2(100.0, 20.0));
        assert!(!f.note(row(0.0), a, true, false), "another folder");
        assert!(f.note(row(20.0), sub, true, false), "the one it goes into");
        assert!(!f.note(row(40.0), file, false, false), "a file");
        assert!(!f.note(row(60.0), busy, false, true), "a file being worked on");
        assert!(!f.note(row(20.0).intersect(row(100.0)), Path::new(r"C:\d\out"), true, false), "out of view");
        assert!(!f.note(row(0.0).translate(egui::vec2(200.0, 0.0)), sub, true, false), "the same folder in another panel");
        assert_eq!(f.items, [item(row(0.0), a, false), item(row(20.0), sub, false), item(row(60.0), busy, true), item(row(0.0).translate(egui::vec2(200.0, 0.0)), sub, false)]);
    }

    /// Over a folder's item, as the frames drawn while the drag is over the
    /// window gathered it, the drag shows what dropping it into that folder
    /// does, and the drop goes into it; the frames are told which item, to
    /// tint it. Over one of the items dragged (a folder into itself) and
    /// over one being worked on, nothing: nothing read nor held, as a drag
    /// in FileR has it. Elsewhere, as before: into the panel's folder. What
    /// was gathered is forgotten once the drag leaves or drops. Before,
    /// into the panel's folder over any item (#604).
    #[test]
    fn a_drag_over_a_folders_item_goes_into_it() {
        crate::shell::com_init();
        let dir = Dir::new("drag_item");
        let (shown, own) = (dir.0.join("shown"), dir.0.join("own"));
        let (sub, busy, dot, x) = (shown.join("sub"), shown.join("busy"), shown.join("d."), own.join("x"));
        for d in [&sub, &busy, &dot, &x] {
            std::fs::create_dir_all(verbatim(d)).unwrap();
        }
        std::fs::write(shown.join("a.txt"), "a").unwrap();
        let ctx = egui::Context::default();
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &ctx);
        let (left, right) = (egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0)), egui::Rect::from_min_size(egui::pos2(100.0, 0.0), egui::vec2(100.0, 100.0)));
        let row = |x: f32, y: f32| egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(100.0, 20.0));
        // As a frame draws them: `own` on the left, its folder x listed;
        // `shown` on the right, sub, busy (being worked on) and d. listed,
        // a.txt below them (a file: not gathered). 2 pixels a point.
        let frame = || {
            let items = vec![item(row(0.0, 0.0), &x, false), item(row(100.0, 0.0), &sub, false), item(row(100.0, 20.0), &busy, true), item(row(100.0, 40.0), &dot, false)];
            inbox.set_places(0, 2.0, [(left, own.as_path()), (right, shown.as_path())].into_iter(), &shown, items);
        };
        let (over_x, over_sub, over_busy, over_dot, over_file) = ((100, 20), (300, 20), (300, 60), (300, 100), (300, 140));
        let all = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
        let (data, _) = Data::of(vec![shown.join("a.txt")], None);
        let (data_x, asked_x) = Data::of(vec![x.clone()], None);
        for (data, keys, at, effect, what) in [
            (&data, 0, over_sub, DROPEFFECT_MOVE, "into sub"),
            (&data, MK_CONTROL.0, over_sub, DROPEFFECT_COPY, "into sub, Ctrl"),
            (&data, MK_ALT, over_sub, DROPEFFECT_LINK, "into sub, Alt"),
            (&data, 0, over_dot, DROPEFFECT_MOVE, "into d."),
            (&data, 0, over_file, DROPEFFECT_NONE, "over a file: into the panel's folder, the one it is in"),
            (&data, MK_CONTROL.0, over_file, DROPEFFECT_COPY, "over a file: into the panel's folder, Ctrl"),
            (&data, MK_CONTROL.0, over_busy, DROPEFFECT_NONE, "being worked on"),
            (&data_x, MK_CONTROL.0, over_x, DROPEFFECT_NONE, "into itself"),
            (&data_x, MK_CONTROL.0, (100, 180), DROPEFFECT_COPY, "past the items: into the panel's folder, Ctrl"),
        ] {
            frame();
            assert_eq!(test_drag(&target, data, &[(keys, at)], all), [effect.0; 2], "{what}");
        }
        // The frames are told the item it goes into while it is over it (by
        // its middle: the same as the pointer moves over it, nothing to draw
        // again); what they gathered is forgotten as it leaves.
        frame();
        test_step(&target, &data, Step::Enter(0, over_file), all);
        assert_eq!(inbox.dragged_over(0), Some(OsDrag { into: None }), "over no item");
        test_step(&target, &data, Step::Over(0, over_sub), all);
        let into_sub = Some(OsDrag { into: Some((egui::pos2(150.0, 10.0), sub.clone())) });
        assert_eq!(inbox.dragged_over(0), into_sub);
        test_step(&target, &data, Step::Over(MK_CONTROL.0, (390, 36)), all);
        assert_eq!(inbox.dragged_over(0), into_sub, "the pointer moved over sub, Ctrl");
        test_step(&target, &data, Step::Over(MK_CONTROL.0, over_busy), all);
        assert_eq!(inbox.dragged_over(0), Some(OsDrag { into: None }), "being worked on");
        test_step(&target, &data, Step::Leave, all);
        assert_eq!((inbox.dragged_over(0), inbox.items_of(0)), (None, Vec::new()), "forgotten as it leaves");
        // Dropped into the folder of the item, as shown; past the items,
        // into the panel's (the drop not told of another).
        for (keys, at, effect, into) in [(0, over_sub, DROPEFFECT_MOVE, Some(&sub)), (0, over_dot, DROPEFFECT_MOVE, Some(&dot)), (MK_CONTROL.0, over_file, DROPEFFECT_COPY, None)] {
            frame();
            assert_eq!(test_drop(&target, &data, keys, at, all), (effect.0, DROPEFFECT_COPY.0), "{into:?}");
            let dropped = inbox.take(0);
            assert_eq!(dropped.iter().map(|d| d.into.as_ref()).collect::<Vec<_>>(), [into], "{into:?}");
            assert_eq!((inbox.dragged_over(0), inbox.items_of(0)), (None, Vec::new()), "{into:?}: forgotten as it drops");
        }
        // Into itself, and into one being worked on: nothing dropped, the
        // paths read only as the drag came in.
        frame();
        asked_x.borrow_mut().clear();
        assert_eq!(test_drop(&target, &data_x, MK_CONTROL.0, over_x, all), (DROPEFFECT_NONE.0, DROPEFFECT_NONE.0), "into itself");
        assert_eq!(*asked_x.borrow(), ["GetData CF_HDROP"], "read as it came in alone");
        frame();
        assert_eq!(test_drop(&target, &data, MK_CONTROL.0, over_busy, all), (DROPEFFECT_NONE.0, DROPEFFECT_NONE.0), "being worked on");
        assert!(inbox.take(0).is_empty(), "nothing dropped");
    }

    /// A drop goes where the drag last showed, not where the frames drawn
    /// since would send it: come in over a folder's item before a frame
    /// gathered it, the drag shows the panel's folder, and drops there
    /// (no move over it since); shown over sub, the listing changed under
    /// it (another folder there now), it drops into sub. Before, where the
    /// last frame had it, unseen (#604).
    #[test]
    fn a_drop_goes_where_the_drag_last_showed() {
        crate::shell::com_init();
        let (dir, from) = (Dir::new("drop_as_shown"), Dir::new("drop_as_shown_from"));
        let (sub, other) = (dir.0.join("sub"), dir.0.join("other"));
        for d in [&sub, &other] {
            std::fs::create_dir_all(d).unwrap();
        }
        std::fs::write(from.0.join("a.txt"), "a").unwrap();
        let ctx = egui::Context::default();
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &ctx);
        let panel = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 200.0));
        let row = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 20.0));
        let frame = |items: Vec<DropItem>| inbox.set_places(0, 1.0, [(panel, dir.0.as_path())].into_iter(), &dir.0, items);
        let (data, _) = Data::of(vec![from.0.join("a.txt")], None);
        let into = |inbox: &DropInbox| inbox.take(0).into_iter().map(|d| d.into).collect::<Vec<_>>();
        frame(Vec::new());
        test_step(&target, &data, Step::Enter(MK_CONTROL.0, (10, 10)), 7);
        frame(vec![item(row, &sub, false)]);
        test_step(&target, &data, Step::Drop(MK_CONTROL.0, (10, 10)), 7);
        assert_eq!(into(&inbox), [None], "into the panel's folder, as shown");
        frame(vec![item(row, &sub, false)]);
        test_step(&target, &data, Step::Enter(MK_CONTROL.0, (10, 10)), 7);
        frame(vec![item(row, &other, false)]);
        test_step(&target, &data, Step::Drop(MK_CONTROL.0, (10, 10)), 7);
        assert_eq!(into(&inbox), [Some(sub.clone())], "into sub, as shown");
    }

    /// 7-Zip's temporary files over a folder's item: into it, never linked
    /// to (#599), held as they drop; over the item of the folder 7-Zip
    /// names before the drop (the one it extracts them into), nothing, as
    /// over any item dragged (#604).
    #[test]
    fn the_drag_of_7zips_temporary_files_over_a_folders_item_shows_no_link() {
        crate::shell::com_init();
        let dir = Dir::new("drag_7z_item");
        let (seven, into) = (dir.0.join("7zE12345678"), dir.0.join("into"));
        std::fs::create_dir_all(&seven).unwrap();
        std::fs::create_dir_all(&into).unwrap();
        let ctx = egui::Context::default();
        let inbox = DropInbox::default();
        let target = test_target(&inbox, &ctx);
        let panel = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 200.0));
        let row = |y: f32| egui::Rect::from_min_size(egui::pos2(0.0, y), egui::vec2(200.0, 20.0));
        let frame = || inbox.set_places(0, 1.0, std::iter::once((panel, dir.0.as_path())), &dir.0, vec![item(row(0.0), &seven, false), item(row(20.0), &into, false)]);
        let (over_seven, over_into) = ((50, 10), (50, 30));
        let (data, _) = Data::of(vec![seven.clone()], Some(SEVEN_ZIP_TEMP | NAMES_ARE_PARENT));
        let all = (DROPEFFECT_COPY | DROPEFFECT_MOVE | DROPEFFECT_LINK).0;
        for (keys, at, effect, what) in [
            (MK_ALT, over_into, DROPEFFECT_MOVE, "Alt: as none"),
            (MK_CONTROL.0 | MK_SHIFT.0, over_into, DROPEFFECT_MOVE, "Ctrl+Shift: as none"),
            (MK_CONTROL.0, over_into, DROPEFFECT_COPY, "Ctrl"),
            (MK_CONTROL.0, over_seven, DROPEFFECT_NONE, "the folder it extracts into"),
        ] {
            frame();
            assert_eq!(test_drag(&target, &data, &[(keys, at)], all), [effect.0; 2], "{what}");
        }
        let temp = Dir::new("7zE_item");
        std::fs::write(temp.0.join("small.txt"), "small").unwrap();
        let (data, _) = Data::of(vec![temp.0.join("small.txt")], Some(SEVEN_ZIP_TEMP));
        frame();
        assert_eq!(test_drop(&target, &data, MK_ALT, over_into, (DROPEFFECT_COPY | DROPEFFECT_MOVE).0), (DROPEFFECT_MOVE.0, DROPEFFECT_COPY.0));
        let mut dropped = inbox.take(0);
        assert_eq!(dropped.len(), 1);
        let d = dropped.remove(0);
        assert_eq!((d.into.as_ref(), d.mods), (Some(&into), egui::Modifiers::NONE), "into it, as with no keys");
        let held = d.held.expect("held");
        assert_eq!(d.paths, [held.dir().join("small.txt")]);
        held.remove_now();
    }
}
