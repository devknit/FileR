//! Keeps chosen shell extensions out of this process. Every COM class whose
//! in-process server is one of the listed DLLs gets a class object that
//! refuses to create instances, registered on each thread that talks to the
//! shell, so the shell skips the extension and never loads its DLL.
//!
//! Measured: registering on one thread is not enough -- the shell creates
//! extensions in the apartment of the calling thread, so each STA thread
//! that builds menus, icons or overlays registers for itself (`com_init`).

use std::cell::Cell;
use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::sync::OnceLock;

use windows::core::{implement, IUnknown, GUID, PCWSTR};
use windows::Win32::Foundation::{BOOL, CLASS_E_CLASSNOTAVAILABLE, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    CLSIDFromString, CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegGetValueW, RegOpenKeyExW, HKEY, HKEY_CLASSES_ROOT, KEY_READ, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};

#[implement(IClassFactory)]
struct Refuse;

impl IClassFactory_Impl for Refuse_Impl {
    fn CreateInstance(&self, _outer: Option<&IUnknown>, _iid: *const GUID, out: *mut *mut core::ffi::c_void) -> windows::core::Result<()> {
        if !out.is_null() {
            unsafe { *out = std::ptr::null_mut() };
        }
        Err(CLASS_E_CLASSNOTAVAILABLE.into())
    }

    fn LockServer(&self, _lock: BOOL) -> windows::core::Result<()> {
        Ok(())
    }
}

/// DLL file names to keep out, set once at startup (changes need a restart:
/// a loaded DLL cannot be taken out again).
static IGNORED: OnceLock<Vec<String>> = OnceLock::new();
/// The COM classes those DLLs serve, looked up on first use.
static CLASSES: OnceLock<Vec<(String, GUID)>> = OnceLock::new();

thread_local! {
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
}

/// Sets the DLLs to keep out and starts looking up their classes in the
/// background (a registry scan of ~0.3 s that should not delay startup).
pub fn configure(dlls: &[String]) {
    let list: Vec<String> = dlls.iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
    let any = !list.is_empty();
    let _ = IGNORED.set(list);
    if any {
        std::thread::spawn(|| {
            classes();
        });
    }
}

/// The classes of the ignored DLLs; the first caller scans, others wait.
fn classes() -> &'static Vec<(String, GUID)> {
    CLASSES.get_or_init(|| {
        let dlls = IGNORED.get().cloned().unwrap_or_default();
        classes_of(&dlls)
            .into_iter()
            .filter_map(|c| {
                let w = wide(&c);
                unsafe { CLSIDFromString(PCWSTR(w.as_ptr())) }.ok().map(|g| (c, g))
            })
            .collect()
    })
}

/// Classes kept out in this process (0 until a thread registered).
pub fn blocked_classes() -> usize {
    CLASSES.get().map_or(0, |c| c.len())
}

/// Called right after COM is initialized on a thread.
pub fn register_on_this_thread() {
    let Some(dlls) = IGNORED.get() else { return };
    if dlls.is_empty() || REGISTERED.with(|r| r.replace(true)) {
        return;
    }
    let classes = classes();
    let factory: IClassFactory = Refuse.into();
    for (_, clsid) in classes {
        // The registration lasts as long as the thread's apartment.
        let _ = unsafe { CoRegisterClassObject(clsid, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE) };
    }
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// CLSIDs (as "{...}") whose InprocServer32 file name is one of `dlls`
/// (compared case-insensitively, by file name only).
pub fn classes_of(dlls: &[String]) -> Vec<String> {
    let wanted: Vec<String> = dlls.iter().map(|d| d.trim().to_lowercase()).filter(|d| !d.is_empty()).collect();
    if wanted.is_empty() {
        return Vec::new();
    }
    let mut found = Vec::new();
    unsafe {
        let mut clsid_key = HKEY::default();
        if RegOpenKeyExW(HKEY_CLASSES_ROOT, PCWSTR(wide("CLSID").as_ptr()), 0, KEY_READ, &mut clsid_key) != ERROR_SUCCESS {
            return found;
        }
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let r = RegEnumKeyExW(clsid_key, index, windows::core::PWSTR(name.as_mut_ptr()), &mut len, None, windows::core::PWSTR::null(), None, None);
            if r != ERROR_SUCCESS {
                break;
            }
            index += 1;
            let clsid = String::from_utf16_lossy(&name[..len as usize]);
            let sub = wide(&format!("{clsid}\\InprocServer32"));
            let mut buf = [0u16; 520];
            let mut size = (buf.len() * 2) as u32;
            let ok = RegGetValueW(
                clsid_key,
                PCWSTR(sub.as_ptr()),
                PCWSTR::null(),
                RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
                None,
                Some(buf.as_mut_ptr() as *mut _),
                Some(&mut size),
            );
            if ok != ERROR_SUCCESS {
                continue;
            }
            let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let path = String::from_utf16_lossy(&buf[..n]);
            if wanted.iter().any(|w| *w == file_name(&path)) {
                found.push(clsid);
            }
        }
        let _ = RegCloseKey(clsid_key);
    }
    found
}

fn file_name(path: &str) -> String {
    path.trim_matches('"').rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

/// Paths of the DLLs loaded in this process that are not part of Windows
/// or FileR itself: the shell extensions (and the like) one may ignore.
pub fn loaded_third_party() -> Vec<String> {
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn K32EnumProcessModules(p: isize, mods: *mut isize, cb: u32, needed: *mut u32) -> i32;
        fn GetModuleFileNameW(m: isize, buf: *mut u16, n: u32) -> u32;
        fn GetCurrentProcess() -> isize;
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    let exe = std::env::current_exe().map(|p| p.to_string_lossy().to_lowercase()).unwrap_or_default();
    let mut mods = vec![0isize; 1024];
    let mut needed = 0u32;
    let ok = unsafe { K32EnumProcessModules(GetCurrentProcess(), mods.as_mut_ptr(), (mods.len() * 8) as u32, &mut needed) };
    if ok == 0 {
        return Vec::new();
    }
    let n = (needed as usize / 8).min(mods.len());
    let mut out: Vec<String> = mods[..n]
        .iter()
        .filter_map(|&m| {
            let mut buf = [0u16; 520];
            let len = unsafe { GetModuleFileNameW(m, buf.as_mut_ptr(), buf.len() as u32) } as usize;
            (len > 0).then(|| String::from_utf16_lossy(&buf[..len]))
        })
        .filter(|p| {
            let l = p.to_lowercase();
            !l.starts_with(&windir) && l != exe
        })
        .collect();
    out.sort_by_key(|p| file_name(p));
    out.dedup();
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_classes_of_a_system_dll() {
        // shell32.dll serves many classes on every Windows install.
        let c = super::classes_of(&["shell32.dll".to_string()]);
        assert!(!c.is_empty());
    }

    #[test]
    fn file_names_are_compared_without_folder_and_case() {
        assert_eq!(super::file_name(r#""C:\Program Files\X\Ext64.DLL""#), "ext64.dll");
    }
}
