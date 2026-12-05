use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{ERROR_SUCCESS, S_OK};
use windows::Win32::Storage::FileSystem::GetFileAttributesW;
use windows::Win32::System::Com::{CLSIDFromString, CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Registry::{RegEnumKeyExW, RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ};
use windows::Win32::UI::Shell::{IShellIconOverlayIdentifier, ISIOI_ICONFILE, ISIOI_ICONINDEX};
use windows::Win32::UI::WindowsAndMessaging::{PrivateExtractIconsW, HICON};

use super::image::{icon_to_image, Image};
use crate::win::{open_key, wide, Owned};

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::com_init;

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
}
