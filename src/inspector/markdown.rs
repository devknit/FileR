use super::*;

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
                (Some(target), anchor) if target.exists() => {
                    if let Some(a) = anchor.filter(|_| target.is_file()) {
                        self.goto = Some((target.clone(), a));
                    }
                    f.ev = Event::Reveal(target);
                }
                _ => {}
            }
        }
        status.push(encoding.to_string());
        status.push(trf("inspector.lines", &[("count", &lines.len())]));
        if *truncated {
            status.push(tr("inspector.truncated"));
        }
    }
}
