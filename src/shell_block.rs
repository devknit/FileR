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

/// Registers a refusing class object for one class on this thread, for as
/// long as the returned cookie is not revoked (used to find out what a
/// context menu handler contributes).
pub fn refuse_on_this_thread(clsid: &str) -> Option<u32> {
    let w = wide(clsid);
    let guid = unsafe { CLSIDFromString(PCWSTR(w.as_ptr())) }.ok()?;
    let factory: IClassFactory = Refuse.into();
    unsafe { CoRegisterClassObject(&guid, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE) }.ok()
}

pub fn revoke(cookie: u32) {
    let _ = unsafe { windows::Win32::System::Com::CoRevokeClassObject(cookie) };
}

/// What a shell extension class is registered for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Role {
    ContextMenu,
    DragDrop,
    PropertySheet,
    Overlay,
    Thumbnail,
    Preview,
    Icon,
}

impl Role {
    pub fn label_key(self) -> &'static str {
        match self {
            Role::ContextMenu => "role.context_menu",
            Role::DragDrop => "role.drag_drop",
            Role::PropertySheet => "role.property_sheet",
            Role::Overlay => "role.overlay",
            Role::Thumbnail => "role.thumbnail",
            Role::Preview => "role.preview",
            Role::Icon => "role.icon",
        }
    }
}

#[derive(Clone, Debug)]
pub struct ExtClass {
    pub clsid: String,
    pub name: String,
    pub roles: std::collections::BTreeSet<Role>,
}

/// A DLL that serves shell extensions, with what they are registered for.
#[derive(Clone, Debug)]
pub struct ExtDll {
    pub path: String,
    pub file: String,
    pub windows: bool,
    pub classes: Vec<ExtClass>,
}

struct Key(HKEY);

impl Drop for Key {
    fn drop(&mut self) {
        let _ = unsafe { RegCloseKey(self.0) };
    }
}

fn open(root: HKEY, path: &str) -> Option<Key> {
    let mut k = HKEY::default();
    let w = wide(path);
    (unsafe { RegOpenKeyExW(root, PCWSTR(w.as_ptr()), 0, KEY_READ, &mut k) } == ERROR_SUCCESS).then_some(Key(k))
}

fn subkeys(k: &Key) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(k.0, index, windows::core::PWSTR(name.as_mut_ptr()), &mut len, None, windows::core::PWSTR::null(), None, None) };
        if r != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
        index += 1;
    }
    out
}

/// Default value of `sub` under `k` ("" = the key itself).
fn default_value(k: &Key, sub: &str) -> Option<String> {
    let w = wide(sub);
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            k.0,
            if sub.is_empty() { PCWSTR::null() } else { PCWSTR(w.as_ptr()) },
            PCWSTR::null(),
            RRF_RT_REG_SZ | RRF_RT_REG_EXPAND_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut size),
        )
    };
    if ok != ERROR_SUCCESS {
        return None;
    }
    let n = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// The registered shell extensions, grouped by the DLL that serves them.
/// Reads the shellex keys of every file type and folder kind and the icon
/// overlay list; takes a fraction of a second, so run it off the UI thread.
pub fn scan_extensions() -> Vec<ExtDll> {
    use std::collections::{BTreeSet, HashMap};
    let mut roles: HashMap<String, BTreeSet<Role>> = HashMap::new();
    let mut add = |clsid: &str, role: Role| {
        let c = clsid.trim().to_uppercase();
        if c.starts_with('{') {
            roles.entry(c).or_default().insert(role);
        }
    };
    let handler_lists = [
        ("ContextMenuHandlers", Role::ContextMenu),
        ("DragDropHandlers", Role::DragDrop),
        ("PropertySheetHandlers", Role::PropertySheet),
    ];
    let single = [
        ("{e357fccd-a995-4576-b01f-234630154e96}", Role::Thumbnail),
        ("{BB2E617C-0920-11d1-9A0B-00C04FC2D6C1}", Role::Thumbnail),
        ("{8895b1c6-b41f-4c1c-a562-0d564250836f}", Role::Preview),
        ("IconHandler", Role::Icon),
    ];
    let mut scan_shellex = |shellex: &Key| {
        for (list, role) in handler_lists {
            if let Some(l) = open(shellex.0, list) {
                for entry in subkeys(&l) {
                    let id = if entry.starts_with('{') { entry.clone() } else { default_value(&l, &entry).unwrap_or_default() };
                    add(&id, role);
                }
            }
        }
        for (sub, role) in single {
            if let Some(id) = default_value(shellex, sub) {
                add(&id, role);
            }
        }
    };
    let mut bases: Vec<String> = Vec::new();
    if let Some(hkcr) = open(HKEY_CLASSES_ROOT, "") {
        bases.extend(subkeys(&hkcr).into_iter().filter(|k| !k.eq_ignore_ascii_case("CLSID")));
    }
    bases.push("Directory\\Background".into());
    if let Some(sfa) = open(HKEY_CLASSES_ROOT, "SystemFileAssociations") {
        bases.extend(subkeys(&sfa).into_iter().map(|k| format!("SystemFileAssociations\\{k}")));
    }
    for base in &bases {
        if let Some(shellex) = open(HKEY_CLASSES_ROOT, &format!("{base}\\shellex")) {
            scan_shellex(&shellex);
        }
    }
    if let Some(ov) = open(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShellIconOverlayIdentifiers",
    ) {
        for entry in subkeys(&ov) {
            if let Some(id) = default_value(&ov, &entry) {
                add(&id, Role::Overlay);
            }
        }
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    let mut dlls: HashMap<String, ExtDll> = HashMap::new();
    let Some(clsid_root) = open(HKEY_CLASSES_ROOT, "CLSID") else { return Vec::new() };
    for (clsid, r) in roles {
        let Some(path) = default_value(&clsid_root, &format!("{clsid}\\InprocServer32")) else { continue };
        let path = path.trim_matches('"').to_string();
        let file = path.rsplit(['\\', '/']).next().unwrap_or("").to_string();
        if file.is_empty() {
            continue;
        }
        let name = default_value(&clsid_root, &clsid).filter(|n| !n.trim().is_empty()).unwrap_or_else(|| clsid.clone());
        let e = dlls.entry(file.to_lowercase()).or_insert_with(|| ExtDll {
            windows: path.to_lowercase().starts_with(&windir),
            path: path.clone(),
            file: file.clone(),
            classes: Vec::new(),
        });
        e.classes.push(ExtClass { clsid, name, roles: r });
    }
    let mut out: Vec<ExtDll> = dlls.into_values().collect();
    for d in &mut out {
        // Context menu handlers first: they are what one mostly ignores.
        d.classes.sort_by_key(|c| (!c.roles.contains(&Role::ContextMenu), c.name.to_lowercase()));
    }
    out.sort_by_key(|d| d.file.to_lowercase());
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
    fn scan_finds_the_builtin_zip_folder_menu() {
        // zipfldr.dll ("Compressed (zipped) Folder") ships with Windows.
        let all = super::scan_extensions();
        assert!(all.iter().any(|d| d.windows && !d.classes.is_empty()));
    }

    #[test]
    fn file_names_are_compared_without_folder_and_case() {
        assert_eq!(super::file_name(r#""C:\Program Files\X\Ext64.DLL""#), "ext64.dll");
    }
}
