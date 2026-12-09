use super::*;

use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

impl Inspector {
    pub(super) fn markdown_body(&mut self, bui: &mut Ui, f: &mut View, lines: &[String], encoding: &str, truncated: &bool, doc: &crate::markdown::Doc) {
        let (entry, font_px, md, delta) = (f.entry, f.font_px, f.md, f.delta);
        let status = &mut f.status;
        let dir = entry.and_then(|e| e.path.parent()).map(|d| d.to_path_buf()).unwrap_or_default();
        let mut goto = self.goto.as_ref().filter(|(p, _)| Some(p) == self.path.as_ref()).map(|(_, a)| a.clone());
        let had = goto.is_some();
        let clicked = crate::markdown::show(bui, &mut self.markdown_cache, doc, &dir, &md.theme, font_px, md.serif, &mut goto, delta);
        if had && goto.is_none() {
            self.goto = None;
        }
        if let Some(link) = clicked {
            match crate::markdown::resolve_link(&dir, &link) {
                (None, Some(anchor)) => self.goto = self.path.clone().map(|p| (p, anchor)),
                (Some(target), anchor) => follow(self.id, self.path.clone(), &dir, target, anchor, bui.ctx()),
                _ => {}
            }
        }
        if let Some((target, anchor, file)) = take_followed(self.id, self.path.as_ref()) {
            if let Some(a) = anchor.filter(|_| file) {
                self.goto = Some((target.clone(), a));
            }
            f.ev = Event::Reveal { target, dir: !file };
        }
        status.push(encoding.to_string());
        status.push(trf("inspector.lines", &[("count", &lines.len())]));
        if *truncated {
            status.push(tr("inspector.truncated"));
        }
    }
}

/// A link clicked in a Markdown file whose target is being looked up off
/// the UI thread (a share that does not answer takes 20 s and more): the
/// last one clicked in each inspector.
struct Followed {
    seq: u64,
    /// The file the link is in.
    doc: Option<PathBuf>,
    target: PathBuf,
    anchor: Option<String>,
    /// Once looked up: whether it is there, and a file.
    found: Option<Option<bool>>,
}

fn followed() -> std::sync::MutexGuard<'static, HashMap<u64, Followed>> {
    static FOLLOWED: OnceLock<Mutex<HashMap<u64, Followed>>> = OnceLock::new();
    FOLLOWED.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner())
}

/// Forgets the link clicked in the inspector `id` (being looked up, or
/// found and not taken yet): it no longer shows the file the link is in,
/// or is gone.
pub(super) fn forget_followed(id: u64) {
    followed().remove(&id);
}

/// Looks up the target of a link clicked in the inspector `id` showing
/// `doc` (in `dir`) on a thread of its own, `ctx` repainted once it is
/// done; `take_followed` gives it then. Not at all for a target on another
/// computer than the file's: a downloaded file may name any server, which
/// would be connected to (and given the user's credentials) on a click.
fn follow(id: u64, doc: Option<PathBuf>, dir: &Path, target: PathBuf, anchor: Option<String>, ctx: &egui::Context) {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    if !crate::markdown::readable_from(dir, &target) {
        followed().remove(&id);
        return;
    }
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    followed().insert(id, Followed { seq, doc, target: target.clone(), anchor, found: None });
    let ctx = ctx.clone();
    let _ = std::thread::Builder::new().name("markdown link".into()).spawn(move || {
        #[cfg(test)]
        wait_while_held(&target);
        let found = crate::fsutil::asked(&target, || std::fs::metadata(crate::fsutil::exact(&target))).ok().map(|m| m.is_file());
        if let Some(f) = followed().get_mut(&id).filter(|f| f.seq == seq) {
            f.found = Some(found);
        }
        ctx.request_repaint();
    });
}

/// The target of the link last clicked in the inspector `id`, once looked
/// up and found, with its anchor and whether it is a file: only while the
/// inspector still shows `doc`, the file the link is in.
fn take_followed(id: u64, doc: Option<&PathBuf>) -> Option<(PathBuf, Option<String>, bool)> {
    let mut m = followed();
    let f = m.get(&id)?;
    if f.doc.as_ref() != doc {
        m.remove(&id);
        return None;
    }
    f.found?;
    let f = m.remove(&id)?;
    f.found.flatten().map(|file| (f.target, f.anchor, file))
}

/// Targets whose lookup waits while they are listed here, in tests: as
/// those on a share that does not answer.
#[cfg(test)]
static HELD: Mutex<Vec<PathBuf>> = Mutex::new(Vec::new());

#[cfg(test)]
fn wait_while_held(target: &Path) {
    let start = std::time::Instant::now();
    while HELD.lock().unwrap_or_else(|e| e.into_inner()).iter().any(|p| p == target) && start.elapsed() < std::time::Duration::from_secs(30) {
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::markdown::readable_from;
    use std::time::{Duration, Instant};

    /// The inspector ids of these tests, apart from those of the app.
    fn test_id() -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1 << 60);
        NEXT.fetch_add(1, Ordering::Relaxed)
    }

    fn wait_followed(id: u64, doc: Option<&PathBuf>) -> Option<(PathBuf, Option<String>, bool)> {
        let start = Instant::now();
        loop {
            if let Some(f) = take_followed(id, doc) {
                return Some(f);
            }
            if followed().get(&id).is_none() || start.elapsed() > Duration::from_secs(20) {
                return None;
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    #[test]
    fn links_to_another_computer_are_not_looked_up() {
        let local = Path::new(r"C:\docs");
        let shared = Path::new(r"\\server\share\docs");
        assert!(readable_from(local, Path::new(r"D:\x\a.md")));
        assert!(readable_from(local, Path::new(r"\\?\D:\x\a.md")));
        assert!(!readable_from(local, Path::new(r"\\attacker.invalid\s\a.md")), "a share from a drive");
        assert!(!readable_from(local, Path::new(r"\\?\UNC\attacker.invalid\s\a.md")));
        assert!(!readable_from(local, Path::new(r"\\.\pipe\x")));
        assert!(!readable_from(shared, Path::new(r"\\attacker.invalid\s\a.md")), "another server");
        assert!(!readable_from(shared, Path::new(r"\\server\other\a.md")), "another share on the same server");
        assert!(readable_from(shared, Path::new(r"\\Server\Share\b.md")), "the share of the file");
        assert!(readable_from(shared, Path::new(r"\\?\UNC\server\share\b.md")));
        assert!(readable_from(shared, Path::new(r"D:\b.md")), "a drive here");
        // As a link names them (`[x](//server/share/a.md)`, no `file:`).
        let (target, _) = crate::markdown::resolve_link(local, "//attacker.invalid/s/a.md");
        assert!(!readable_from(local, &target.unwrap()));
        let (target, _) = crate::markdown::resolve_link(shared, "../img/b.md");
        assert!(readable_from(shared, &target.unwrap()));
        // Not looked up: nothing comes of the click.
        let (id, ctx) = (test_id(), egui::Context::default());
        let doc = Some(local.join("a.md"));
        follow(id, doc.clone(), local, PathBuf::from(r"\\attacker.invalid\s\a.md"), None, &ctx);
        assert!(followed().get(&id).is_none(), "looked up");
        assert!(wait_followed(id, doc.as_ref()).is_none());
    }

    #[test]
    fn the_target_of_a_link_is_looked_up_off_the_ui_thread() {
        let dir = std::env::temp_dir().join(format!("filer_md_link_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("b.md"), "# b").unwrap();
        let doc = Some(dir.join("a.md"));
        let ctx = egui::Context::default();
        // A target that takes long (a share that does not answer): the
        // click does not wait for it.
        let (id, held) = (test_id(), dir.join("b.md"));
        HELD.lock().unwrap().push(held.clone());
        let start = Instant::now();
        follow(id, doc.clone(), &dir, held.clone(), Some("top".into()), &ctx);
        assert!(start.elapsed() < Duration::from_millis(500), "the click waited for the lookup");
        std::thread::sleep(Duration::from_millis(100));
        assert!(take_followed(id, doc.as_ref()).is_none(), "found while held");
        HELD.lock().unwrap().retain(|p| *p != held);
        assert_eq!(wait_followed(id, doc.as_ref()), Some((held.clone(), Some("top".into()), true)));
        assert!(take_followed(id, doc.as_ref()).is_none(), "taken once");
        // A folder; and nothing for a target that is not there.
        follow(id, doc.clone(), &dir, dir.join("sub"), None, &ctx);
        assert_eq!(wait_followed(id, doc.as_ref()), Some((dir.join("sub"), None, false)));
        follow(id, doc.clone(), &dir, dir.join("missing.md"), None, &ctx);
        assert_eq!(wait_followed(id, doc.as_ref()), None);
        // Only the last click counts, and only while its file is shown.
        HELD.lock().unwrap().push(held.clone());
        follow(id, doc.clone(), &dir, held.clone(), None, &ctx);
        follow(id, doc.clone(), &dir, dir.join("sub"), None, &ctx);
        assert_eq!(wait_followed(id, doc.as_ref()), Some((dir.join("sub"), None, false)));
        HELD.lock().unwrap().retain(|p| *p != held);
        std::thread::sleep(Duration::from_millis(100));
        assert!(take_followed(id, doc.as_ref()).is_none(), "an earlier click came after");
        follow(id, doc.clone(), &dir, dir.join("sub"), None, &ctx);
        let other = Some(dir.join("other.md"));
        std::thread::sleep(Duration::from_millis(100));
        assert!(take_followed(id, other.as_ref()).is_none(), "another file is shown");
        assert!(wait_followed(id, doc.as_ref()).is_none(), "dropped once another file was shown");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A click whose target is found only once the inspector has left the
    /// file (shown another, been closed, or gone) does nothing, even back
    /// on the file.
    #[test]
    fn a_click_is_forgotten_once_the_inspector_leaves_the_file() {
        let dir = std::env::temp_dir().join(format!("filer_md_leave_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("a.md"), "# a").unwrap();
        std::fs::write(dir.join("b.txt"), "b").unwrap();
        let (doc, held) = (Some(dir.join("a.md")), dir.join("target.md"));
        std::fs::write(&held, "# t").unwrap();
        let ctx = egui::Context::default();
        let entry = |p: &Path| Entry::from_metadata(p.to_path_buf(), &std::fs::metadata(p).unwrap());
        let found_after = |i: &Inspector| {
            HELD.lock().unwrap().retain(|p| *p != held);
            std::thread::sleep(Duration::from_millis(100));
            take_followed(i.id, doc.as_ref())
        };
        let mut i = Inspector::new(false);
        // Another file shown, then this one again.
        HELD.lock().unwrap().push(held.clone());
        follow(i.id, doc.clone(), &dir, held.clone(), None, &ctx);
        i.load(&ctx, Some(&entry(&dir.join("b.txt"))));
        i.load(&ctx, Some(&entry(&dir.join("a.md"))));
        i.path = doc.clone();
        assert_eq!(found_after(&i), None, "after another file");
        // Closed and opened again (kept with the same id).
        HELD.lock().unwrap().push(held.clone());
        follow(i.id, doc.clone(), &dir, held.clone(), None, &ctx);
        i.clear();
        i.path = doc.clone();
        assert_eq!(found_after(&i), None, "after closing");
        // Gone: nothing is kept for it.
        let id = i.id;
        HELD.lock().unwrap().push(held.clone());
        follow(id, doc.clone(), &dir, held.clone(), None, &ctx);
        drop(i);
        assert!(followed().get(&id).is_none(), "kept for an inspector gone");
        HELD.lock().unwrap().retain(|p| *p != held);
        std::thread::sleep(Duration::from_millis(100));
        assert!(followed().get(&id).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
