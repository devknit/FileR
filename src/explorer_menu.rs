//! "Open in FileR" in the menus of Explorer and the desktop: verbs under
//! `HKEY_CURRENT_USER\Software\Classes` (no administrator rights needed)
//! for folders, drives, a folder's background and the desktop's background.
//! Windows 11 lists them under "Show more options".

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

/// Where the verb goes, under `Software\Classes`.
const PLACES: [&str; 4] = [r"Directory\shell", r"Directory\Background\shell", r"Drive\shell", r"DesktopBackground\Shell"];
/// The verb's key (also its name for `InvokeVerb`).
const VERB: &str = "FileR";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
}

/// Adds the verb, titled `label`, starting this executable on the folder;
/// `enabled` false removes it.
pub fn apply(enabled: bool, label: &str) -> Result<(), String> {
    // Tests never touch the user's registry.
    if cfg!(test) {
        return Ok(());
    }
    if !enabled {
        for place in PLACES {
            delete_tree(&format!(r"Software\Classes\{place}\{VERB}"))?;
        }
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let exe = exe.display().to_string();
    for place in PLACES {
        let key = format!(r"Software\Classes\{place}\{VERB}");
        set_value(&key, None, label)?;
        set_value(&key, Some("Icon"), &format!("\"{exe}\",0"))?;
        set_value(&format!(r"{key}\command"), None, &command_line(&exe))?;
    }
    Ok(())
}

/// What the shell runs: `%V` is the folder (the background's folder, the
/// desktop's for the desktop).
fn command_line(exe: &str) -> String {
    format!("\"{exe}\" \"%V\"")
}

fn set_value(key: &str, name: Option<&str>, value: &str) -> Result<(), String> {
    use windows_sys::Win32::System::Registry::{RegCloseKey, RegCreateKeyExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_WRITE, REG_OPTION_NON_VOLATILE, REG_SZ};
    let k = wide(key);
    let mut h: HKEY = std::ptr::null_mut();
    let err = unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, k.as_ptr(), 0, std::ptr::null(), REG_OPTION_NON_VOLATILE, KEY_WRITE, std::ptr::null(), &mut h, std::ptr::null_mut()) };
    if err != 0 {
        return Err(format!("{key}: {}", std::io::Error::from_raw_os_error(err as i32)));
    }
    let n = name.map(wide);
    let v = wide(value);
    let err = unsafe { RegSetValueExW(h, n.as_ref().map_or(std::ptr::null(), |n| n.as_ptr()), 0, REG_SZ, v.as_ptr() as *const u8, (v.len() * 2) as u32) };
    unsafe {
        RegCloseKey(h);
    }
    if err != 0 {
        return Err(format!("{key}: {}", std::io::Error::from_raw_os_error(err as i32)));
    }
    Ok(())
}

fn delete_tree(key: &str) -> Result<(), String> {
    use windows_sys::Win32::Foundation::ERROR_FILE_NOT_FOUND;
    use windows_sys::Win32::System::Registry::{RegDeleteTreeW, HKEY_CURRENT_USER};
    let k = wide(key);
    match unsafe { RegDeleteTreeW(HKEY_CURRENT_USER, k.as_ptr()) } {
        0 | ERROR_FILE_NOT_FOUND => Ok(()),
        err => Err(format!("{key}: {}", std::io::Error::from_raw_os_error(err as i32))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shell_starts_filer_on_the_folder() {
        assert_eq!(command_line(r"C:\Tools\FileR.exe"), r#""C:\Tools\FileR.exe" "%V""#);
    }
}
