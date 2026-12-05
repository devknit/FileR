//! Small helpers for the Win32 APIs: UTF-16 strings, and handles that are
//! freed when they go (`windows_core::Owned`, with what it lacks).

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{ERROR_SUCCESS, HGLOBAL};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Registry::{RegOpenKeyExW, HKEY, KEY_READ};
pub use windows_core::Owned;

/// `s` as a nul-terminated UTF-16 string, for the `W` functions.
pub fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain(Some(0)).collect()
}

/// The registry key `path` under `root`, opened for reading.
pub fn open_key(root: HKEY, path: &str) -> Option<Owned<HKEY>> {
    let mut k = HKEY::default();
    let w = wide(path);
    (unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), 0, KEY_READ, &mut k) } == ERROR_SUCCESS).then(|| unsafe { Owned::new(k) })
}

/// Movable global memory holding a copy of `bytes`.
pub fn global_from_bytes(bytes: &[u8]) -> Option<Owned<HGLOBAL>> {
    let h = unsafe { Owned::new(GlobalAlloc(GMEM_MOVEABLE, bytes.len()).ok()?) };
    let p = Locked::new(*h)?;
    unsafe { std::ptr::copy_nonoverlapping(bytes.as_ptr(), p.ptr() as *mut u8, bytes.len()) };
    drop(p);
    Some(h)
}

/// Gives up an owned handle to whoever takes it now (the clipboard, a data
/// object), so it is not freed here.
pub fn hand_over<T: windows_core::Free + Copy>(h: Owned<T>) -> T {
    let raw = *h;
    std::mem::forget(h);
    raw
}

/// Global memory locked for reading or writing, unlocked when dropped.
pub struct Locked {
    h: HGLOBAL,
    p: *mut core::ffi::c_void,
}

impl Locked {
    pub fn new(h: HGLOBAL) -> Option<Self> {
        if h.0.is_null() {
            return None;
        }
        let p = unsafe { GlobalLock(h) };
        (!p.is_null()).then_some(Self { h, p })
    }

    pub fn ptr(&self) -> *mut core::ffi::c_void {
        self.p
    }

    /// All of the memory, as bytes.
    pub fn bytes(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.p as *const u8, GlobalSize(self.h)) }
    }
}

impl Drop for Locked {
    fn drop(&mut self) {
        let _ = unsafe { GlobalUnlock(self.h) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wide_ends_with_a_nul() {
        assert_eq!(wide("ab"), vec![b'a' as u16, b'b' as u16, 0]);
        assert_eq!(wide(std::path::Path::new("C:\\")), vec![b'C' as u16, b':' as u16, b'\\' as u16, 0]);
    }

    #[test]
    fn global_memory_keeps_the_bytes() {
        let h = global_from_bytes(b"FileR").unwrap();
        let l = Locked::new(*h).unwrap();
        assert_eq!(&l.bytes()[..5], b"FileR");
    }
}
