use crate::i18n::{tr, trf};
#[cfg(test)]
use test_dirs as dirs;
use std::cmp::Ordering;
use std::os::windows::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

const ATTR_READONLY: u32 = 0x1;
const ATTR_HIDDEN: u32 = 0x2;
const ATTR_SYSTEM: u32 = 0x4;
const ATTR_DIRECTORY: u32 = 0x10;
const ATTR_REPARSE: u32 = 0x400;

#[derive(Clone, Debug)]
pub struct Entry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub modified: Option<SystemTime>,
    pub created: Option<SystemTime>,
    pub accessed: Option<SystemTime>,
    pub hidden: bool,
    pub system: bool,
    /// Folder with its own icon (desktop.ini), or a link / junction.
    pub custom_icon: bool,
    /// Lower-case extension without the dot (empty for folders).
    pub ext: String,
    /// `(total, free)` bytes when the entry is a drive in "This PC".
    pub drive: Option<(u64, u64)>,
    /// The kind as the shell names it, for items that are not files
    /// (computers and devices in Network).
    pub kind: Option<String>,
}

impl Entry {
    /// A shared folder of a server (listed without asking each one).
    pub fn share(path: PathBuf) -> Self {
        Entry {
            name: display_name(&path),
            path,
            is_dir: true,
            size: 0,
            modified: None,
            created: None,
            accessed: None,
            hidden: false,
            system: false,
            custom_icon: false,
            ext: String::new(),
            drive: None,
            kind: None,
        }
    }

    /// A computer or device of the Network folder.
    pub fn network(item: crate::shell::NetItem) -> Self {
        let path = PathBuf::from(&item.parsing);
        Entry {
            name: item.name,
            is_dir: unc_server(&path).is_some(),
            path,
            size: 0,
            modified: None,
            created: None,
            accessed: None,
            hidden: false,
            system: false,
            custom_icon: true,
            ext: String::new(),
            drive: None,
            kind: item.category,
        }
    }

    pub fn from_metadata(path: PathBuf, md: &std::fs::Metadata) -> Self {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.to_string_lossy().into_owned());
        let attrs = md.file_attributes();
        let is_dir = attrs & ATTR_DIRECTORY != 0;
        let ext = if is_dir {
            String::new()
        } else {
            path.extension()
                .map(|e| e.to_string_lossy().to_lowercase())
                .unwrap_or_default()
        };
        let hidden = attrs & ATTR_HIDDEN != 0 || name.starts_with('.');
        Entry {
            name,
            is_dir,
            size: if is_dir { 0 } else { md.len() },
            modified: md.modified().ok(),
            created: md.created().ok(),
            accessed: md.accessed().ok(),
            hidden,
            system: attrs & ATTR_SYSTEM != 0,
            custom_icon: is_dir && attrs & (ATTR_READONLY | ATTR_SYSTEM | ATTR_REPARSE) != 0,
            ext,
            drive: None,
            kind: None,
            path,
        }
    }

    pub fn drive(d: &crate::platform::DriveInfo) -> Self {
        let label = if d.label.is_empty() {
            tr(match d.kind {
                crate::platform::DriveKind::Removable => "drive.removable",
                crate::platform::DriveKind::Network => "drive.network",
                crate::platform::DriveKind::CdRom => "drive.cdrom",
                _ => "drive.local",
            })
        } else {
            d.label.clone()
        };
        Entry {
            name: format!("{label} ({}:)", d.letter),
            path: d.root.clone(),
            is_dir: true,
            size: d.total,
            modified: None,
            created: None,
            accessed: None,
            hidden: false,
            system: false,
            custom_icon: true,
            ext: String::new(),
            drive: Some((d.total, d.free)),
            kind: None,
        }
    }
}

/// The virtual "This PC" location is represented by an empty path.
pub fn is_this_pc(path: &Path) -> bool {
    path.as_os_str().is_empty()
}

/// `\\server` (no share): a computer on the network, whose "contents" are
/// its shared folders. Returns `\\server`.
pub fn unc_server(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches(['\\', '/']);
    (!rest.is_empty() && !rest.contains(['\\', '/']) && !rest.starts_with(['?', '.'])).then(|| format!(r"\\{rest}"))
}

/// `\\server\share` (the top of a shared folder): returns `\\server`.
pub fn unc_share_server(path: &Path) -> Option<String> {
    let s = path.to_string_lossy();
    let rest = s.strip_prefix(r"\\")?.trim_end_matches(['\\', '/']);
    if rest.starts_with(['?', '.']) {
        return None;
    }
    let mut parts = rest.split(['\\', '/']);
    let (server, share) = (parts.next()?, parts.next()?);
    (!server.is_empty() && !share.is_empty() && parts.next().is_none()).then(|| format!(r"\\{server}"))
}

/// Where dropping on the file `e` goes, as Explorer decides it.
#[derive(Clone)]
pub enum FileDrop {
    /// Into a folder (a shortcut to one).
    Folder(PathBuf),
    /// To the file's own drop handler (a program, a script...).
    Handler,
    /// Not known yet: where the shortcut leads is being read off the UI
    /// thread (a share that does not answer can take long).
    Reading,
}

/// What a drop on the file `e` does: a file whose kind has a drop handler
/// (programs, scripts, shortcuts to them) takes it, a shortcut to a folder
/// passes it into the folder; `None` for the others (the drop goes to the
/// listing's folder). A shortcut is read on a thread of its own, `ctx`
/// repainted once it is: `Reading` until then.
pub fn file_drop(e: &Entry, ctx: &egui::Context) -> Option<FileDrop> {
    if e.is_dir || e.drive.is_some() || e.kind.is_some() {
        return None;
    }
    if e.ext == "lnk" {
        // By where the shortcut leads (its own handler passes the drop on);
        // read once per shortcut while dragging over it, off the UI thread:
        // a shortcut to a share that does not answer would freeze the
        // window (#384).
        use std::collections::HashMap;
        use std::sync::{Mutex, OnceLock};
        static LINKS: OnceLock<Mutex<HashMap<PathBuf, Option<FileDrop>>>> = OnceLock::new();
        let links = LINKS.get_or_init(|| Mutex::new(HashMap::new()));
        let Ok(mut m) = links.lock() else { return None };
        if let Some(v) = m.get(&e.path) {
            return v.clone();
        }
        if m.len() > 256 {
            m.clear();
        }
        m.insert(e.path.clone(), Some(FileDrop::Reading));
        drop(m);
        let (path, ctx) = (e.path.clone(), ctx.clone());
        crate::shell::spawn_sta(std::time::Duration::ZERO, move || {
            let v = link_drop(&path);
            if let Ok(mut m) = links.lock() {
                m.insert(path, v);
            }
            ctx.request_repaint();
        });
        return Some(FileDrop::Reading);
    }
    crate::shell::has_drop_handler(&e.ext).then_some(FileDrop::Handler)
}

fn link_drop(lnk: &Path) -> Option<FileDrop> {
    #[cfg(test)]
    wait_while_held(lnk);
    {
        let l = asked(lnk, || crate::shell::read_shortcut(lnk).ok_or(std::io::ErrorKind::NotFound.into())).ok()?;
        if asked(&l.target, || Ok(exact(&l.target).is_dir())).ok()? {
            return Some(FileDrop::Folder(l.target));
        }
        let ext = l.target.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
        (ext != "lnk" && crate::shell::has_drop_handler(&ext)).then_some(FileDrop::Handler)
    }
}

/// The folder a shortcut (.lnk) leads to, for `path` being one to a folder.
/// Where the shortcut leads is asked of the file system, which can take
/// long (a share that does not answer): not for the UI thread.
pub fn folder_shortcut(path: &Path) -> Option<PathBuf> {
    if !is_shortcut(path) {
        return None;
    }
    #[cfg(test)]
    wait_while_held(path);
    let target = asked(path, || crate::shell::read_shortcut(path).ok_or(std::io::ErrorKind::NotFound.into())).ok()?.target;
    asked(&target, || Ok(exact(&target).is_dir())).ok()?.then_some(target)
}

/// Whether `path` is named as a shortcut (.lnk), asking nothing of the file
/// system.
pub fn is_shortcut(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

/// Paths whose asking (a shortcut read, whether a folder is there, its
/// volume) waits while they are listed here, in tests: as those on a share
/// that does not answer. They count as on the network (`on_network`).
#[cfg(test)]
pub static HELD_PATHS: std::sync::Mutex<Vec<PathBuf>> = std::sync::Mutex::new(Vec::new());

#[cfg(test)]
fn held(path: &Path) -> bool {
    HELD_PATHS.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p == path)
}

#[cfg(test)]
pub fn wait_while_held(path: &Path) {
    while held(path) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// Whether asking the file system about `path` may wait on the network (a
/// share, a network drive): about 20 seconds for a share that does not
/// answer, not for the UI thread. Only the kind of its drive is asked,
/// which does not wait (a network drive whose server does not answer too).
pub fn on_network(path: &Path) -> bool {
    #[cfg(test)]
    if held(path) {
        return true;
    }
    if is_this_pc(path) || is_network(path) {
        return false;
    }
    is_unc(path) || !crate::platform::on_local_disk(path)
}

/// The first of `paths` on the network (see `on_network`), if any: each
/// drive or server asked once.
pub fn first_on_network<'a>(paths: impl IntoIterator<Item = &'a Path>) -> Option<&'a Path> {
    let mut roots = std::collections::HashSet::new();
    paths.into_iter().find(|p| {
        #[cfg(test)]
        if held(p) {
            return true;
        }
        roots.insert(crate::background::root_of(p)) && on_network(p)
    })
}

/// Explorer's Network folder.
pub fn is_network(path: &Path) -> bool {
    path.as_os_str().eq_ignore_ascii_case(crate::shell::NETWORK)
}

/// WSL's `\\wsl.localhost` (or `\\wsl$`): Explorer's "Linux".
pub fn is_wsl_root(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let t = s.trim_end_matches(['\\', '/']);
    t.eq_ignore_ascii_case(r"\\wsl.localhost") || t.eq_ignore_ascii_case(r"\\wsl$")
}

/// A UNC path (`\\server\...`).
pub fn is_unc(path: &Path) -> bool {
    let s = path.to_string_lossy();
    s.starts_with(r"\\") && !s.starts_with(r"\\?\") && !s.starts_with(r"\\.\")
}

/// The folder above: a shared folder's top goes up to its server, a server
/// to This PC.
pub fn parent_dir(path: &Path) -> PathBuf {
    // A computer is in Network; Linux (WSL) is at the top, as in Explorer.
    if unc_server(path).is_some() {
        return if is_wsl_root(path) { PathBuf::new() } else { PathBuf::from(crate::shell::NETWORK) };
    }
    if is_network(path) {
        return PathBuf::new();
    }
    if let Some(server) = unc_share_server(path) {
        return PathBuf::from(server);
    }
    path.parent().map(Path::to_path_buf).unwrap_or_default()
}

/// Whether the folders `a` and `b` are the same place: spelled with other
/// cases or short (8.3) names, or reached through a link.
pub fn same_place(a: &Path, b: &Path) -> bool {
    a == b || {
        let (a, b) = real_pair(a, b, false);
        same_components(&a, &b, false, true)
    }
}

/// Whether the folder `path` is the item `item` or inside it, as
/// `same_place` sees places. The item itself is not followed if it is a
/// link: a link may go into the folder it points to.
pub fn is_within(path: &Path, item: &Path) -> bool {
    path.starts_with(item) || {
        let (path, item) = real_pair(path, item, true);
        same_components(&path, &item, true, true)
    }
}

/// Whether `a` and `b` are spelled the same but for the case (as Windows
/// names are): for checks too frequent to ask the file system.
pub fn same_spelling(a: &Path, b: &Path) -> bool {
    same_components(a, b, false, false)
}

/// Whether the names in the folder `dir` are told apart by case (WSL's
/// folders, those given `fsutil file setCaseSensitiveInfo`). A folder not
/// there yet is as the nearest one above it (made in it, it would be so).
pub fn case_sensitive(dir: &Path) -> bool {
    use std::os::windows::fs::OpenOptionsExt;
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Storage::FileSystem::{FileCaseSensitiveInfo, GetFileInformationByHandleEx, FILE_FLAG_BACKUP_SEMANTICS};
    const FILE_READ_ATTRIBUTES: u32 = 0x80;
    const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x1;
    let open = |d: &Path| std::fs::OpenOptions::new().access_mode(FILE_READ_ATTRIBUTES).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(verbatim(d));
    let Some(f) = dir.ancestors().find_map(|d| open(d).ok()) else {
        return in_wsl(dir);
    };
    let mut flags: u32 = 0;
    let asked = unsafe {
        GetFileInformationByHandleEx(f.as_raw_handle() as _, FileCaseSensitiveInfo, (&mut flags as *mut u32).cast(), std::mem::size_of::<u32>() as u32)
    } != 0;
    if asked {
        flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0
    } else {
        in_wsl(dir)
    }
}

/// Whether `path` is in a WSL (Linux) file system, `\\wsl.localhost\Ubuntu\...`:
/// one that tells case apart, when it cannot be asked. Not under `\mnt\`:
/// there are Windows' drives, which do not.
fn in_wsl(path: &Path) -> bool {
    let s = path.to_string_lossy();
    let s = s.strip_prefix(r"\\?\UNC\").or_else(|| s.strip_prefix(r"\\")).unwrap_or("");
    let mut parts = s.split(['\\', '/']);
    let server = parts.next().unwrap_or("");
    let wsl = server.eq_ignore_ascii_case("wsl.localhost") || server.eq_ignore_ascii_case("wsl$");
    let distro = parts.next().is_some_and(|d| !d.is_empty());
    wsl && distro && parts.next() != Some("mnt")
}

/// `a` and `b` as the file system has them (the item `b` within its real
/// folder, when `item_b`), or as they are when either cannot be had.
fn real_pair(a: &Path, b: &Path, item_b: bool) -> (PathBuf, PathBuf) {
    let real = |p: &Path| std::fs::canonicalize(verbatim(p)).ok();
    let real_a = real(a);
    let real_b = if item_b {
        b.parent().zip(b.file_name()).and_then(|(dir, name)| real(dir).map(|d| d.join(name)))
    } else {
        real(b)
    };
    match (real_a, real_b) {
        (Some(a), Some(b)) => (a, b),
        _ => (a.to_path_buf(), b.to_path_buf()),
    }
}

/// Whether `a` is `b` (or, with `or_inside`, inside it), each part
/// compared regardless of case; with `ask`, but for a name in a folder
/// that tells case apart (`case_sensitive`).
fn same_components(a: &Path, b: &Path, or_inside: bool, ask: bool) -> bool {
    let mut a = a.components();
    let mut b = b.components();
    let mut dir = PathBuf::new();
    loop {
        let (x, y) = match (a.next(), b.next()) {
            (Some(x), Some(y)) => (x, y),
            (None, None) => return true,
            (Some(_), None) => return or_inside,
            (None, Some(_)) => return false,
        };
        let (sx, sy) = (x.as_os_str(), y.as_os_str());
        if sx != sy {
            let folded = sx.to_string_lossy().to_lowercase() == sy.to_string_lossy().to_lowercase();
            let told_apart = ask && matches!(x, std::path::Component::Normal(_)) && case_sensitive(&dir);
            if !folded || told_apart {
                return false;
            }
        }
        dir.push(sx);
    }
}

/// Something to open as a folder (a folder, This PC or a server). Asks the
/// file system, which may wait (see `on_network`).
pub fn is_folder(path: &Path) -> bool {
    #[cfg(test)]
    wait_while_held(path);
    is_this_pc(path) || is_network(path) || unc_server(path).is_some() || asked(path, || Ok(exact(path).is_dir())).unwrap_or(false)
}

/// `ask` of `path`, the end of the process held off meanwhile (see
/// `platform::path_ask`, #548); not asked once the process is ending.
pub fn asked<T>(path: &Path, ask: impl FnOnce() -> std::io::Result<T>) -> std::io::Result<T> {
    match crate::platform::path_ask(path) {
        Some(_ask) => ask(),
        None => Err(ending()),
    }
}

/// What is not asked once the process is ending (see `asked`).
pub fn ending() -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::Interrupted, "FileR is ending")
}

/// The items of the folder `path` as `std::fs::read_dir` gives them (those
/// it fails on left out), each read as `asked`: none once the process is
/// ending. The drive is looked at once, the reads counted each. The folder
/// is read by its exact name (`exact`), and so `e.path()` is spelled with
/// `\\?\` for one Win32 would take for another: `path.join(e.file_name())`
/// is spelled as `path`.
pub fn items(path: &Path) -> std::io::Result<impl Iterator<Item = std::fs::DirEntry>> {
    items_by(crate::platform::PathAsks::new(path), path)
}

/// `items`, each read one of `asks` (a job's, its sources and target
/// looked at once for it, #555).
pub fn items_by(asks: crate::platform::PathAsks, path: &Path) -> std::io::Result<impl Iterator<Item = std::fs::DirEntry>> {
    let mut items = match asks.ask() {
        Some(_ask) => std::fs::read_dir(exact(path))?,
        None => return Err(ending()),
    };
    Ok(std::iter::from_fn(move || loop {
        let _ask = asks.ask()?;
        if let Ok(e) = items.next()? {
            return Some(e);
        }
    }))
}

/// What `walk` (of `root`) finds (those it fails on left out), each step
/// as `asked`: nothing once the process is ending. The drive is looked at
/// once, the steps counted each.
pub fn walked(root: &Path, walk: walkdir::IntoIter) -> impl Iterator<Item = walkdir::DirEntry> {
    walked_by(crate::platform::PathAsks::new(root), walk)
}

/// `walked`, each step one of `asks` (a job's, see `items_by`).
pub fn walked_by(asks: crate::platform::PathAsks, mut walk: walkdir::IntoIter) -> impl Iterator<Item = walkdir::DirEntry> {
    std::iter::from_fn(move || loop {
        let _ask = asks.ask()?;
        if let Ok(e) = walk.next()? {
            return Some(e);
        }
    })
}

/// `walked` from `root` as `walk` makes it of a `WalkDir`, each folder
/// read by its exact name: the walk goes from `verbatim(root)`, so that
/// Win32 takes none below for another (`x` for `x.`, #592). Each item comes
/// with its path spelled from `root`, as the walk's own would be from it:
/// what the walk put after `whole`, joined to `root` (a copy, as the walk's
/// own path taken would be).
pub fn walked_exactly(root: &Path, walk: impl FnOnce(walkdir::WalkDir) -> walkdir::WalkDir) -> impl Iterator<Item = (PathBuf, walkdir::DirEntry)> {
    let whole = verbatim(root).into_owned();
    let root = root.to_path_buf();
    walked(&root, walk(walkdir::WalkDir::new(&whole)).into_iter()).map(move |e| {
        let path = match e.path().strip_prefix(&whole) {
            Ok(rest) if !rest.as_os_str().is_empty() => root.join(rest),
            _ => root.clone(),
        };
        (path, e)
    })
}

pub fn read_dir(path: &Path) -> std::io::Result<Vec<Entry>> {
    if is_this_pc(path) {
        return Ok(crate::platform::list_drives().iter().map(Entry::drive).collect());
    }
    if let Some(server) = unc_server(path) {
        return Ok(crate::platform::network_shares(&server)?.into_iter().map(Entry::share).collect());
    }
    if is_network(path) {
        return Ok(crate::shell::network_items()?.into_iter().map(Entry::network).collect());
    }
    let mut out = Vec::new();
    for entry in items(path)? {
        let Ok(md) = entry.metadata() else { continue };
        out.push(Entry::from_metadata(path.join(entry.file_name()), &md));
    }
    Ok(out)
}

pub fn is_hidden(md: &std::fs::Metadata) -> bool {
    md.file_attributes() & ATTR_HIDDEN != 0
}

pub fn is_dir_md(md: &std::fs::Metadata) -> bool {
    md.file_attributes() & ATTR_DIRECTORY != 0
}

/// Sub-folders of `path`, naturally sorted.
pub fn list_subdirs(path: &Path, show_hidden: bool) -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = match items(path) {
        Ok(rd) => rd
            .filter_map(|e| {
                let md = e.metadata().ok()?;
                (is_dir_md(&md) && (show_hidden || !is_hidden(&md))).then(|| path.join(e.file_name()))
            })
            .collect(),
        Err(_) => Vec::new(),
    };
    dirs.sort_by(|a, b| natural_cmp(&display_name(a), &display_name(b)));
    dirs
}

/// Case-insensitive "natural" ordering: `file2` < `file10`.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    // Works on slices of the names: sorting many items compares them often,
    // and nothing is allocated for a comparison.
    let digits = |s: &str| s.len() - s.trim_start_matches(|c: char| c.is_ascii_digit()).len();
    let (mut ra, mut rb) = (a, b);
    loop {
        match (ra.chars().next(), rb.chars().next()) {
            (None, None) => return a.cmp(b),
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(x), Some(y)) => {
                if x.is_ascii_digit() && y.is_ascii_digit() {
                    let (na, nb) = (digits(ra), digits(rb));
                    let ta = ra[..na].trim_start_matches('0');
                    let tb = rb[..nb].trim_start_matches('0');
                    let ord = ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb));
                    if ord != Ordering::Equal {
                        return ord;
                    }
                    ra = &ra[na..];
                    rb = &rb[nb..];
                } else {
                    if x != y {
                        let ord = x.to_lowercase().cmp(y.to_lowercase());
                        if ord != Ordering::Equal {
                            return ord;
                        }
                    }
                    ra = &ra[x.len_utf8()..];
                    rb = &rb[y.len_utf8()..];
                }
            }
        }
    }
}

/// Space separated terms that must all match. Terms containing `*` or `?`
/// are wildcards matched against the whole name; others are substrings.
pub struct Matcher {
    terms: Vec<Term>,
}

enum Term {
    Contains(String),
    Wild(Vec<char>),
}

impl Matcher {
    pub fn new(query: &str) -> Self {
        let terms = query
            .split_whitespace()
            .map(|t| {
                let t = t.to_lowercase();
                if t.contains('*') || t.contains('?') {
                    Term::Wild(t.chars().collect())
                } else {
                    Term::Contains(t)
                }
            })
            .collect();
        Self { terms }
    }

    pub fn matches(&self, name: &str) -> bool {
        if self.terms.is_empty() {
            return true;
        }
        let lower = name.to_lowercase();
        let mut chars: Option<Vec<char>> = None;
        self.terms.iter().all(|t| match t {
            Term::Contains(s) => lower.contains(s.as_str()),
            Term::Wild(p) => wildcard(p, chars.get_or_insert_with(|| lower.chars().collect())),
        })
    }
}

fn wildcard(p: &[char], t: &[char]) -> bool {
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut mark = 0usize;
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            mark = ti;
            pi += 1;
        } else if let Some(s) = star {
            pi = s + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

/// "517 B", "1 KiB", "107.6 KiB", "9.3 GiB": 1024-based, one decimal cut
/// off (not rounded) and left out when it is 0, as File Pilot shows sizes
/// (with binary unit names).
pub fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    let tenths = (v * 10.0).floor() as u64;
    if tenths % 10 == 0 {
        format!("{} {}", tenths / 10, UNITS[u])
    } else {
        format!("{}.{} {}", tenths / 10, tenths % 10, UNITS[u])
    }
}

pub fn format_time(t: SystemTime) -> String {
    use chrono::Datelike;
    let dt: chrono::DateTime<chrono::Local> = t.into();
    let wd = dt.weekday().num_days_from_sunday();
    let weekday = tr(&format!("weekday.{wd}"));
    let date = dt.format(&tr("format.date")).to_string();
    let time = dt.format("%-H:%M").to_string();
    trf("format.datetime", &[("date", &date), ("weekday", &weekday), ("time", &time)])
}

/// The type column: the shell's name for the kind of item, as Explorer and
/// File Pilot show it.
pub fn type_label(e: &Entry) -> String {
    if let Some(k) = &e.kind {
        k.clone()
    } else if e.drive.is_some() {
        tr("type.drive")
    } else {
        ext_type_label(&e.ext, e.is_dir)
    }
}

/// The shell's name for files with an extension (or folders).
pub fn ext_type_label(ext: &str, dir: bool) -> String {
    crate::platform::shell_type_name(ext, dir).unwrap_or_else(|| {
        if dir {
            tr("type.folder")
        } else if ext.is_empty() {
            tr("type.file")
        } else {
            trf("type.ext_file", &[("ext", &ext.to_uppercase())])
        }
    })
}

const IMAGE_EXT: &[&str] = &["png", "jpg", "jpeg", "gif", "bmp", "webp", "ico", "tif", "tiff"];
pub fn is_image(e: &Entry) -> bool {
    IMAGE_EXT.contains(&e.ext.as_str())
}

/// An SVG or SVGZ file (drawn by `svg`, not decoded as the images are).
pub fn is_svg(e: &Entry) -> bool {
    !e.is_dir && matches!(e.ext.as_str(), "svg" | "svgz")
}

/// A PDF or an Illustrator file (shown as its first page, or the thumbnail
/// it holds: what it is is told by its first bytes, see `pdf::sniff`).
pub fn is_document(e: &Entry) -> bool {
    !e.is_dir && matches!(e.ext.as_str(), "pdf" | "ai")
}

/// A Photoshop file, PSD or PSB (shown as the image it holds merged, or
/// the thumbnail it holds, see `psd`).
pub fn is_psd(e: &Entry) -> bool {
    !e.is_dir && matches!(e.ext.as_str(), "psd" | "psb")
}

/// A video of a form Windows may read (shown as its first frame, see
/// `video`; what it is is told by its bytes). Not `.ts`, more often
/// TypeScript's than a stream's.
pub fn is_video(e: &Entry) -> bool {
    !e.is_dir && matches!(e.ext.as_str(), "mp4" | "m4v" | "mov" | "mkv" | "webm" | "avi" | "wmv" | "asf" | "mpg" | "mpeg" | "m2ts" | "mts" | "3gp" | "3g2")
}

/// Name shown for a path: the last component, or the drive for roots.
pub fn display_name(path: &Path) -> String {
    if is_this_pc(path) {
        return tr("place.this_pc");
    }
    if is_network(path) {
        return tr("place.network");
    }
    // `\\server` and `\\server\share`: the last part ("Linux" for WSL).
    if unc_server(path).is_some() || unc_share_server(path).is_some() {
        let s = path.to_string_lossy();
        let t = s.trim_end_matches(['\\', '/']);
        if t.eq_ignore_ascii_case(r"\\wsl.localhost") || t.eq_ignore_ascii_case(r"\\wsl$") {
            return tr("place.linux");
        }
        return t.rsplit(['\\', '/']).next().unwrap_or(t).to_string();
    }
    match path.file_name() {
        Some(n) => n.to_string_lossy().into_owned(),
        None => {
            let s = path.to_string_lossy();
            let t = s.trim_end_matches(['\\', '/']);
            if t.is_empty() {
                s.into_owned()
            } else {
                t.to_string()
            }
        }
    }
}

/// Expands `%VAR%`, a leading `~` and surrounding quotes in a typed path.
pub fn expand_path(input: &str) -> PathBuf {
    let s = input.trim().trim_matches('"');
    let mut out = String::new();
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        let after = &rest[start + 1..];
        if let Some(end) = after.find('%') {
            let var = &after[..end];
            out.push_str(&rest[..start]);
            match std::env::var(var) {
                Ok(v) if !var.is_empty() => out.push_str(&v),
                _ => {
                    out.push('%');
                    out.push_str(var);
                    out.push('%');
                }
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out.push_str(rest);
    if let Some(stripped) = out.strip_prefix('~') {
        if let Some(home) = dirs::home_dir() {
            return home.join(stripped.trim_start_matches(['\\', '/']));
        }
    }
    let p = PathBuf::from(&out);
    // "C:" alone means the current dir of that drive; treat it as the root.
    if out.len() == 2 && out.ends_with(':') {
        return PathBuf::from(format!("{out}\\"));
    }
    p
}

/// A path inside `dir` named `name` that does not exist yet:
/// `name`, `name (2)`, `name (3)`, ...
pub fn unique_target(dir: &Path, name: &str, is_dir: bool) -> PathBuf {
    unique_target_but(dir, name, is_dir, |_| false)
}

/// `unique_target`, also passing over the paths `taken` says are to be
/// used (by items not yet copied).
pub fn unique_target_but(dir: &Path, name: &str, is_dir: bool, taken: impl Fn(&Path) -> bool) -> PathBuf {
    let free = |p: &Path| std::fs::symlink_metadata(verbatim(p)).is_err() && !taken(p);
    let first = dir.join(name);
    if free(&first) {
        return first;
    }
    let p = Path::new(name);
    let (stem, ext) = match (is_dir, p.file_stem(), p.extension()) {
        (false, Some(s), Some(e)) => (
            s.to_string_lossy().into_owned(),
            Some(e.to_string_lossy().into_owned()),
        ),
        _ => (name.to_string(), None),
    };
    for n in 2.. {
        let candidate = match &ext {
            Some(e) => format!("{stem} ({n}).{e}"),
            None => format!("{stem} ({n})"),
        };
        let path = dir.join(candidate);
        if free(&path) {
            return path;
        }
    }
    unreachable!()
}

/// Renames (moves) `from` to `to` without replacing what is there: an item
/// at `to`, a broken link too, gives `ErrorKind::AlreadyExists`. In a
/// folder that tells upper and lower case apart, `README` is another item
/// than `readme`; elsewhere a change of case only renames the item itself.
/// On another drive, `ERROR_NOT_SAME_DEVICE` (it is not copied).
pub fn rename_no_replace(from: &Path, to: &Path) -> std::io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;
    if unsafe { MoveFileExW(verbatim_wide(from).as_ptr(), verbatim_wide(to).as_ptr(), 0) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}

/// `path` for the wide-string Win32 calls, whole (see `verbatim`).
pub fn verbatim_wide(path: &Path) -> Vec<u16> {
    use std::os::windows::ffi::OsStrExt;
    verbatim(path).as_os_str().encode_wide().chain(Some(0)).collect()
}

/// `path` as Windows is to take it, name for name: `\\?\C:\...` (a share's
/// `\\?\UNC\server\share\...`), of any length. Without it, Win32 takes the
/// dot or the space ending a name away (and the dot ending a folder's), and
/// `x.` (made by WSL, or out of a zip from elsewhere) would be `x`, another
/// item, deleted or written over in its place (#583). Only the spelling is
/// changed, nothing asked (it costs a copy of the path): `/` made `\`, `.`
/// and `..` taken away as Win32 takes them. A path not whole (relative,
/// `C:x`), or one with `\\?\` or `\\.\` already, is as it is.
pub fn verbatim(path: &Path) -> std::borrow::Cow<'_, Path> {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    const SEP: u16 = b'\\' as u16;
    const DOT: u16 = b'.' as u16;
    let wide: Vec<u16> = path.as_os_str().encode_wide().map(|c| if c == u16::from(b'/') { SEP } else { c }).collect();
    let letter = |c: u16| u8::try_from(c).is_ok_and(|c| c.is_ascii_alphabetic());
    let (mut whole, rest): (Vec<u16>, &[u16]) = match wide.as_slice() {
        [SEP, SEP, c, SEP, ..] if *c == u16::from(b'?') || *c == DOT => return path.into(),
        [d, c, SEP, rest @ ..] if letter(*d) && *c == u16::from(b':') => (r"\\?\".encode_utf16().chain([*d, *c, SEP]).collect(), rest),
        [SEP, SEP, rest @ ..] => {
            let mut parts = rest.splitn(3, |&c| c == SEP);
            match (parts.next(), parts.next()) {
                (Some(server), Some(share)) if !server.is_empty() && !share.is_empty() => {
                    let mut whole: Vec<u16> = r"\\?\UNC\".encode_utf16().collect();
                    whole.extend_from_slice(server);
                    whole.push(SEP);
                    whole.extend_from_slice(share);
                    whole.push(SEP);
                    (whole, parts.next().unwrap_or_default())
                }
                _ => return path.into(),
            }
        }
        _ => return path.into(),
    };
    let mut names: Vec<&[u16]> = Vec::new();
    for name in rest.split(|&c| c == SEP) {
        match name {
            [] | [DOT] => {}
            [DOT, DOT] => {
                names.pop();
            }
            name => names.push(name),
        }
    }
    for (i, name) in names.iter().enumerate() {
        if i > 0 {
            whole.push(SEP);
        }
        whole.extend_from_slice(name);
    }
    PathBuf::from(std::ffi::OsString::from_wide(&whole)).into()
}

/// Whether the shell takes `path` for another: a name in it ends in a dot
/// or a space (Win32 drops them from the last name, see `verbatim`; the
/// shell from every name). The shell does, whatever it is given: `\\?\` it
/// refuses, and even the item it lists itself as `x.` it deletes or puts in
/// the Recycle Bin as `x` (#583). Or takes no item by it: a name in it is
/// a device's alone (`CON`, `nul`, see `device_alone`), the item's or a
/// folder's above it. The shell fails on such a path (ERROR_BAD_DEVICE),
/// from its menu to the Recycle Bin, but its Properties of `nul` show the
/// device NUL's, as other programs open that device for it (#608).
pub fn win32_alters(path: &Path) -> bool {
    altered_name(path).is_some()
}

/// The first name in `path` ending in a dot or a space, or a device's
/// alone (see `win32_alters`), as spelled there. Only the spelling is
/// looked along, once, the last character of each name, and the others of
/// one no longer than a device's: it is asked of each item drawn and each
/// folder read (#592, #608).
pub fn altered_name(path: &Path) -> Option<&std::ffi::OsStr> {
    path.components().find_map(|c| match c {
        std::path::Component::Normal(name) if ends_altered(name) || device_alone(name) => Some(name),
        _ => None,
    })
}

/// The first name in `path` the shell is not to open it by, show its
/// Properties by or start a program in it by (`platform::shell_opens`),
/// as spelled there (#610): one ending in a dot or a space (as
/// `altered_name`), `nul` alone in any folder of it (the shell fails to
/// open an item in that folder, ERROR_BAD_DEVICE, and no program starts in
/// it, Win32 taking it for the device NUL), or, of the item itself
/// (`item`), a device's name alone (the shell takes no item by it, and
/// Properties of `nul` are the device's). Another device's name in a folder
/// above (`CON\in.txt`, `AUX\in.cmd`) is not: on Windows 11 the shell
/// opens such an item and shows its Properties, and a program starts in
/// such a folder, as in any other (the menus and the rest, which take the
/// item by its name, do not: `altered_name`). Only the spelling is looked
/// along.
pub fn unopened_name(path: &Path, item: bool) -> Option<&std::ffi::OsStr> {
    let mut names = path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(name) => Some(name),
            _ => None,
        })
        .peekable();
    while let Some(name) = names.next() {
        let last = names.peek().is_none();
        if ends_altered(name) || name.eq_ignore_ascii_case("nul") || (item && last && device_alone(name)) {
            return Some(name);
        }
    }
    None
}

/// Whether `name` ends in a dot or a space, which Win32 and the shell
/// take away (`x` for `x.`, #583).
fn ends_altered(name: &std::ffi::OsStr) -> bool {
    matches!(name.as_encoded_bytes().last(), Some(b'.' | b' '))
}

/// Whether `name` is one Windows keeps for a device, alone (`CON`, `nul`,
/// `COM1`; see `kept_for_device`): the shell takes no item by it, nor by a
/// path through it, and Win32 takes `nul` ending a path for the device NUL
/// (Windows 11 that one alone, Windows of before each of them, #608). One
/// with an extension (`CON.txt`) the shell takes for the item on Windows
/// 11. Only the spelling is looked at.
pub fn device_alone(name: &std::ffi::OsStr) -> bool {
    let bytes = name.as_encoded_bytes();
    bytes.len() <= "CONOUT$".len() && kept_for_device(bytes) && !bytes.contains(&b'.')
}

/// `path` for Win32 to read the item itself: `verbatim` when it would take
/// it for another (`win32_alters`: `x` for `x.`, #592; the device NUL for
/// `nul`, #608) or might (`whole_for_win32`), else as it is. The folders
/// listed and the files previewed are read so: nothing is asked of the
/// file system, nor copied but for such a name.
pub fn exact(path: &Path) -> std::borrow::Cow<'_, Path> {
    if whole_for_win32(path) {
        verbatim(path)
    } else {
        path.into()
    }
}

/// Whether Win32 is to be given `path` whole (`verbatim`) to take the item
/// itself: one it takes for another (`win32_alters`), or a name in it is
/// kept for a device with an extension too (`CON.txt`, `nul.tar.gz`, see
/// `kept_for_device`). Windows 11 takes those for the items, but Windows of
/// before, as "Naming Files, Paths, and Namespaces" has it, for the device
/// (#608): given whole, either takes the item. Only the spelling is looked
/// along.
pub fn whole_for_win32(path: &Path) -> bool {
    path.components().any(|c| matches!(c, std::path::Component::Normal(name) if ends_altered(name) || kept_for_device(name.as_encoded_bytes())))
}

/// Returns the i18n key of the problem when `name` is not a valid file name.
pub fn validate_name(name: &str) -> Result<(), &'static str> {
    if name.trim().is_empty() {
        return Err("error.name_empty");
    }
    if name == "." || name == ".." {
        return Err("error.name_invalid");
    }
    if name
        .chars()
        .any(|c| matches!(c, '\\' | '/' | ':' | '*' | '?' | '"' | '<' | '>' | '|') || c < ' ')
    {
        return Err("error.name_chars");
    }
    if name.ends_with('.') || name.ends_with(' ') {
        return Err("error.name_trailing");
    }
    if kept_for_device(name.as_bytes()) {
        return Err("error.name_reserved");
    }
    Ok(())
}

/// Whether Windows keeps `name` for a device, a name Explorer refuses
/// (#597): CON, PRN, AUX, NUL, COM1 to COM9 and LPT1 to LPT9 (¹, ² or ³
/// for the digit too), as "Naming Files, Paths, and Namespaces" lists
/// them, and CONIN$ and CONOUT$, which Win32 takes for the console as it
/// takes CON (`RtlIsDosDeviceName_U`). In any case (ASCII's, as Win32),
/// alone or before an extension (`NUL.txt`, `nul.tar.gz`), spaces before
/// its dot or not (`CON .txt`): so the page has it, though Windows 11
/// takes for the device the name alone only. COM0, COM10 or CONSOLE are
/// names as any other. Only the spelling is looked at, in UTF-8 (a path's
/// name as `OsStr::as_encoded_bytes` has it, the same for these).
fn kept_for_device(name: &[u8]) -> bool {
    // Most names are told by their first letter: asked of each item drawn.
    if !matches!(name.first().map(|c| c | 0x20), Some(b'a' | b'c' | b'l' | b'n' | b'p')) {
        return false;
    }
    let base = name.split(|&c| c == b'.').next().unwrap_or_default();
    let base = &base[..base.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1)];
    if [&b"CON"[..], b"PRN", b"AUX", b"NUL", b"CONIN$", b"CONOUT$"].iter().any(|d| base.eq_ignore_ascii_case(d)) {
        return true;
    }
    base.len() > 3
        && (base[..3].eq_ignore_ascii_case(b"COM") || base[..3].eq_ignore_ascii_case(b"LPT"))
        && matches!(&base[3..], [b'1'..=b'9'] | [0xC2, 0xB9 | 0xB2 | 0xB3])
}

/// `(label key or None for the folder name, path)` of the standard places,
/// whether they are there or not (see `probe`).
pub fn known_folders() -> Vec<(Option<&'static str>, PathBuf)> {
    let home = dirs::home_dir();
    let items: [(Option<&str>, Option<PathBuf>); 9] = [
        (None, home.clone()),
        (Some("place.desktop"), dirs::desktop_dir()),
        (Some("place.downloads"), dirs::download_dir()),
        (Some("place.documents"), dirs::document_dir()),
        (Some("place.music"), dirs::audio_dir()),
        (Some("place.pictures"), dirs::picture_dir()),
        (Some("place.videos"), dirs::video_dir()),
        (Some("place.recycle_bin"), Some(PathBuf::from(r"C:\$Recycle.Bin"))),
        (Some("place.favorites"), home.map(|h| h.join("Favorites"))),
    ];
    items
        .into_iter()
        .filter_map(|(k, p)| p.map(|p| (k, p)))
        .collect()
}

/// `dirs` for the app in tests: while the test on this thread has set a
/// home folder of its own (an empty one), that folder and the places in it
/// in place of the user's, so that a tab closed, a window left without tabs
/// or a place of the sidebar does not list the user's folders, nor size
/// them or make their files' thumbnails; the user's when none is set.
#[cfg(test)]
pub mod test_dirs {
    use std::cell::RefCell;
    use std::path::PathBuf;

    thread_local! {
        static HOME: RefCell<Option<PathBuf>> = const { RefCell::new(None) };
    }

    /// Sets (with `None`, clears) the home folder of this thread's test.
    pub fn set_home(home: Option<PathBuf>) {
        HOME.with(|h| *h.borrow_mut() = home);
    }

    fn home() -> Option<PathBuf> {
        HOME.with(|h| h.borrow().clone())
    }

    /// `name` in this test's home folder, or the user's folder.
    fn place(name: &str, real: fn() -> Option<PathBuf>) -> Option<PathBuf> {
        match home() {
            Some(h) => Some(h.join(name)),
            None => real(),
        }
    }

    pub fn home_dir() -> Option<PathBuf> {
        home().or_else(::dirs::home_dir)
    }

    pub fn desktop_dir() -> Option<PathBuf> {
        place("Desktop", ::dirs::desktop_dir)
    }

    pub fn download_dir() -> Option<PathBuf> {
        place("Downloads", ::dirs::download_dir)
    }

    pub fn document_dir() -> Option<PathBuf> {
        place("Documents", ::dirs::document_dir)
    }

    pub fn audio_dir() -> Option<PathBuf> {
        place("Music", ::dirs::audio_dir)
    }

    pub fn picture_dir() -> Option<PathBuf> {
        place("Pictures", ::dirs::picture_dir)
    }

    pub fn video_dir() -> Option<PathBuf> {
        place("Videos", ::dirs::video_dir)
    }
}

/// Makes `link` a junction to `target`, for tests. `mklink` runs without a
/// window: a test run has no console, so it would get a terminal window of
/// its own each time.
#[cfg(test)]
pub fn make_junction(link: &Path, target: &Path) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let made = std::process::Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .unwrap();
    assert!(made.status.success(), "mklink /J {}: {made:?}", link.display());
}

/// Makes the empty folder `dir` tell upper and lower case apart, for tests
/// (`fsutil file setCaseSensitiveInfo`, without a window as `make_junction`
/// runs). `false` where Windows cannot (no WSL feature, a FAT drive...).
#[cfg(test)]
pub fn make_case_sensitive(dir: &Path) -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    std::process::Command::new("fsutil")
        .args(["file", "setCaseSensitiveInfo"])
        .arg(dir)
        .arg("enable")
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn network_paths_go_up_through_the_server() {
        assert_eq!(unc_server(Path::new(r"\\NAS")), Some(r"\\NAS".into()));
        assert_eq!(unc_server(Path::new(r"\\NAS\")), Some(r"\\NAS".into()));
        assert_eq!(unc_server(Path::new(r"\\NAS\Books")), None);
        assert_eq!(unc_server(Path::new(r"\\?\C:\x")), None);
        assert_eq!(unc_share_server(Path::new(r"\\NAS\Books")), Some(r"\\NAS".into()));
        assert_eq!(unc_share_server(Path::new(r"\\NAS\Books\")), Some(r"\\NAS".into()));
        assert_eq!(unc_share_server(Path::new(r"\\NAS\Books\a")), None);
        assert_eq!(parent_dir(Path::new(r"\\NAS\Books\a")), PathBuf::from(r"\\NAS\Books\"));
        assert_eq!(parent_dir(Path::new(r"\\NAS\Books")), PathBuf::from(r"\\NAS"));
        assert_eq!(parent_dir(Path::new(r"\\NAS")), PathBuf::from(crate::shell::NETWORK));
        assert_eq!(parent_dir(Path::new(r"\\wsl.localhost")), PathBuf::new());
        assert_eq!(parent_dir(Path::new(crate::shell::NETWORK)), PathBuf::new());
        assert_eq!(display_name(Path::new(r"\\NAS\Books")), "Books");
        assert_eq!(display_name(Path::new(r"\\NAS")), "NAS");
        assert_eq!(parent_dir(Path::new(r"C:\a\b")), PathBuf::from(r"C:\a"));
    }

    #[test]
    fn places_are_compared_as_windows_names_are() {
        assert!(same_spelling(Path::new(r"C:\Work\a"), Path::new(r"c:\work\A")));
        assert!(!same_spelling(Path::new(r"C:\Work\a"), Path::new(r"C:\Work\a\b")));
        assert!(same_place(Path::new(r"\\NAS\Books"), Path::new(r"\\nas\books")), "unreachable: by the spelling");
        assert!(is_within(Path::new(r"c:\nowhere\x\sub"), Path::new(r"C:\Nowhere\X")));
        assert!(!is_within(Path::new(r"C:\nowhere\xy"), Path::new(r"C:\nowhere\x")));

        let dir = std::env::temp_dir().join(format!("filer_place_{}", std::process::id()));
        let target = dir.join("Target");
        std::fs::create_dir_all(target.join("sub")).unwrap();
        let upper = PathBuf::from(dir.to_string_lossy().to_uppercase());
        assert!(same_place(&dir.join("Target"), &upper.join("TARGET")));
        assert!(is_within(&upper.join("TARGET").join("SUB"), &target));
        // A link (junction) to the folder: one place through it, but the
        // link itself may go into the folder it points to.
        let link = dir.join("link");
        make_junction(&link, &target);
        assert!(same_place(&link.join("sub"), &target.join("sub")));
        assert!(!is_within(&target.join("sub"), &link));
        assert!(is_within(&link.join("sub"), &target));
        std::fs::remove_dir(&link).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Run only where a folder can be made to tell case apart.
    #[test]
    fn places_differ_by_case_where_the_folder_tells_it_apart() {
        let dir = std::env::temp_dir().join(format!("filer_place_case_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        if !make_case_sensitive(&dir) {
            eprintln!("skipped: a folder cannot be made to tell case apart here");
            std::fs::remove_dir_all(&dir).unwrap();
            return;
        }
        std::fs::create_dir_all(dir.join("a").join("sub")).unwrap();
        std::fs::create_dir(dir.join("A")).unwrap();
        assert!(!same_place(&dir.join("a"), &dir.join("A")));
        assert!(!is_within(&dir.join("A"), &dir.join("a")));
        assert!(!is_within(&dir.join("A").join("sub"), &dir.join("a")), "not there yet");
        assert!(is_within(&dir.join("a").join("sub"), &dir.join("a")));
        assert!(!same_place(&dir.join("new"), &dir.join("NEW")), "neither there");
        // The folders above do not: spelled otherwise, they are the same.
        let upper = PathBuf::from(dir.to_string_lossy().to_uppercase());
        assert!(same_place(&upper.join("a"), &dir.join("a")));
        assert!(same_place(&upper.join("new"), &dir.join("new")));
        assert!(is_within(&upper.join("a").join("sub"), &dir.join("a")));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn wsl_folders_tell_case_apart_but_for_windows_drives() {
        assert!(in_wsl(Path::new(r"\\wsl.localhost\Ubuntu\home\me")));
        assert!(in_wsl(Path::new(r"\\wsl$\Ubuntu")));
        assert!(in_wsl(Path::new(r"\\?\UNC\wsl.localhost\Ubuntu\home")));
        assert!(in_wsl(Path::new(r"\\WSL.LOCALHOST\Ubuntu\mntx")));
        assert!(!in_wsl(Path::new(r"\\wsl.localhost\Ubuntu\mnt\c\Work")));
        assert!(!in_wsl(Path::new(r"\\wsl$\Ubuntu\mnt\d")));
        assert!(!in_wsl(Path::new(r"\\wsl$\Ubuntu\mnt")));
        assert!(!in_wsl(Path::new(r"\\wsl.localhost")));
        assert!(!in_wsl(Path::new(r"\\nas\share\a")));
        assert!(!in_wsl(Path::new(r"C:\Work")));
    }

    #[test]
    fn a_rename_never_replaces_another_item() {
        use std::io::ErrorKind::AlreadyExists;
        let names = |d: &Path| {
            let mut n: Vec<String> = std::fs::read_dir(d).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
            n.sort();
            n
        };
        let dir = std::env::temp_dir().join(format!("filer_no_replace_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("folder")).unwrap();
        std::fs::write(dir.join("a.txt"), b"a").unwrap();
        std::fs::write(dir.join("b.txt"), b"b").unwrap();
        assert_eq!(rename_no_replace(&dir.join("a.txt"), &dir.join("b.txt")).unwrap_err().kind(), AlreadyExists);
        assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"b");
        assert_eq!(rename_no_replace(&dir.join("a.txt"), &dir.join("folder")).unwrap_err().kind(), AlreadyExists);
        // Only the case changed: the item itself, a file or a folder.
        rename_no_replace(&dir.join("a.txt"), &dir.join("A.TXT")).unwrap();
        rename_no_replace(&dir.join("folder"), &dir.join("Folder")).unwrap();
        assert_eq!(names(&dir), ["A.TXT", "Folder", "b.txt"]);
        // A path longer than MAX_PATH.
        let deep = dir.join("Folder").join("d".repeat(120)).join("e".repeat(120));
        std::fs::create_dir_all(&deep).unwrap();
        std::fs::write(deep.join("x.txt"), b"x").unwrap();
        rename_no_replace(&deep.join("x.txt"), &deep.join("y.txt")).unwrap();
        assert!(deep.join("y.txt").exists() && !deep.join("x.txt").exists());
        // A broken link is there too (when links can be made).
        if std::os::windows::fs::symlink_file(dir.join("gone"), dir.join("link")).is_ok() {
            assert_eq!(rename_no_replace(&dir.join("b.txt"), &dir.join("link")).unwrap_err().kind(), AlreadyExists);
            assert_eq!(std::fs::read(dir.join("b.txt")).unwrap(), b"b");
            std::fs::remove_file(dir.join("link")).unwrap();
        }
        // A folder telling upper and lower case apart (when it can be made
        // so): `README` is another file than `readme`.
        let exact = dir.join("exact");
        std::fs::create_dir(&exact).unwrap();
        let sensitive = {
            use std::os::windows::process::CommandExt;
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            std::process::Command::new("fsutil")
                .args(["file", "setCaseSensitiveInfo"])
                .arg(&exact)
                .arg("enable")
                .creation_flags(CREATE_NO_WINDOW)
                .output()
                .is_ok_and(|o| o.status.success())
        };
        if sensitive {
            std::fs::write(exact.join("readme"), b"lower").unwrap();
            std::fs::write(exact.join("README"), b"UPPER").unwrap();
            assert_eq!(rename_no_replace(&exact.join("readme"), &exact.join("README")).unwrap_err().kind(), AlreadyExists);
            assert_eq!(names(&exact), ["README", "readme"]);
            assert_eq!(std::fs::read(exact.join("README")).unwrap(), b"UPPER");
            std::fs::remove_file(exact.join("README")).unwrap();
            rename_no_replace(&exact.join("readme"), &exact.join("README")).unwrap();
            assert_eq!(names(&exact), ["README"]);
        } else {
            eprintln!("a folder telling case apart could not be made: not tried");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn paths_are_made_whole_by_their_spelling_alone() {
        let whole = |p: &str| verbatim(Path::new(p)).to_string_lossy().into_owned();
        assert_eq!(whole(r"C:\a\x."), r"\\?\C:\a\x.");
        assert_eq!(whole(r"c:\a\x "), r"\\?\c:\a\x ");
        assert_eq!(whole(r"C:\"), r"\\?\C:\");
        assert_eq!(whole(r"C:/a/./b//c/../x."), r"\\?\C:\a\b\x.", "`/`, `.` and `..` as Win32 takes them");
        assert_eq!(whole(r"C:\a\..\..\x"), r"\\?\C:\x", "not above the drive");
        assert_eq!(whole(r"C:\a\d.\"), r"\\?\C:\a\d.");
        assert_eq!(whole(r"\\nas\share\x."), r"\\?\UNC\nas\share\x.");
        assert_eq!(whole(r"\\nas\share"), r"\\?\UNC\nas\share\");
        assert_eq!(whole(r"\\nas\share\..\x"), r"\\?\UNC\nas\share\x", "not above the share");
        // Not whole, or whole already: as they are.
        for p in [r"\\?\C:\a\x.", r"\\?\UNC\nas\share\x", r"\\.\pipe\x", r"a\x.", r"C:a", r"\a", r"\\nas", r"\\nas\", ""] {
            assert_eq!(whole(p), p);
            assert!(matches!(verbatim(Path::new(p)), std::borrow::Cow::Borrowed(_)), "{p}");
        }
        // Long or not, given `\\?\` once.
        let long = format!(r"C:\{}\x.txt", "d".repeat(300));
        assert_eq!(whole(&long), format!(r"\\?\{long}"));
        assert_eq!(verbatim_wide(Path::new(&long)), format!("\\\\?\\{long}\0").encode_utf16().collect::<Vec<_>>());
        // Names Win32 would change.
        assert!(win32_alters(Path::new(r"C:\a\x.")) && win32_alters(Path::new(r"C:\a\x ")) && win32_alters(Path::new(r"C:\d.\x")));
        assert!(win32_alters(Path::new(r"\\?\C:\a\x.")));
        assert!(!win32_alters(Path::new(r"C:\a\x.txt")) && !win32_alters(Path::new(r"C:\a\.git")) && !win32_alters(Path::new(r"C:\a\.\x")));
    }

    /// A name Windows keeps for a device, alone (`CON`, `nul`), is one the
    /// shell takes no item by, in any folder of the path (it fails with
    /// ERROR_BAD_DEVICE), and Win32 takes the last `nul` for the device
    /// (#608): handed to neither. With an extension (`CON.txt`), the shell
    /// takes the item on Windows 11; Win32 is given it whole all the same,
    /// as Windows of before took it for the device. Spelling alone.
    #[test]
    fn names_kept_for_devices_are_told_by_their_spelling() {
        let alters = |p: &str| win32_alters(Path::new(p));
        for p in [r"C:\a\CON", r"C:\a\nul", r"C:\a\Nul\in.txt", r"C:\a\con\b\c.txt", r"\\?\C:\a\NUL", r"C:\a\Com1", "C:\\a\\lpt\u{b9}", r"C:\a\conin$", r"C:\a\CONOUT$\x", r"\\nas\share\aux"] {
            assert!(alters(p), "{p}");
        }
        for p in [r"C:\a\CON.txt", r"C:\a\nul.tar.gz", r"C:\a\nul.tar.gz\in.txt", r"C:\a\CONSOLE", r"C:\a\COM10", r"C:\a\NULL", r"C:\a\x.CON", r"C:\a\b.txt", r"C:\a\COM0", r"C:\a\ CON"] {
            assert!(!alters(p), "{p}");
        }
        assert_eq!(altered_name(Path::new(r"C:\a\CON\in.txt")).and_then(|n| n.to_str()), Some("CON"));
        assert_eq!(altered_name(Path::new(r"C:\a\x.\nul")).and_then(|n| n.to_str()), Some("x."), "the first");
        let whole = |p: &str| matches!(exact(Path::new(p)), std::borrow::Cow::Owned(_));
        for p in [r"C:\a\nul", r"C:\a\CON\in.txt", r"C:\a\CON.txt", r"C:\a\nul.tar.gz", r"C:\a\nul.tar.gz\in.txt", r"C:\a\aux .log", r"C:\a\x."] {
            assert!(whole(p), "{p}");
        }
        for p in [r"C:\a\CONSOLE.txt", r"C:\a\b.txt", r"C:\a\COM10.txt", r"C:\a\NULL.txt"] {
            assert!(!whole(p), "{p}");
        }
        assert_eq!(exact(Path::new(r"C:\a\nul")).to_string_lossy(), r"\\?\C:\a\nul");
    }

    /// Opening, Properties and a terminal are refused fewer names (#610):
    /// one ending in a dot or a space, and `nul`, in any folder; a device's
    /// name alone of the item itself (`item`) only. Spelling alone.
    #[test]
    fn the_names_opening_is_refused_by_are_told_by_their_spelling() {
        let unopened = |p: &str, item: bool| unopened_name(Path::new(p), item).map(|n| n.to_string_lossy().into_owned());
        for (p, name) in [(r"C:\a\CON", "CON"), (r"C:\a\aux", "aux"), (r"C:\a\Com1", "Com1"), (r"C:\a\CONIN$", "CONIN$"), (r"C:\a\nul", "nul"), (r"C:\a\NUL\in.txt", "NUL"), (r"C:\a\x.\CON", "x."), (r"C:\a\CON\x \in.txt", "x "), (r"\\?\C:\a\b\PRN", "PRN"), ("C:\\a\\lpt\u{b9}", "lpt\u{b9}")] {
            assert_eq!(unopened(p, true).as_deref(), Some(name), "{p}");
        }
        for p in [r"C:\a\CON\in.txt", r"C:\a\AUX\b\c.cmd", r"C:\a\COM3\in.txt", r"C:\a\CONIN$\x", r"C:\a\CON.txt", r"C:\a\nul.tar.gz", r"C:\a\nul.d\in.txt", r"C:\a\NULL\x", r"C:\a\b.txt"] {
            assert_eq!(unopened(p, true), None, "{p}");
        }
        // A folder a program starts in: named as a device or not, but `nul`.
        for p in [r"C:\a\CON", r"C:\a\COM3", r"C:\a\CON\sub", r"C:\a\conout$"] {
            assert_eq!(unopened(p, false), None, "{p}");
        }
        for (p, name) in [(r"C:\a\nul", "nul"), (r"C:\a\q\Nul\sub", "Nul"), (r"C:\a\d.", "d."), (r"C:\a\CON\d \x", "d ")] {
            assert_eq!(unopened(p, false).as_deref(), Some(name), "{p}");
        }
    }

    #[test]
    fn a_name_ending_in_a_dot_or_a_space_is_that_item() {
        // `x.` and `x` side by side (#583), made and removed whole: without
        // `\\?\`, Win32 takes `x.` for `x`.
        let dir = std::env::temp_dir().join(format!("filer_dot_names_{}", std::process::id()));
        let at = |name: &str| verbatim(&dir.join(name)).into_owned();
        let _ = std::fs::remove_dir_all(at(""));
        let make = |name: &str| {
            std::fs::create_dir_all(at(name)).unwrap();
            std::fs::write(at(name).join("is.txt"), name).unwrap();
        };
        make("x");
        make("y");
        // Free while `x` is there.
        assert_eq!(unique_target(&dir, "x.", true), dir.join("x."));
        assert_eq!(unique_target(&dir, "y ", true), dir.join("y "));
        make("x.");
        make("y ");
        // Another place than `x`, not in it.
        assert!(same_place(&dir.join("x."), &dir.join("x.")) && !same_place(&dir.join("x."), &dir.join("x")));
        assert!(!is_within(&dir.join("x."), &dir.join("x")));
        // Renamed itself.
        let is = |name: &str| std::fs::read_to_string(at(name).join("is.txt")).ok();
        rename_no_replace(&dir.join("x."), &dir.join("z")).unwrap();
        rename_no_replace(&dir.join("y "), &dir.join("w")).unwrap();
        assert_eq!([is("x"), is("z"), is("y"), is("w")], [Some("x".into()), Some("x.".into()), Some("y".into()), Some("y ".into())]);
        assert_eq!([is("x."), is("y ")], [None, None]);
        std::fs::remove_dir_all(at("")).unwrap();
    }

    /// What is read of a folder or a file whose name (or a folder's above
    /// it) ends in a dot or a space is that item's (#592): Win32 would read
    /// `x` for `x.`, and the listing would show `x`'s items under `x.`. Its
    /// items are spelled from the path given, not with `\\?\`. A path typed
    /// with a dot that only the item without it has is no folder: not taken
    /// for that one (#592's 6).
    #[test]
    fn what_is_read_of_a_name_ending_in_a_dot_or_a_space_is_that_items() {
        let dir = std::env::temp_dir().join(format!("filer_dot_reads_{}", std::process::id()));
        let at = |name: &str| verbatim(&dir.join(name)).into_owned();
        let _ = std::fs::remove_dir_all(at(""));
        for d in [r"x\t", r"x.\s", r"y.", r"z \u", "w", r"d.\in"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        for (f, text) in [(r"x\in.txt", "x"), (r"x.\in.txt", "x.."), (r"y.\in.txt", "y."), (r"z \in.txt", "z  "), ("f.txt", "plain"), ("f.txt.", "dot!"), (r"d.\in\f.txt", "d.")] {
            std::fs::write(at(f), text).unwrap();
        }
        let listed = |p: &Path| -> Vec<(PathBuf, u64)> {
            let mut v: Vec<(PathBuf, u64)> = read_dir(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).into_iter().map(|e| (e.path, e.size)).collect();
            v.sort();
            v
        };
        let x_dot = dir.join("x.");
        assert_eq!(listed(&x_dot), [(x_dot.join("in.txt"), 3), (x_dot.join("s"), 0)], "x.'s items, not x's");
        assert_eq!(listed(&dir.join("y.")), [(dir.join("y.").join("in.txt"), 2)], "y. alone");
        assert_eq!(listed(&dir.join("z ")), [(dir.join("z ").join("in.txt"), 3), (dir.join("z ").join("u"), 0)], "z_ alone");
        assert_eq!(listed(&dir.join("d.").join("in")), [(dir.join("d.").join("in").join("f.txt"), 2)], "in d.");
        assert_eq!(list_subdirs(&x_dot, true), [x_dot.join("s")]);
        let mut names: Vec<_> = items(&x_dot).unwrap().map(|e| e.file_name()).collect();
        names.sort();
        assert_eq!(names, ["in.txt", "s"]);
        assert!(is_folder(&dir.join("y.")) && is_folder(&x_dot) && is_folder(&dir.join("d.").join("in")));
        assert!(!is_folder(&dir.join("w.")), "w. typed is not w");
        assert!(!is_folder(&dir.join("f.txt.")), "a file");
        assert_eq!(crate::textload::load_text(&dir.join("f.txt.")).unwrap().map(|t| t.0), Some("dot!".to_string()));
        assert_eq!(crate::textload::load_text(&dir.join("f.txt")).unwrap().map(|t| t.0), Some("plain".to_string()));
        std::fs::remove_dir_all(at("")).unwrap();
    }

    /// What is read of an item named as a device (`nul`, a folder `nul`,
    /// `CON`, `CON.txt`, made otherwise) is that item's (#608): Win32 takes
    /// the last `nul` of a path for the device NUL (Windows 11; older
    /// Windows each of them), which reads as empty and is no folder.
    #[test]
    fn what_is_read_of_an_item_named_as_a_device_is_that_items() {
        let dir = std::env::temp_dir().join(format!("filer_device_reads_{}", std::process::id()));
        let at = |name: &str| verbatim(&dir.join(name)).into_owned();
        let _ = std::fs::remove_dir_all(at(""));
        for d in ["CON", r"q\nul", "nul.tar.gz.d"] {
            std::fs::create_dir_all(at(d)).unwrap();
        }
        for (f, text) in [("nul", "nul file"), ("CON.txt", "CON.txt text"), (r"CON\in.txt", "in CON"), (r"q\nul\in.txt", "in nul"), (r"q\con", "con file")] {
            std::fs::write(at(f), text).unwrap();
        }
        let listed = |p: &Path| -> Vec<(String, u64, bool)> {
            let mut v: Vec<_> = read_dir(p).unwrap_or_else(|e| panic!("{}: {e}", p.display())).into_iter().map(|e| (display_name(&e.path), e.size, e.is_dir)).collect();
            v.sort();
            v
        };
        let q_nul = dir.join("q").join("nul");
        assert!(is_folder(&q_nul), "the folder nul");
        assert!(is_folder(&dir.join("CON")) && is_folder(&dir.join("nul.tar.gz.d")));
        assert!(!is_folder(&dir.join("nul")), "a file");
        assert_eq!(listed(&q_nul), [("in.txt".to_string(), 6, false)]);
        assert_eq!(listed(&dir.join("q")), [("con".to_string(), 8, false), ("nul".to_string(), 0, true)]);
        assert_eq!(list_subdirs(&dir.join("q"), true), [q_nul.clone()]);
        assert_eq!(crate::textload::load_text(&dir.join("nul")).ok().flatten().map(|t| t.0), Some("nul file".to_string()), "the file nul");
        assert_eq!(crate::textload::load_text(&dir.join("CON.txt")).ok().flatten().map(|t| t.0), Some("CON.txt text".to_string()));
        assert_eq!(crate::textload::load_text(&q_nul.join("in.txt")).ok().flatten().map(|t| t.0), Some("in nul".to_string()));
        assert_eq!(crate::textload::load_text(&dir.join("q").join("con")).ok().flatten().map(|t| t.0), Some("con file".to_string()));
        std::fs::remove_dir_all(at("")).unwrap();
    }

    #[test]
    fn a_shortcut_to_a_folder_leads_to_the_folder() {
        crate::shell::com_init();
        let dir = std::env::temp_dir().join(format!("filer_lnk_{}", std::process::id()));
        let target = dir.join("target folder");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(dir.join("file.txt"), b"x").unwrap();
        crate::shell::create_shortcut(&target, &dir.join("to folder.lnk")).unwrap();
        crate::shell::create_shortcut(&dir.join("file.txt"), &dir.join("to file.lnk")).unwrap();
        // Compared as canonical paths: the temporary folder can come in its
        // short (8.3) form, the shortcut's target in its long one.
        let found = folder_shortcut(&dir.join("to folder.lnk")).map(|p| std::fs::canonicalize(p).unwrap());
        assert_eq!(found, Some(std::fs::canonicalize(&target).unwrap()));
        assert_eq!(folder_shortcut(&dir.join("to file.lnk")), None, "a shortcut to a file is opened");
        assert_eq!(folder_shortcut(&dir.join("file.txt")), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_shortcut_dragged_over_is_read_off_the_ui_thread() {
        crate::shell::com_init();
        let dir = std::env::temp_dir().join(format!("filer_lnk_drop_{}", std::process::id()));
        let target = dir.join("target folder");
        std::fs::create_dir_all(&target).unwrap();
        let lnk = dir.join("to folder.lnk");
        crate::shell::create_shortcut(&target, &lnk).unwrap();
        let e = Entry::from_metadata(lnk.clone(), &std::fs::metadata(&lnk).unwrap());
        let ctx = egui::Context::default();
        // As a share that does not answer: the drag goes on meanwhile.
        HELD_PATHS.lock().unwrap().push(lnk.clone());
        let held = lnk.clone();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_secs(1));
            HELD_PATHS.lock().unwrap().retain(|p| *p != held);
        });
        let start = std::time::Instant::now();
        assert!(matches!(file_drop(&e, &ctx), Some(FileDrop::Reading)));
        assert!(matches!(file_drop(&e, &ctx), Some(FileDrop::Reading)), "read once");
        assert!(start.elapsed() < std::time::Duration::from_millis(500), "waited {:?}", start.elapsed());
        release.join().unwrap();
        let start = std::time::Instant::now();
        let found = loop {
            match file_drop(&e, &ctx) {
                Some(FileDrop::Reading) if start.elapsed() < std::time::Duration::from_secs(5) => std::thread::sleep(std::time::Duration::from_millis(10)),
                Some(FileDrop::Folder(f)) => break Some(std::fs::canonicalize(f).unwrap()),
                _ => break None,
            }
        };
        assert_eq!(found, Some(std::fs::canonicalize(&target).unwrap()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A folder is read (its items, its folders, a walk through it, whether
    /// it is one) with the end of the process held off, as one on Google
    /// Drive's drive must be: a process ending while it is opened stays
    /// behind for good (#548).
    #[test]
    fn folders_are_read_with_the_end_of_the_process_held_off() {
        let dir = std::env::temp_dir().join(format!("filer_held_off_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("sub").join("a.txt"), "x").unwrap();
        let d = dir.clone();
        assert_eq!(crate::platform::held_off(&dir, move || read_dir(&d).map(|v| v.len()).ok()), (true, Some(1)), "items");
        let d = dir.clone();
        assert_eq!(crate::platform::held_off(&dir, move || list_subdirs(&d, true)), (true, vec![dir.join("sub")]), "folders");
        let d = dir.clone();
        assert_eq!(crate::platform::held_off(&dir, move || is_folder(&d)), (true, true), "a folder");
        let d = dir.clone();
        assert_eq!(crate::platform::held_off(&dir, move || walked(&d, walkdir::WalkDir::new(&d).into_iter()).count()), (true, 3), "walked");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Reads the folder `FILER_HELD_OFF_STRESS` names (one on Google Drive's
    /// drive) on many threads, which go on as the test ends until the
    /// process is ending: it must end all the same, not stay behind (#548).
    /// Run alone (`--ignored --exact --nocapture`) from a copy of the test
    /// executable: a process left behind keeps its file locked until
    /// Windows restarts. Tells when the test ended (milliseconds since
    /// 1970), to see how long the process took to end after it.
    #[test]
    #[ignore]
    fn a_process_ending_while_folders_are_read_ends() {
        let Some(dir) = std::env::var_os("FILER_HELD_OFF_STRESS").map(PathBuf::from) else { return };
        for _ in 0..42 {
            let dir = dir.clone();
            std::thread::spawn(move || loop {
                let _ = read_dir(&dir);
                let _ = is_folder(&dir);
                if asked(&dir, || std::fs::metadata(&dir)).is_err_and(|e| e.kind() == std::io::ErrorKind::Interrupted) {
                    return;
                }
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        println!("test ended at {}", SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).unwrap().as_millis());
    }

    #[test]
    fn types_come_from_the_shell() {
        let folder = ext_type_label("", true);
        assert!(!folder.is_empty());
        let txt = ext_type_label("txt", false);
        assert!(!txt.is_empty());
        assert_ne!(txt, ext_type_label("png", false), "different kinds have different names");
        // The same answer twice (remembered).
        assert_eq!(txt, ext_type_label("TXT", false));
    }

    #[test]
    fn sizes_use_binary_units_with_one_decimal_cut_off() {
        assert_eq!(format_size(517), "517 B");
        assert_eq!(format_size(1042), "1 KiB");
        assert_eq!(format_size(1728), "1.6 KiB");
        assert_eq!(format_size(110_253), "107.6 KiB");
        assert_eq!(format_size(5459), "5.3 KiB");
        assert_eq!(format_size(5 * 1024 * 1024 * 1024), "5 GiB");
        assert_eq!(format_size(1023 * 1024 + 1023), "1023.9 KiB");
    }

    #[test]
    fn natural_order() {
        let mut v = vec!["file10.txt", "File2.txt", "file1.txt", "a", "B"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["a", "B", "file1.txt", "File2.txt", "file10.txt"]);
        // Leading zeros do not count, but break a tie; so does the case.
        assert_eq!(natural_cmp("x007y", "x7z"), Ordering::Less);
        assert_eq!(natural_cmp("x007", "x7"), "x007".cmp("x7"));
        assert_eq!(natural_cmp("Abc", "abc"), "Abc".cmp("abc"));
        assert_eq!(natural_cmp("v1.10", "v1.9"), Ordering::Greater);
        assert_eq!(natural_cmp("Äb", "äa"), Ordering::Greater);
        assert_eq!(natural_cmp("写真2", "写真10"), Ordering::Less);
    }

    #[test]
    fn matcher_terms_and_wildcards() {
        let m = Matcher::new("*.TXT");
        assert!(m.matches("readme.txt"));
        assert!(!m.matches("readme.txt.bak"));
        let m = Matcher::new("rep 2024");
        assert!(m.matches("Report_2024.pdf"));
        assert!(!m.matches("Report_2023.pdf"));
        let m = Matcher::new("資料");
        assert!(m.matches("会議資料.docx"));
        let m = Matcher::new("a?c");
        assert!(m.matches("abc"));
        assert!(!m.matches("abbc"));
    }

    #[test]
    fn name_validation() {
        assert!(validate_name("ok name.txt").is_ok());
        assert!(validate_name("日本語ファイル.txt").is_ok());
        assert_eq!(validate_name("a:b"), Err("error.name_chars"));
        assert_eq!(validate_name("trail."), Err("error.name_trailing"));
        assert_eq!(validate_name("  "), Err("error.name_empty"));
    }

    /// The names Windows keeps for devices are refused (#597): those of
    /// "Naming Files, Paths, and Namespaces", and CONIN$ and CONOUT$, which
    /// Win32 takes for devices as it takes CON. In any case, before an
    /// extension too, the spaces before its dot or not; only these: a name
    /// longer, another digit, a space or a dot before, or full-width
    /// letters are names as any other.
    #[test]
    fn names_kept_for_devices() {
        for name in [
            "CON", "con", "Prn", "aux", "NUL", "COM1", "com9", "LPT1", "lpt9", "COM\u{b9}", "com\u{b2}", "LPT\u{b3}", "CONIN$", "conout$",
            "NUL.txt", "nul.tar.gz", "CON .txt", "aux  .log", "con..txt", "LPT\u{b9}.zip", "CONIN$.txt",
        ] {
            assert_eq!(validate_name(name), Err("error.name_reserved"), "{name:?}");
        }
        assert_eq!(validate_name("Com1."), Err("error.name_trailing"));
        assert_eq!(validate_name("CON "), Err("error.name_trailing"));
        assert_eq!(validate_name("nul:x"), Err("error.name_chars"));
        for name in [
            "CONSOLE", "COM10", "NULL.txt", "COM0", "LPT0.txt", "COM", "LPT", "COM\u{2074}", "\u{ff23}\u{ff2f}\u{ff2e}", " CON", ".CON", "a.CON", "xCON", "CON_1",
            "CON-1.txt", "CLOCK$", "CONERR$", "CON\u{131}N$",
        ] {
            assert_eq!(validate_name(name), Ok(()), "{name:?}");
        }
    }

    #[test]
    fn unique_names() {
        let dir = std::env::temp_dir().join(format!("filer_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.txt"), b"x").unwrap();
        assert_eq!(unique_target(&dir, "a.txt", false), dir.join("a (2).txt"));
        assert_eq!(unique_target(&dir, "b.txt", false), dir.join("b.txt"));
        std::fs::create_dir(dir.join("v1.2")).unwrap();
        assert_eq!(unique_target(&dir, "v1.2", true), dir.join("v1.2 (2)"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

}
