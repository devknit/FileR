use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};

use crate::win::wide;

/// What a shortcut (.lnk) starts.
#[derive(Debug, Default)]
pub struct Shortcut {
    pub target: PathBuf,
    pub arguments: String,
    pub directory: Option<PathBuf>,
    pub show: i32,
    pub run_as_admin: bool,
}

/// Reads a shortcut to a file or program. None for shortcuts that only the
/// shell can start (installer-advertised ones, or without a file target).
pub fn read_shortcut(lnk: &Path) -> Option<Shortcut> {
    use windows::Win32::System::Com::{IPersistFile, IPersistStream, STGM_READ};
    use windows::Win32::UI::Shell::{IShellLinkDataList, IShellLinkW, SHCreateMemStream, ShellLink, SLDF_HAS_DARWINID, SLDF_RUNAS_USER};
    let text = |buf: &[u16]| String::from_utf16_lossy(&buf[..buf.iter().position(|c| *c == 0).unwrap_or(buf.len())]);
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER).ok()?;
        if crate::fsutil::whole_for_win32(lnk) {
            // Win32 would read another (`d\a.lnk` for `d.\a.lnk`, #592), or
            // might a device (`nul.lnk`, #608): read from its own bytes, as
            // it is named (#596).
            let bytes = read_link_file(&crate::fsutil::verbatim(lnk))?;
            let stream = SHCreateMemStream(Some(&bytes))?;
            link.cast::<IPersistStream>().ok()?.Load(&stream).ok()?;
        } else {
            let file: IPersistFile = link.cast().ok()?;
            let l = wide(lnk);
            file.Load(PCWSTR(l.as_ptr()), STGM_READ).ok()?;
        }
        let flags = link.cast::<IShellLinkDataList>().ok().and_then(|d| d.GetFlags().ok()).unwrap_or(0);
        if flags & SLDF_HAS_DARWINID.0 as u32 != 0 {
            return None;
        }
        let mut buf = vec![0u16; 32768];
        link.GetPath(&mut buf, std::ptr::null_mut(), 0).ok()?;
        let target = PathBuf::from(text(&buf));
        if target.as_os_str().is_empty() {
            return None;
        }
        buf.fill(0);
        let arguments = link.GetArguments(&mut buf).ok().map(|_| text(&buf)).unwrap_or_default();
        buf.fill(0);
        let directory = link.GetWorkingDirectory(&mut buf).ok().map(|_| text(&buf)).filter(|d| !d.is_empty()).map(PathBuf::from);
        Some(Shortcut {
            target,
            arguments,
            directory,
            show: link.GetShowCmd().map(|c| c.0).unwrap_or(1),
            run_as_admin: flags & SLDF_RUNAS_USER.0 as u32 != 0,
        })
    }
}

/// The bytes of the shortcut at `path` (`\\?\`), for the shell to read from
/// memory: none for a file larger than any shortcut is.
fn read_link_file(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    const MOST: u64 = 1 << 20;
    let mut bytes = Vec::new();
    std::fs::File::open(path).ok()?.take(MOST + 1).read_to_end(&mut bytes).ok()?;
    (bytes.len() as u64 <= MOST).then_some(bytes)
}

/// Creates a shortcut (.lnk) at `lnk` pointing to `target`.
pub fn create_shortcut(target: &Path, lnk: &Path) -> windows::core::Result<()> {
    use windows::Win32::System::Com::IPersistFile;
    use windows::Win32::UI::Shell::{IShellLinkW, ShellLink};
    // The shell takes a name ending in a dot or a space for another (see
    // `fsutil::win32_alters`): the shortcut would be saved over one of the
    // name without them (in `d` for `d.`), found free under the name given
    // (`fsutil::unique_target`), or lead to another item (#583). Nor does
    // it take a device's name alone (`CON`, `nul`) for an item (#608).
    if crate::fsutil::win32_alters(target) || crate::fsutil::win32_alters(lnk) {
        return Err(super::invalid_name());
    }
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let t = wide(target);
        link.SetPath(PCWSTR(t.as_ptr()))?;
        if let Some(dir) = target.parent() {
            let d = wide(dir);
            let _ = link.SetWorkingDirectory(PCWSTR(d.as_ptr()));
        }
        let file: IPersistFile = link.cast()?;
        let l = wide(lnk);
        file.Save(PCWSTR(l.as_ptr()), true)
    }
}
