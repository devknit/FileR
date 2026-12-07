//! Keeps chosen shell extensions out of this process. Every COM class whose
//! in-process server is one of the listed DLLs gets a class object that
//! refuses to create instances, registered on each thread that talks to the
//! shell, so the shell skips the extension and never loads its DLL.
//!
//! Measured: registering on one thread is not enough -- the shell creates
//! extensions in the apartment of the calling thread, so each STA thread
//! that builds menus, icons or overlays registers for itself (`com_init`).

use std::cell::Cell;
use std::sync::{Mutex, OnceLock};

use windows::core::{implement, IUnknown, GUID, PCWSTR};
use windows::Win32::Foundation::{BOOL, CLASS_E_CLASSNOTAVAILABLE, ERROR_SUCCESS};
use windows::Win32::System::Com::{
    CLSIDFromString, CoRegisterClassObject, IClassFactory, IClassFactory_Impl, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE,
};
use windows::Win32::System::Registry::{
    RegEnumKeyExW, RegGetValueW, HKEY, HKEY_CLASSES_ROOT, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, RRF_RT_REG_EXPAND_SZ,
    RRF_RT_REG_SZ,
};

use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetWindowLongPtrW, PostMessageW, RegisterClassW, SetWindowLongPtrW, GWLP_USERDATA, HWND_MESSAGE,
    WM_APP, WNDCLASSW,
};

use crate::win::{open_key, wide, Owned};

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

/// The DLLs kept out and the classes they serve: one for the process
/// (`BLOCK`); tests make their own.
struct Block {
    /// DLL file names to keep out, set once at startup (changes need a restart:
    /// a loaded DLL cannot be taken out again), and whether the user listed
    /// none of them: then the only one is Work Folders' extension, kept out
    /// automatically, whose classes are known (`work_folders_classes`), so
    /// HKCR\CLSID is not scanned (#532). Set together, for a thread looking
    /// the classes up to see both.
    ignored: OnceLock<(Vec<String>, bool)>,
    /// The COM classes those DLLs serve, looked up on first use.
    classes: OnceLock<Vec<(String, GUID)>>,
    /// Looks up the classes of the DLLs (`classes_of`).
    scan: fn(&[String]) -> Vec<String>,
    /// The thread that set the DLLs (the UI thread). It does not wait for
    /// the lookup (#405): it registers once the lookup is done, from its
    /// message loop.
    ui_thread: OnceLock<std::thread::ThreadId>,
    /// Message-only windows of threads to register once the lookup is done.
    waiting: Mutex<Vec<isize>>,
}

static BLOCK: Block = Block::new(classes_of);

thread_local! {
    static REGISTERED: Cell<bool> = const { Cell::new(false) };
}

/// Windows' Work Folders extension. Every time the shell creates its
/// context menu handler, the handler starts a thread that never ends (#3).
/// Where Work Folders is not set up the handler adds nothing to any menu
/// (its `Initialize` fails), so there it is kept out unless the user loads
/// it anyway.
pub const WORK_FOLDERS: &str = "WorkFoldersShell.dll";

/// Work Folders' context menu handler, the class that starts the threads.
const WORK_FOLDERS_MENU: &str = "{E61BF828-5E63-4287-BEF1-60B1A4FDE0E3}";
/// The classes WorkFoldersShell.dll serves (10.0.26100, where each of these
/// CLSIDs is in the DLL itself and no other class is registered for it):
/// the context menu handler, the sync status provider for Explorer, and the
/// maintenance and logon tasks.
const WORK_FOLDERS_CLASSES: [&str; 4] = [
    WORK_FOLDERS_MENU,
    "{22AF56E3-F2E0-4A7E-AA0C-6B226EF5ABF8}",
    "{63260BCE-A3FB-4A34-AA51-D4D8E877B62B}",
    "{97D47D56-3777-49FB-8E8F-90D7E30E1A1E}",
];
/// The keys (under HKEY_CLASSES_ROOT) that register Work Folders' context
/// menu handler with the shell, each naming its CLSID.
const WORK_FOLDERS_MENU_KEYS: [&str; 3] = [
    r"*\shellex\ContextMenuHandlers\WorkFolders",
    r"Directory\shellex\ContextMenuHandlers\WorkFolders",
    r"Directory\Background\shellex\ContextMenuHandlers\WorkFolders",
];

/// The user's Work Folders partnerships, a subkey each, written by the Work
/// Folders service. WorkFoldersShell.dll itself looks here first and takes
/// Work Folders as not set up when there is no subkey.
const WORK_FOLDERS_PARTNERSHIPS: &str = r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\WorkFolders\Partnership";
/// Group Policy that sets Work Folders up (possibly after FileR started).
const WORK_FOLDERS_POLICY: &str = r"Software\Policies\Microsoft\Windows\WorkFolders";

/// Whether Work Folders' extension is kept out here unless the user loads
/// it: it is installed and Work Folders is not set up (`configure`).
static WORK_FOLDERS_UNUSED: OnceLock<bool> = OnceLock::new();

/// Sets the DLLs to keep out (those the user `listed`, and `automatic`'s)
/// and starts looking up their classes in the background (a registry scan
/// of ~0.3 s that should not delay startup; with nothing listed, a few keys
/// of Work Folders' classes instead). Called on the UI thread, which then
/// does not wait for the lookup.
pub fn configure(listed: &[String], load_work_folders: bool) {
    let unused = *WORK_FOLDERS_UNUSED.get_or_init(|| work_folders_unused_in(&system_folder(), HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE));
    BLOCK.configure(&kept_out(listed, load_work_folders, unused), none_listed(listed));
}

/// Whether the user listed no DLL (blank entries are none).
fn none_listed(listed: &[String]) -> bool {
    listed.iter().all(|d| d.trim().is_empty())
}

/// Whether Work Folders' extension is kept out in this FileR unless the
/// user loads it (looked up when FileR started; false before, as in tests).
pub fn work_folders_unused() -> bool {
    WORK_FOLDERS_UNUSED.get().copied().unwrap_or(false)
}

/// The DLLs to keep out: those the user listed, and `automatic`'s.
fn kept_out(listed: &[String], load_work_folders: bool, work_folders_unused: bool) -> Vec<String> {
    let mut dlls = listed.to_vec();
    dlls.extend(automatic(listed, load_work_folders, work_folders_unused).map(str::to_string));
    dlls
}

/// What is kept out on top of what the user listed: Work Folders'
/// extension where it is installed and Work Folders is not set up
/// (`work_folders_unused`), unless the user loads it anyway or lists it
/// already.
pub fn automatic(listed: &[String], load_work_folders: bool, work_folders_unused: bool) -> Option<&'static str> {
    let listed_already = listed.iter().any(|d| d.trim().eq_ignore_ascii_case(WORK_FOLDERS));
    (!load_work_folders && work_folders_unused && !listed_already).then_some(WORK_FOLDERS)
}

/// Windows' System32 folder.
fn system_folder() -> std::path::PathBuf {
    let root = std::env::var_os("SystemRoot").or_else(|| std::env::var_os("WINDIR")).unwrap_or_else(|| "C:\\Windows".into());
    std::path::Path::new(&root).join("System32")
}

/// Whether Work Folders' extension is installed (in `system`) where Work
/// Folders is not set up. Where it is not installed (Windows Server...)
/// nothing is kept out, and the classes are not looked up for it.
fn work_folders_unused_in(system: &std::path::Path, user: HKEY, machine: HKEY) -> bool {
    system.join(WORK_FOLDERS).is_file() && !work_folders_set_up(user, machine)
}

/// Whether Work Folders is set up for this user, from the registry alone
/// (no call to the Work Folders service, nothing over the network): a
/// partnership is registered, or Group Policy sets Work Folders up. `user`
/// and `machine` are HKEY_CURRENT_USER and HKEY_LOCAL_MACHINE (tests pass
/// hives of their own).
fn work_folders_set_up(user: HKEY, machine: HKEY) -> bool {
    let partnership = open_key(user, WORK_FOLDERS_PARTNERSHIPS).is_some_and(|k| !subkeys(*k).is_empty());
    partnership || open_key(user, WORK_FOLDERS_POLICY).is_some() || open_key(machine, WORK_FOLDERS_POLICY).is_some()
}

/// Classes kept out in this process (0 until a thread registered).
pub fn blocked_classes() -> usize {
    BLOCK.classes.get().map_or(0, |c| c.len())
}

/// Called right after COM is initialized on a thread.
pub fn register_on_this_thread() {
    BLOCK.register_on_this_thread();
}

impl Block {
    const fn new(scan: fn(&[String]) -> Vec<String>) -> Self {
        Block {
            ignored: OnceLock::new(),
            classes: OnceLock::new(),
            scan,
            ui_thread: OnceLock::new(),
            waiting: Mutex::new(Vec::new()),
        }
    }

    /// `none_listed`: the user listed none of `dlls` (`none_listed`), they
    /// are `automatic`'s.
    fn configure(&'static self, dlls: &[String], none_listed: bool) {
        let list: Vec<String> = dlls.iter().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).collect();
        let any = !list.is_empty();
        let _ = self.ignored.set((list, none_listed));
        let _ = self.ui_thread.set(std::thread::current().id());
        if any {
            std::thread::spawn(move || {
                self.classes();
                // After the lookup is set: a thread that found it not done
                // under the lock is in the list by now.
                for hwnd in std::mem::take(&mut *self.waiting.lock().unwrap_or_else(|e| e.into_inner())) {
                    unsafe { PostMessageW(hwnd as HWND, WM_APP, 0, 0) };
                }
            });
        }
    }

    /// The classes of the ignored DLLs; the first caller looks them up,
    /// others wait.
    fn classes(&self) -> &Vec<(String, GUID)> {
        self.classes.get_or_init(|| {
            let (dlls, none_listed) = self.ignored.get().cloned().unwrap_or_default();
            let known = if none_listed { work_folders_classes(&dlls, HKEY_CLASSES_ROOT) } else { None };
            known
                .unwrap_or_else(|| (self.scan)(&dlls))
                .into_iter()
                .filter_map(|c| {
                    let w = wide(&c);
                    unsafe { CLSIDFromString(PCWSTR(w.as_ptr())) }.ok().map(|g| (c, g))
                })
                .collect()
        })
    }

    fn register_on_this_thread(&'static self) {
        let Some((dlls, _)) = self.ignored.get() else { return };
        if dlls.is_empty() || REGISTERED.with(|r| r.replace(true)) {
            return;
        }
        if self.ui_thread.get() == Some(&std::thread::current().id()) {
            let mut waiting = self.waiting.lock().unwrap_or_else(|e| e.into_inner());
            if self.classes.get().is_none() {
                if let Some(hwnd) = self.wake_window() {
                    waiting.push(hwnd);
                    return;
                }
            }
        }
        register(self.classes());
    }

    /// A message-only window of this thread that registers the classes
    /// when the lookup posts it `WM_APP`, then closes.
    fn wake_window(&'static self) -> Option<isize> {
        static CLASS: OnceLock<bool> = OnceLock::new();
        let name = wide("FileR.ShellBlockWake");
        let registered = *CLASS.get_or_init(|| unsafe {
            let class = WNDCLASSW { lpfnWndProc: Some(wake_proc), lpszClassName: name.as_ptr(), ..std::mem::zeroed() };
            RegisterClassW(&class) != 0
        });
        if !registered {
            return None;
        }
        unsafe {
            let hwnd = CreateWindowExW(0, name.as_ptr(), std::ptr::null(), 0, 0, 0, 0, 0, HWND_MESSAGE, std::ptr::null_mut(), std::ptr::null_mut(), std::ptr::null());
            if hwnd.is_null() {
                return None;
            }
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, self as *const Block as isize);
            Some(hwnd as isize)
        }
    }
}

unsafe extern "system" fn wake_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_APP {
        let block = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const Block;
        if let Some(classes) = block.as_ref().and_then(|b| b.classes.get()) {
            register(classes);
            DestroyWindow(hwnd);
        }
        return 0;
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Keeps `classes` out of this thread's apartment.
fn register(classes: &[(String, GUID)]) {
    let factory: IClassFactory = Refuse.into();
    for (_, clsid) in classes {
        // The registration lasts as long as the thread's apartment.
        let _ = unsafe { CoRegisterClassObject(clsid, &factory, CLSCTX_INPROC_SERVER, REGCLS_MULTIPLEUSE) };
    }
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
        let Some(clsid_key) = open_key(HKEY_CLASSES_ROOT, "CLSID") else {
            return found;
        };
        let mut index = 0u32;
        loop {
            let mut name = [0u16; 256];
            let mut len = name.len() as u32;
            let r = RegEnumKeyExW(*clsid_key, index, windows::core::PWSTR(name.as_mut_ptr()), &mut len, None, windows::core::PWSTR::null(), None, None);
            if r != ERROR_SUCCESS {
                break;
            }
            index += 1;
            let clsid = String::from_utf16_lossy(&name[..len as usize]);
            let sub = wide(format!("{clsid}\\InprocServer32"));
            let mut buf = [0u16; 520];
            let mut size = (buf.len() * 2) as u32;
            let ok = RegGetValueW(
                *clsid_key,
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
    }
    found
}

fn file_name(path: &str) -> String {
    path.trim_matches('"').rsplit(['\\', '/']).next().unwrap_or("").to_lowercase()
}

/// The classes of `dlls` when it is just Work Folders' extension, without
/// scanning HKCR\CLSID: those of `WORK_FOLDERS_CLASSES` whose InprocServer32
/// is that DLL here. None, for the scan to find them, where its context menu
/// handler is not one of them, or a key registering the handler with the
/// shell (`WORK_FOLDERS_MENU_KEYS`, those there) names another class (the
/// handler under another CLSID in another version of Windows...). `root` is
/// HKEY_CLASSES_ROOT (tests pass a hive of their own).
fn work_folders_classes(dlls: &[String], root: HKEY) -> Option<Vec<String>> {
    if !matches!(dlls, [d] if d.trim().eq_ignore_ascii_case(WORK_FOLDERS)) {
        return None;
    }
    let clsid_key = open_key(root, "CLSID")?;
    let wanted = WORK_FOLDERS.to_lowercase();
    let served: Vec<String> = WORK_FOLDERS_CLASSES
        .iter()
        .filter(|c| default_value(&clsid_key, &format!("{c}\\InprocServer32")).is_some_and(|p| file_name(&p) == wanted))
        .map(|c| c.to_string())
        .collect();
    let kept_out = |c: String| served.iter().any(|s| s.eq_ignore_ascii_case(c.trim()));
    let menus_kept_out = WORK_FOLDERS_MENU_KEYS.iter().all(|k| open_key(root, k).and_then(|k| default_value(&k, "")).is_none_or(kept_out));
    (served.iter().any(|c| c == WORK_FOLDERS_MENU) && menus_kept_out).then_some(served)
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

fn subkeys(k: HKEY) -> Vec<String> {
    let mut out = Vec::new();
    let mut index = 0u32;
    loop {
        let mut name = [0u16; 512];
        let mut len = name.len() as u32;
        let r = unsafe { RegEnumKeyExW(k, index, windows::core::PWSTR(name.as_mut_ptr()), &mut len, None, windows::core::PWSTR::null(), None, None) };
        if r != ERROR_SUCCESS {
            break;
        }
        out.push(String::from_utf16_lossy(&name[..len as usize]));
        index += 1;
    }
    out
}

/// Default value of `sub` under `k` ("" = the key itself).
fn default_value(k: &Owned<HKEY>, sub: &str) -> Option<String> {
    let w = wide(sub);
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let ok = unsafe {
        RegGetValueW(
            **k,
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
    let mut scan_shellex = |shellex: &Owned<HKEY>| {
        for (list, role) in handler_lists {
            if let Some(l) = open_key(**shellex, list) {
                for entry in subkeys(*l) {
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
    bases.extend(subkeys(HKEY_CLASSES_ROOT).into_iter().filter(|k| !k.eq_ignore_ascii_case("CLSID")));
    bases.push("Directory\\Background".into());
    if let Some(sfa) = open_key(HKEY_CLASSES_ROOT, "SystemFileAssociations") {
        bases.extend(subkeys(*sfa).into_iter().map(|k| format!("SystemFileAssociations\\{k}")));
    }
    for base in &bases {
        if let Some(shellex) = open_key(HKEY_CLASSES_ROOT, &format!("{base}\\shellex")) {
            scan_shellex(&shellex);
        }
    }
    if let Some(ov) = open_key(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        "SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Explorer\\ShellIconOverlayIdentifiers",
    ) {
        for entry in subkeys(*ov) {
            if let Some(id) = default_value(&ov, &entry) {
                add(&id, Role::Overlay);
            }
        }
    }
    let windir = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".into()).to_lowercase();
    let mut dlls: HashMap<String, ExtDll> = HashMap::new();
    let Some(clsid_root) = open_key(HKEY_CLASSES_ROOT, "CLSID") else { return Vec::new() };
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

    /// A registry hive of its own, in a file under the temp folder (the
    /// user's registry is never touched); unloaded and removed on drop.
    struct Hive {
        key: windows_sys::Win32::System::Registry::HKEY,
        dir: std::path::PathBuf,
    }

    impl Hive {
        fn new(name: &str) -> Hive {
            use windows_sys::Win32::System::Registry::{RegLoadAppKeyW, KEY_ALL_ACCESS};
            let dir = std::env::temp_dir().join(format!("filer_hive_{name}_{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let file = super::wide(dir.join("hive.dat"));
            let mut key = std::ptr::null_mut();
            assert_eq!(unsafe { RegLoadAppKeyW(file.as_ptr(), &mut key, KEY_ALL_ACCESS, 0, 0) }, 0);
            Hive { key, dir }
        }

        fn add(&self, path: &str) {
            use windows_sys::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, KEY_ALL_ACCESS, REG_OPTION_NON_VOLATILE};
            let w = super::wide(path);
            let mut k = std::ptr::null_mut();
            let r = unsafe { RegCreateKeyExW(self.key, w.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_ALL_ACCESS, std::ptr::null(), &mut k, std::ptr::null_mut()) };
            assert_eq!(r, 0, "{path}");
            unsafe { RegCloseKey(k) };
        }

        /// Sets the default value of `path` (made if missing), of `kind`
        /// (REG_SZ, REG_EXPAND_SZ).
        fn set(&self, path: &str, kind: u32, value: &str) {
            use windows_sys::Win32::System::Registry::RegSetKeyValueW;
            let (w, v) = (super::wide(path), super::wide(value));
            let r = unsafe { RegSetKeyValueW(self.key, w.as_ptr(), std::ptr::null(), kind, v.as_ptr() as *const _, (v.len() * 2) as u32) };
            assert_eq!(r, 0, "{path}");
        }

        fn root(&self) -> super::HKEY {
            super::HKEY(self.key)
        }
    }

    impl Drop for Hive {
        fn drop(&mut self) {
            unsafe { windows_sys::Win32::System::Registry::RegCloseKey(self.key) };
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    #[test]
    fn work_folders_is_set_up_with_a_partnership_or_a_policy() {
        let (user, machine) = (Hive::new("user"), Hive::new("machine"));
        let set_up = || super::work_folders_set_up(user.root(), machine.root());
        assert!(!set_up());
        // As on a PC where it was never set up: the key, empty.
        user.add(r"Software\Classes\Local Settings\Software\Microsoft\Windows\CurrentVersion\WorkFolders");
        assert!(!set_up());
        // No partnership in it (WorkFoldersShell.dll takes this as not set up).
        user.add(super::WORK_FOLDERS_PARTNERSHIPS);
        assert!(!set_up());
        user.add(&format!(r"{}\Microsoft.SyncShare.UserData", super::WORK_FOLDERS_PARTNERSHIPS));
        assert!(set_up());

        let (user, machine) = (Hive::new("user_policy"), Hive::new("machine_policy"));
        user.add(super::WORK_FOLDERS_POLICY);
        assert!(super::work_folders_set_up(user.root(), machine.root()));
        let (user, machine) = (Hive::new("user_none"), Hive::new("machine_only"));
        machine.add(super::WORK_FOLDERS_POLICY);
        assert!(super::work_folders_set_up(user.root(), machine.root()));
    }

    #[test]
    fn work_folders_is_unused_only_where_its_extension_is_installed_and_it_is_not_set_up() {
        let system = std::env::temp_dir().join(format!("filer_system32_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&system);
        std::fs::create_dir_all(&system).unwrap();
        let (user, machine) = (Hive::new("user_installed"), Hive::new("machine_installed"));
        let unused = || super::work_folders_unused_in(&system, user.root(), machine.root());
        // Not installed (Windows Server...): nothing to keep out.
        assert!(!unused());
        std::fs::write(system.join(super::WORK_FOLDERS), b"").unwrap();
        assert!(unused());
        user.add(&format!(r"{}\Microsoft.SyncShare.UserData", super::WORK_FOLDERS_PARTNERSHIPS));
        assert!(!unused());
        let _ = std::fs::remove_dir_all(&system);
    }

    #[test]
    fn work_folders_is_kept_out_where_it_is_unused_unless_loaded() {
        let listed = vec!["Example64.dll".to_string()];
        let o = crate::settings::Options::default();
        assert_eq!(super::kept_out(&listed, o.load_work_folders_extension, true), ["Example64.dll", super::WORK_FOLDERS]);
        // Set up, or not installed.
        assert_eq!(super::kept_out(&listed, o.load_work_folders_extension, false), ["Example64.dll"]);
        assert_eq!(super::kept_out(&listed, true, true), ["Example64.dll"]);
        // Listed by the user already (in any case): once.
        let listed = vec![" workfoldersshell.DLL".to_string()];
        assert_eq!(super::kept_out(&listed, false, true), [" workfoldersshell.DLL"]);
        assert_eq!(super::automatic(&listed, false, true), None);
    }

    #[test]
    fn none_is_listed_with_no_entries_or_blank_ones_only() {
        let none = |l: &[&str]| super::none_listed(&l.iter().map(|d| d.to_string()).collect::<Vec<_>>());
        assert!(none(&[]));
        assert!(none(&["", "  ", "\t"]));
        assert!(!none(&["Example64.dll"]));
        assert!(!none(&[" ", "Example64.dll"]));
        assert!(!none(&[super::WORK_FOLDERS]));
    }

    #[test]
    fn work_folders_classes_are_known_where_its_menu_handler_is_registered_for_it() {
        use windows_sys::Win32::System::Registry::{REG_EXPAND_SZ, REG_SZ};
        let classes = Hive::new("classes");
        let known = |dlls: &[&str]| super::work_folders_classes(&dlls.iter().map(|d| d.to_string()).collect::<Vec<_>>(), classes.root());
        let server = |c: &str| format!(r"CLSID\{c}\InprocServer32");
        let wf = [super::WORK_FOLDERS];
        assert_eq!(known(&wf), None);
        // Its context menu handler is not registered (as such): looked up by
        // the scan.
        for c in &super::WORK_FOLDERS_CLASSES[1..] {
            classes.set(&server(&c.to_lowercase()), REG_SZ, r"C:\Windows\System32\WorkFoldersShell.dll");
        }
        assert_eq!(known(&wf), None);
        classes.set(&server(super::WORK_FOLDERS_MENU), REG_SZ, r"C:\Other\Other.dll");
        assert_eq!(known(&wf), None);
        // As Windows registers it, and in other forms the scan takes too.
        classes.set(&server(super::WORK_FOLDERS_MENU), REG_SZ, r"C:\Windows\System32\WorkfoldersShell.dll");
        assert_eq!(known(&wf), Some(super::WORK_FOLDERS_CLASSES.map(String::from).to_vec()));
        classes.set(&server(super::WORK_FOLDERS_MENU), REG_EXPAND_SZ, r#""%SystemRoot%\system32\WorkFoldersShell.dll""#);
        assert_eq!(known(&wf), Some(super::WORK_FOLDERS_CLASSES.map(String::from).to_vec()));
        // The keys registering its context menu handler with the shell name
        // it (in any case; those missing are not looked at)...
        for k in super::WORK_FOLDERS_MENU_KEYS {
            classes.set(k, REG_SZ, &super::WORK_FOLDERS_MENU.to_lowercase());
        }
        assert_eq!(known(&wf), Some(super::WORK_FOLDERS_CLASSES.map(String::from).to_vec()));
        // ...but one naming a class not known (the handler under another
        // CLSID in another version of Windows): looked up by the scan.
        classes.set(super::WORK_FOLDERS_MENU_KEYS[2], REG_SZ, "{00000000-0000-0000-0000-000000000532}");
        assert_eq!(known(&wf), None);
        classes.set(super::WORK_FOLDERS_MENU_KEYS[2], REG_SZ, super::WORK_FOLDERS_MENU);
        assert_eq!(known(&wf), Some(super::WORK_FOLDERS_CLASSES.map(String::from).to_vec()));
        // A class served by another DLL here is not kept out.
        classes.set(&server(super::WORK_FOLDERS_CLASSES[3]), REG_SZ, r"C:\Other\Other.dll");
        assert_eq!(known(&wf), Some(super::WORK_FOLDERS_CLASSES[..3].iter().map(|c| c.to_string()).collect()));
        assert_eq!(known(&[" workfoldersshell.DLL"]).map(|c| c.len()), Some(3));
        // Nor is the handler the shell is given then: looked up by the scan.
        classes.set(super::WORK_FOLDERS_MENU_KEYS[0], REG_SZ, super::WORK_FOLDERS_CLASSES[3]);
        assert_eq!(known(&wf), None);
        classes.set(super::WORK_FOLDERS_MENU_KEYS[0], REG_SZ, super::WORK_FOLDERS_MENU);
        assert_eq!(known(&wf).map(|c| c.len()), Some(3));
        // Other DLLs: looked up by the scan.
        assert_eq!(known(&[]), None);
        assert_eq!(known(&["zipfldr.dll"]), None);
        assert_eq!(known(&["zipfldr.dll", super::WORK_FOLDERS]), None);
    }

    /// Scans for `Block`s of the test below, counted.
    static SCANS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

    fn counted_scan(dlls: &[String]) -> Vec<String> {
        SCANS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        super::classes_of(dlls)
    }

    /// The CLSIDs of `classes`, in one case and order.
    fn sorted(classes: impl IntoIterator<Item = String>) -> Vec<String> {
        let mut c: Vec<String> = classes.into_iter().map(|c| c.to_uppercase()).collect();
        c.sort();
        c
    }

    #[test]
    fn with_nothing_listed_work_folders_is_kept_out_without_scanning_the_classes() {
        use std::sync::atomic::Ordering::SeqCst;
        static AUTOMATIC: super::Block = super::Block::new(counted_scan);
        static LISTED: super::Block = super::Block::new(counted_scan);
        static LISTED_ALONE: super::Block = super::Block::new(counted_scan);
        let served = super::classes_of(&[super::WORK_FOLDERS.to_string()]);
        if !served.iter().any(|c| c.eq_ignore_ascii_case(super::WORK_FOLDERS_MENU)) {
            eprintln!("Work Folders' context menu handler is not registered here: nothing to keep out");
            return;
        }
        let _guard = crate::test_lock();
        // Kept out automatically, the user listing nothing (#532).
        AUTOMATIC.configure(&[super::WORK_FOLDERS.to_string()], true);
        let refused = std::thread::spawn(|| {
            crate::shell::com_init();
            AUTOMATIC.register_on_this_thread();
            work_folders_menu_refused()
        });
        assert!(refused.join().unwrap());
        assert_eq!(SCANS.load(SeqCst), 0, "HKCR\\CLSID was scanned");
        // Classes the scan finds (#3), its context menu handler among them.
        // One only the scan finds (another version of Windows) is told, not
        // failed on.
        let known = sorted(AUTOMATIC.classes().iter().map(|(c, _)| c.clone()));
        let scanned = sorted(served.clone());
        assert!(known.iter().all(|c| scanned.contains(c)), "{known:?} not all in {scanned:?}");
        assert!(known.contains(&super::WORK_FOLDERS_MENU.to_string()));
        for c in scanned.iter().filter(|c| !known.contains(c)) {
            eprintln!("{c} serves Work Folders' extension here, but is not one of its known classes");
        }
        // With anything listed, the scan finds them all, as before.
        LISTED.configure(&["zipfldr.dll".to_string(), super::WORK_FOLDERS.to_string()], false);
        let kept = sorted(LISTED.classes().iter().map(|(c, _)| c.clone()));
        assert_eq!(SCANS.load(SeqCst), 1);
        assert!(sorted(served.clone()).iter().all(|c| kept.contains(c)));
        assert!(kept.contains(&"{E88DCCE0-B7B3-11D1-A9F0-00AA0060FA31}".to_string()));
        // Also when the user lists it alone.
        LISTED_ALONE.configure(&[" workfoldersshell.DLL".to_string()], false);
        assert_eq!(sorted(LISTED_ALONE.classes().iter().map(|(c, _)| c.clone())), sorted(served));
        assert_eq!(SCANS.load(SeqCst), 2);
    }

    /// Whether this thread is refused Work Folders' context menu handler,
    /// whose every instance starts a thread that never ends (#3).
    fn work_folders_menu_refused() -> bool {
        use windows::Win32::System::Com::CoCreateInstance;
        let clsid = super::GUID::from_u128(0xE61BF828_5E63_4287_BEF1_60B1A4FDE0E3);
        let r: windows::core::Result<super::IUnknown> = unsafe { CoCreateInstance(&clsid, None, super::CLSCTX_INPROC_SERVER) };
        matches!(r, Err(e) if e.code() == super::CLASS_E_CLASSNOTAVAILABLE)
    }

    #[test]
    fn with_the_default_options_work_folders_menu_is_refused_where_it_is_not_set_up() {
        static BLOCK: super::Block = super::Block::new(super::classes_of);
        let served = super::classes_of(&[super::WORK_FOLDERS.to_string()]);
        if !served.iter().any(|c| c.eq_ignore_ascii_case("{E61BF828-5E63-4287-BEF1-60B1A4FDE0E3}")) {
            eprintln!("Work Folders' context menu handler is not registered here: nothing to keep out");
            return;
        }
        let _guard = crate::test_lock();
        let o = crate::settings::Options::default();
        let dlls = super::kept_out(&o.ignored_shell_extensions, o.load_work_folders_extension, true);
        // A thread of its own (what is registered stays with a thread), not
        // the one that configured (that one registers from its message loop).
        BLOCK.configure(&dlls, super::none_listed(&o.ignored_shell_extensions));
        let refused = std::thread::spawn(|| {
            crate::shell::com_init();
            BLOCK.register_on_this_thread();
            work_folders_menu_refused()
        });
        assert!(refused.join().unwrap());
    }

    /// Holds the lookup of the test below until the test lets it go.
    static GATE: (std::sync::Mutex<bool>, std::sync::Condvar) = (std::sync::Mutex::new(false), std::sync::Condvar::new());

    fn held_scan(dlls: &[String]) -> Vec<String> {
        let (open, cv) = &GATE;
        let guard = open.lock().unwrap_or_else(|e| e.into_inner());
        let _ = cv.wait_timeout_while(guard, std::time::Duration::from_secs(10), |o| !*o);
        super::classes_of(dlls)
    }

    /// Whether this thread is refused the zip folder (a class of zipfldr.dll).
    fn zip_refused() -> bool {
        use windows::Win32::System::Com::CoCreateInstance;
        let clsid = super::GUID::from_u128(0xE88DCCE0_B7B3_11d1_A9F0_00AA0060FA31);
        let r: windows::core::Result<super::IUnknown> = unsafe { CoCreateInstance(&clsid, None, super::CLSCTX_INPROC_SERVER) };
        matches!(r, Err(e) if e.code() == super::CLASS_E_CLASSNOTAVAILABLE)
    }

    #[test]
    fn the_ui_thread_does_not_wait_for_the_lookup_and_registers_once_it_is_done() {
        use std::time::{Duration, Instant};
        static BLOCK: super::Block = super::Block::new(held_scan);
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        // Threads of their own: what is registered stays with a thread.
        let ui = std::thread::spawn(|| {
            crate::shell::com_init();
            BLOCK.configure(&["zipfldr.dll".to_string()], false);
            let (tx, rx) = std::sync::mpsc::channel();
            let worker = std::thread::spawn(move || {
                crate::shell::com_init();
                BLOCK.register_on_this_thread();
                let _ = tx.send(zip_refused());
            });
            let start = Instant::now();
            BLOCK.register_on_this_thread();
            assert!(start.elapsed() < Duration::from_secs(5), "the UI thread waited for the lookup");
            assert!(BLOCK.classes.get().is_none());
            // Another thread with COM waits for the lookup, and is refused
            // the classes as soon as it goes on.
            assert!(rx.recv_timeout(Duration::from_millis(300)).is_err(), "the other thread did not wait");
            *GATE.0.lock().unwrap_or_else(|e| e.into_inner()) = true;
            GATE.1.notify_all();
            assert!(rx.recv_timeout(Duration::from_secs(20)).unwrap(), "not refused on the other thread");
            worker.join().unwrap();
            // The UI thread registers from its message loop (one pass a frame).
            let start = Instant::now();
            while !zip_refused() {
                assert!(start.elapsed() < Duration::from_secs(20), "never registered on the UI thread");
                crate::shell::pump_messages();
                std::thread::sleep(Duration::from_millis(16));
            }
        });
        ui.join().unwrap();
    }

    #[test]
    fn scan_finds_the_builtin_zip_folder_menu() {
        // zipfldr.dll ("Compressed (zipped) Folder") ships with Windows.
        let all = super::scan_extensions();
        assert!(all.iter().any(|d| d.windows && !d.classes.is_empty()));
    }

    #[test]
    fn lists_the_keys_of_hkcr_without_opening_it() {
        let keys = super::subkeys(super::HKEY_CLASSES_ROOT);
        assert!(keys.iter().any(|k| k.eq_ignore_ascii_case("CLSID")));
        assert!(keys.iter().any(|k| k.eq_ignore_ascii_case("Directory")));
    }

    #[test]
    fn file_names_are_compared_without_folder_and_case() {
        assert_eq!(super::file_name(r#""C:\Program Files\X\Ext64.DLL""#), "ext64.dll");
    }
}
