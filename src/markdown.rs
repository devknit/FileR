//! Markdown preview in the inspector: the document drawn with egui widgets
//! (egui_commonmark), in themes that take the colors and typefaces of
//! well-known stylesheets (not their layout).

mod images;

use crate::i18n::tr;
use egui::{Color32, FontId, Stroke, Ui};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub use images::install as install_image_loaders;

/// The themes in menu order: "auto", the light ones, then the dark ones.
pub const THEMES: [&str; 9] = ["auto", "github_light", "solarized_light", "medium", "newsprint", "github_dark", "solarized_dark", "dracula", "nord"];

/// Where the light themes end in `THEMES` (after "auto" and them).
pub const LIGHT_END: usize = 5;

#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Theme {
    pub bg: Color32,
    pub text: Color32,
    pub heading: Color32,
    pub link: Color32,
    /// Behind inline code.
    pub code_bg: Color32,
    /// Behind code blocks.
    pub block_bg: Color32,
    /// Rules, table lines and the frames of code blocks.
    pub border: Color32,
    pub selection: Color32,
    pub dark: bool,
    /// Set in a serif face (Georgia, Yu Mincho).
    pub serif: bool,
    /// Body text size against the inspector font size.
    pub scale: f32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

/// The theme `id`; "auto" (and an unknown id) follows the app: GitHub Dark
/// or GitHub Light.
pub fn theme(id: &str, app_dark: bool) -> Theme {
    let t = |bg, text, heading, link, code_bg, block_bg, border, selection, dark| Theme {
        bg: rgb(bg),
        text: rgb(text),
        heading: rgb(heading),
        link: rgb(link),
        code_bg: rgb(code_bg),
        block_bg: rgb(block_bg),
        border: rgb(border),
        selection: rgb(selection),
        dark,
        serif: false,
        scale: 1.0,
    };
    match id {
        "github_light" => t(0xffffff, 0x1f2328, 0x1f2328, 0x0969da, 0xeff1f3, 0xf6f8fa, 0xd1d9e0, 0xb6d7ff, false),
        "solarized_light" => t(0xfdf6e3, 0x657b83, 0x586e75, 0x268bd2, 0xeee8d5, 0xeee8d5, 0x93a1a1, 0xe0d9c2, false),
        "medium" => Theme { serif: true, scale: 1.2, ..t(0xffffff, 0x242424, 0x242424, 0x1a8917, 0xf2f2f2, 0xf9f9f9, 0xe6e6e6, 0xc8e6c9, false) },
        "newsprint" => Theme { serif: true, scale: 1.1, ..t(0xf3f2ee, 0x1f0909, 0x1f0909, 0x065588, 0xdadada, 0xe8e6df, 0xb5b0a5, 0xc7d8e4, false) },
        "github_dark" => t(0x0d1117, 0xc9d1d9, 0xf0f6fc, 0x4493f8, 0x262c36, 0x151b23, 0x3d444d, 0x1f4a7a, true),
        "solarized_dark" => t(0x002b36, 0x839496, 0x93a1a1, 0x268bd2, 0x073642, 0x073642, 0x586e75, 0x0d4a5a, true),
        "dracula" => t(0x282a36, 0xf8f8f2, 0xbd93f9, 0x8be9fd, 0x44475a, 0x21222c, 0x6272a4, 0x44475a, true),
        "nord" => t(0x2e3440, 0xd8dee9, 0x88c0d0, 0x81a1c1, 0x3b4252, 0x3b4252, 0x4c566a, 0x434c5e, true),
        _ if app_dark => theme("github_dark", true),
        _ => theme("github_light", false),
    }
}

/// The name of theme `id` in menus.
pub fn label(id: &str) -> String {
    match id {
        "github_light" => "GitHub Light".into(),
        "solarized_light" => "Solarized Light".into(),
        "medium" => "Medium".into(),
        "newsprint" => "Newsprint".into(),
        "github_dark" => "GitHub Dark".into(),
        "solarized_dark" => "Solarized Dark".into(),
        "dracula" => "Dracula".into(),
        "nord" => "Nord".into(),
        _ => tr("markdown.auto"),
    }
}

pub fn is_markdown(ext: &str) -> bool {
    matches!(ext, "md" | "markdown" | "mdown" | "mkd" | "mkdn")
}

/// A Markdown file made ready to draw: cut at its top-level headings (to
/// know where each is, for links to them), without its front matter.
pub struct Doc {
    pub chunks: Vec<Chunk>,
    /// Link destinations that lead inside the file system (not to the web):
    /// FileR follows them itself.
    pub local_links: Vec<String>,
    /// The images' destinations, as written.
    pub images: Vec<String>,
    /// The images, held from when the document is first shown until it is
    /// dropped (another file shown).
    held: std::sync::OnceLock<images::Held>,
}

pub struct Chunk {
    /// The anchor of the heading the chunk starts with (as GitHub makes it).
    pub anchor: Option<String>,
    pub text: String,
    /// The destinations of the images in it.
    pub images: Vec<String>,
    /// The local links in it (of `Doc::local_links`).
    pub links: Vec<String>,
}

/// The parser options of egui_commonmark (the same events as it sees).
fn parser_options() -> pulldown_cmark::Options {
    use pulldown_cmark::Options;
    Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_FOOTNOTES | Options::ENABLE_DEFINITION_LIST | Options::ENABLE_MATH
}

/// `text` without a YAML front matter block: `---` on the first line up to
/// a line `---` or `...`.
pub fn strip_front_matter(text: &str) -> &str {
    let body = text.strip_prefix('\u{feff}').unwrap_or(text);
    let mut lines = body.split_inclusive('\n');
    if lines.next().map(str::trim_end) != Some("---") {
        return text;
    }
    let mut at = body.find('\n').map_or(body.len(), |i| i + 1);
    for line in lines {
        at += line.len();
        if matches!(line.trim_end(), "---" | "...") {
            return &body[at..];
        }
    }
    text
}

/// GitHub's anchor for a heading: lower case, without punctuation, spaces
/// as `-`.
pub fn slug(heading: &str) -> String {
    heading
        .trim()
        .to_lowercase()
        .chars()
        .filter_map(|c| match c {
            ' ' => Some('-'),
            '-' | '_' => Some(c),
            c if c.is_alphanumeric() => Some(c),
            _ => None,
        })
        .collect()
}

/// Whether FileR follows link `dest` itself: not one to the web, nor a
/// `file:` URI of another computer's share (left to the system, as a web
/// link: FileR would ask that computer before opening it).
pub fn is_local_link(dest: &str) -> bool {
    if let Some(rest) = dest.strip_prefix("file:") {
        return file_uri_path(&percent_decode(rest.split('#').next().unwrap_or(rest))).is_some();
    }
    !(dest.contains("://") || dest.starts_with("mailto:") || dest.starts_with("data:"))
}

/// The path of a `file:` URI (what follows `file:`, without %-escapes) on
/// this computer: a drive's (`///C:/a`, `//localhost/C:/a`, `/C:/a`, `C:/a`)
/// or one from the folder shown (`a/b`). None for a share's
/// (`//server/share/a`, `////server/share/a`).
fn file_uri_path(rest: &str) -> Option<std::path::PathBuf> {
    let path = match rest.strip_prefix("//") {
        Some(after) if after.starts_with("localhost/") => &after["localhost".len()..],
        Some(after) if after.starts_with('/') => after,
        Some(_) => return None,
        None => rest,
    };
    let trimmed = path.trim_start_matches('/');
    let b = trimmed.as_bytes();
    let path = if b.len() >= 2 && b[0].is_ascii_alphabetic() && b[1] == b':' {
        trimmed
    } else if path.starts_with("//") {
        return None;
    } else {
        path
    };
    let path = std::path::PathBuf::from(path.replace('/', "\\"));
    // Written with `\` (`file:/\server/share`, `file:%5C%5Cserver`): a
    // share (or a device) still.
    use std::path::{Component, Prefix};
    match path.components().next() {
        Some(Component::Prefix(p)) if !matches!(p.kind(), Prefix::Disk(_) | Prefix::VerbatimDisk(_)) => None,
        _ => Some(path),
    }
}

/// What a chunk refers to, parsed on its own (as egui_commonmark parses
/// it).
struct ChunkRefs {
    /// The spans of the definitions (of the whole file) its references use
    /// that are not in it.
    defs: Vec<std::ops::Range<usize>>,
    /// The destinations of its images, in turn.
    images: Vec<String>,
    /// Its local links, in turn.
    links: Vec<String>,
    /// How long what its references expand to is (as pulldown-cmark counts
    /// it, up to its limit).
    expanded: usize,
}

/// The references of `text` (a chunk) to `defs` (those of the whole file).
/// Each chunk is parsed on its own: a parse of the whole file stops
/// expanding references at its limit, and would miss those after it.
fn chunk_refs(text: &str, defs: &pulldown_cmark::RefDefs) -> ChunkRefs {
    use pulldown_cmark::{BrokenLink, CowStr, Event, LinkType, Parser, Tag};
    let mut spans = Vec::new();
    let mut put = HashSet::new();
    // A reference to a definition not in the chunk: a link as it is with
    // the definition put in, but to nothing (which uses up none of the
    // limit).
    let callback = |link: BrokenLink| {
        let d = defs.get(&link.reference)?;
        if put.insert(d.span.start) {
            spans.push(d.span.clone());
        }
        Some((CowStr::Borrowed(""), CowStr::Borrowed("")))
    };
    let (mut images, mut links, mut expanded) = (Vec::new(), Vec::new(), 0usize);
    for ev in Parser::new_with_broken_link_callback(text, parser_options(), Some(callback)) {
        let (link_type, dest, title, id, image) = match ev {
            Event::Start(Tag::Link { link_type, dest_url, title, id }) => (link_type, dest_url, title, id, false),
            Event::Start(Tag::Image { link_type, dest_url, title, id }) => (link_type, dest_url, title, id, true),
            _ => continue,
        };
        let (dest, title) = match link_type {
            LinkType::ReferenceUnknown | LinkType::CollapsedUnknown | LinkType::ShortcutUnknown => match defs.get(&id) {
                Some(d) => (d.dest.to_string(), d.title.as_deref().unwrap_or("").to_string()),
                None => continue,
            },
            _ => (dest.to_string(), title.to_string()),
        };
        if !id.is_empty() {
            expanded += dest.len() + title.len();
        }
        if image {
            images.push(dest);
        } else if is_local_link(&dest) {
            links.push(dest);
        }
    }
    ChunkRefs { defs: spans, images, links, expanded }
}

/// Parses `text` (the file as it is) into the chunks to draw: cut before
/// each top-level heading and after each top-level table, each with the
/// link reference definitions it uses.
pub fn prepare(text: &str) -> Doc {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let body = strip_front_matter(text);
    let mut parser = Parser::new_ext(body, parser_options()).into_offset_iter();
    let mut depth = 0usize;
    // Where to cut, with the heading starting there.
    let mut heads: Vec<(usize, Option<String>)> = Vec::new();
    let mut heading: Option<(usize, String)> = None;
    for (ev, range) in parser.by_ref() {
        match &ev {
            Event::Start(Tag::Heading { .. }) if depth == 0 => heading = Some((range.start, String::new())),
            Event::End(TagEnd::Heading(_)) if depth == 0 => heads.extend(heading.take().map(|(at, title)| (at, Some(title)))),
            // A wide table widens the Ui it is in: what follows it is drawn
            // in a chunk of its own, at the width shown.
            Event::End(TagEnd::Table) if depth == 1 => heads.push((range.end, None)),
            Event::Text(t) | Event::Code(t) => {
                if let Some((_, title)) = heading.as_mut() {
                    title.push_str(t);
                }
            }
            _ => {}
        }
        match ev {
            Event::Start(Tag::Heading { .. }) | Event::End(TagEnd::Heading(_)) => {}
            Event::Start(_) => depth += 1,
            Event::End(_) => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    let defs = parser.reference_definitions();
    // What each chunk took before (all the definitions): no chunk is given
    // more room than that to expand its references in.
    let all_defs: usize = defs.iter().map(|(_, d)| body[d.span.clone()].trim_end().len() + 2).sum();
    let (mut local_links, mut images) = (Vec::new(), Vec::new());
    let (mut seen, mut seen_images) = (HashSet::new(), HashSet::new());
    let mut chunks = Vec::new();
    // The anchors given, and the number each name was last given with.
    let mut used: HashSet<String> = HashSet::new();
    let mut last: HashMap<String, usize> = HashMap::new();
    let (mut at, mut anchor) = (0, None);
    let mut cut = |from: usize, to: usize, anchor: Option<String>| {
        let raw = &body[from..to];
        if raw.trim().is_empty() {
            return;
        }
        let refs = chunk_refs(raw, defs);
        let mut t = raw.to_string();
        for span in &refs.defs {
            t.push('\n');
            t.push_str(body[span.clone()].trim_end());
            t.push('\n');
        }
        // pulldown-cmark expands references in a text only up to its length
        // (at least 100 KB): blank lines make room for those it has.
        if refs.expanded >= t.len().max(100_000) {
            let room = (refs.expanded + 1).min(raw.len() + all_defs);
            t.extend(std::iter::repeat_n('\n', room.saturating_sub(t.len())));
        }
        for l in &refs.links {
            if seen.insert(l.clone()) {
                local_links.push(l.clone());
            }
        }
        for i in &refs.images {
            if seen_images.insert(i.clone()) {
                images.push(i.clone());
            }
        }
        let mut links = refs.links;
        links.sort();
        links.dedup();
        chunks.push(Chunk { anchor, text: t, images: refs.images, links });
    };
    for (start, title) in heads {
        cut(at, start, anchor.take());
        at = start;
        let Some(title) = title else { continue };
        // The first of `base`, `base-1`, `base-2`, ... not given yet: none
        // below the number given last for `base` is free (none is let go
        // of).
        let base = slug(&title);
        let mut n = last.get(&base).copied().unwrap_or(0);
        let mut a = if n == 0 { base.clone() } else { format!("{base}-{n}") };
        while used.contains(&a) {
            n += 1;
            a = format!("{base}-{n}");
        }
        last.insert(base, n);
        used.insert(a.clone());
        anchor = Some(a);
    }
    cut(at, body.len(), anchor);
    Doc { chunks, local_links, images, held: Default::default() }
}

/// The URI egui_commonmark loads image `dest` by, in a document whose
/// relative paths start at `scheme` (as `default_implicit_uri_scheme`).
fn image_uri(scheme: &str, dest: &str) -> String {
    if dest.contains("://") || dest.starts_with("data:") {
        dest.to_string()
    } else {
        format!("{scheme}{dest}")
    }
}

/// Draws `doc` (the Markdown file in `dir`) filling `ui`, scrolling, in
/// theme `t` at `font_px`. `serif` says whether the serif fonts are loaded.
/// Scrolls to the heading of `goto` (an anchor) once drawn, taking it, and
/// by `delta` (as `Ui::scroll_with_delta`). The text can be chosen with the
/// pointer and copied. Returns a local link clicked.
#[allow(clippy::too_many_arguments)]
pub fn show(ui: &mut Ui, cache: &mut egui_commonmark::CommonMarkCache, doc: &Doc, dir: &Path, t: &Theme, font_px: f32, serif: bool, goto: &mut Option<String>, delta: egui::Vec2) -> Option<String> {
    ui.painter().rect_filled(ui.max_rect(), 0.0, t.bg);
    let body = font_px * t.scale;
    let face = |size: f32| if t.serif && serif { crate::theme::serif_font(size) } else { FontId::proportional(size) };
    let style = ui.style_mut();
    use egui::TextStyle::*;
    style.text_styles = [
        (Heading, face(body * 2.0)),
        (Body, face(body)),
        (Button, face(body)),
        (Small, face(body * 0.85)),
        (Monospace, FontId::monospace(body * 0.9)),
    ]
    .into();
    style.interaction.selectable_labels = true;
    style.spacing.icon_width = (body * 0.95).round();
    style.spacing.icon_width_inner = (body * 0.55).round();
    let v = &mut style.visuals;
    v.dark_mode = t.dark;
    // Not `override_text_color`: it would also color the links.
    v.override_text_color = None;
    v.widgets.noninteractive.fg_stroke.color = t.text;
    v.widgets.active.fg_stroke.color = t.heading;
    v.hyperlink_color = t.link;
    v.code_bg_color = t.code_bg;
    v.extreme_bg_color = t.block_bg;
    v.faint_bg_color = t.code_bg;
    v.panel_fill = t.bg;
    v.window_fill = t.bg;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.border);
    v.widgets.noninteractive.bg_fill = t.bg;
    v.widgets.noninteractive.corner_radius = egui::CornerRadius::same(3);
    v.selection.bg_fill = t.selection;
    v.selection.stroke = Stroke::new(1.0_f32, t.text);
    for l in &doc.local_links {
        if cache.get_link_hook(l).is_none() {
            cache.add_link_hook(l.clone());
        }
    }
    let scheme = format!("file://{}/", dir.to_string_lossy().replace('\\', "/").trim_end_matches('/'));
    doc.held.get_or_init(|| images::Held::new(ui.ctx(), dir, &scheme, &doc.images));
    // Scrolled by the user (wheel, scroll bar, keys): no longer to the
    // heading of `goto`.
    let area = ui.max_rect();
    if delta != egui::Vec2::ZERO || ui.input(|i| i.pointer.hover_pos().is_some_and(|p| area.contains(p)) && (i.raw_scroll_delta != egui::Vec2::ZERO || i.pointer.any_pressed())) {
        *goto = None;
    }
    let mut clicked = None;
    let view_w = ui.available_width();
    egui::ScrollArea::both().id_salt("insp_markdown").auto_shrink([false, false]).show(ui, |ui| {
        egui::Frame::new().inner_margin(egui::Margin::symmetric(16, 12)).show(ui, |ui| {
            let width = (view_w - 32.0).max(40.0);
            for (n, c) in doc.chunks.iter().enumerate() {
                let top = ui.cursor().top();
                // Each chunk at the width shown (text wraps there; only what
                // cannot wrap, wide tables, goes past it, to scroll to), with
                // an id of its own: tables and code blocks number theirs from
                // 0 in each `show`, and would share their state.
                let rect = egui::Rect::from_min_size(ui.cursor().min, egui::vec2(width, f32::INFINITY));
                ui.allocate_new_ui(egui::UiBuilder::new().max_rect(rect).id_salt(n), |ui| {
                    egui_commonmark::CommonMarkViewer::new()
                        .default_implicit_uri_scheme(scheme.clone())
                        .max_image_width(Some(width as usize))
                        .default_width(Some(width as usize))
                        .show(ui, cache, &c.text);
                });
                // Each `show` first sets every hook back to not clicked.
                if clicked.is_none() {
                    clicked = c.links.iter().find(|l| cache.get_link_hook(l) == Some(true)).cloned();
                }
                if c.anchor.is_some() && *goto == c.anchor {
                    let r = egui::Rect::from_min_size(egui::pos2(ui.max_rect().left(), top - 8.0), egui::vec2(1.0, 1.0));
                    ui.scroll_to_rect(r, Some(egui::Align::TOP));
                    // Images above it, still loading, would move it down
                    // once loaded: scrolled to again until they are (those
                    // below it do not move it).
                    let above: Vec<String> = doc.chunks[..n].iter().flat_map(|c| &c.images).map(|d| image_uri(&scheme, d)).collect();
                    if !images::loading(above.iter().map(String::as_str)) {
                        *goto = None;
                    }
                }
            }
        });
        // After the chunks: a scroll area in them (a wide code block) would
        // take it first.
        if delta != egui::Vec2::ZERO {
            ui.scroll_with_delta(delta);
        }
    });
    clicked
}

/// Splits a local link into the path it leads to (from `dir`, without
/// %-escapes) and its anchor. No path for a link inside the file, and none
/// (nor anchor) for a `file:` URI of another computer's share.
pub fn resolve_link(dir: &Path, link: &str) -> (Option<std::path::PathBuf>, Option<String>) {
    let (path, anchor) = match link.split_once('#') {
        Some((p, a)) => (p, Some(percent_decode(a))),
        None => (link, None),
    };
    if path.is_empty() {
        return (None, anchor);
    }
    let p = match path.strip_prefix("file:") {
        Some(rest) => match file_uri_path(&percent_decode(rest)) {
            Some(p) => p,
            None => return (None, None),
        },
        None => std::path::PathBuf::from(percent_decode(path).replace('/', "\\")),
    };
    let full = if p.is_absolute() { p } else { dir.join(p) };
    (Some(normalize(&full)), anchor)
}

/// `p` without `.` and `..` components.
fn normalize(p: &Path) -> std::path::PathBuf {
    use std::path::Component;
    let mut out = std::path::PathBuf::new();
    for c in p.components() {
        match c {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            c => out.push(c.as_os_str()),
        }
    }
    out
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i0 = 0;
    while i0 < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i0] == b'%' && i0 + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i0 + 1]), hex(b[i0 + 2])) {
                out.push((h * 16 + l) as u8);
                i0 += 3;
                continue;
            }
        }
        out.push(b[i0]);
        i0 += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::{prepare, resolve_link, slug, strip_front_matter, theme, LIGHT_END, THEMES};
    use std::path::{Path, PathBuf};

    #[test]
    fn front_matter_is_left_out() {
        assert_eq!(strip_front_matter("---\ntitle: a\ntags: [x]\n---\n# H\n"), "# H\n");
        assert_eq!(strip_front_matter("\u{feff}---\r\ntitle: a\r\n...\r\nbody"), "body");
        assert_eq!(strip_front_matter("text\n---\nmore"), "text\n---\nmore", "a rule later on stays");
        assert_eq!(strip_front_matter("---\nnot closed"), "---\nnot closed");
    }

    #[test]
    fn headings_cut_the_document_with_their_anchors() {
        let doc = prepare("---\ntitle: t\n---\nintro\n\n# 画面仕様の前提\n\ntext [a][r]\n\n## Hello, World!\n\n```\n# not a heading\n```\n\n#### Four\n\n## Hello, World!\n\n- # in a list\n\n[r]: other.md#x\n");
        let anchors: Vec<Option<&str>> = doc.chunks.iter().map(|c| c.anchor.as_deref()).collect();
        assert_eq!(anchors, [None, Some("画面仕様の前提"), Some("hello-world"), Some("four"), Some("hello-world-1")]);
        assert!(doc.chunks[1].text.starts_with("# 画面仕様の前提\n"), "{:?}", doc.chunks[1].text);
        assert!(doc.chunks[2].text.contains("# not a heading"), "a # in code stays in its chunk");
        assert!(doc.chunks[1].text.contains("[r]: other.md#x"), "the definition goes with the chunk that uses it");
        assert!(!doc.chunks[2].text.contains("[r]:") && !doc.chunks[3].text.contains("[r]:"), "not with those that do not");
        assert!(!doc.chunks[0].text.contains("title"), "no front matter");
    }

    /// The links and images in `text` (as egui_commonmark sees them).
    fn links_in(text: &str) -> Vec<String> {
        use pulldown_cmark::{Event, Parser, Tag};
        Parser::new_ext(text, super::parser_options())
            .filter_map(|ev| match ev {
                Event::Start(Tag::Link { dest_url, title, .. }) => Some(format!("link {dest_url} {title}")),
                Event::Start(Tag::Image { dest_url, title, .. }) => Some(format!("image {dest_url} {title}")),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn each_chunk_takes_the_definitions_it_uses() {
        let text = "intro [Foo] and [bar][]\n\n# One\n\n[a][foo] ![i][img] [inline](x.md) [not defined]\n\n## Two\n\n| t |\n|---|\n| [Bar] |\n\nafter [FOO]\n\n## Three\n\nnone [here](y.md)\n\n[foo]: a.md \"T\"\n[bar]: <b c.md>\n[img]: p.png\n[unused]: u.md\n";
        let doc = prepare(text);
        let chunks: Vec<String> = doc.chunks.iter().flat_map(|c| links_in(&c.text)).collect();
        assert_eq!(chunks, links_in(text), "each chunk links where the whole document does");
        assert_eq!(doc.chunks.iter().filter(|c| c.text.contains("[unused]:")).count(), 1, "an unused definition stays only where it is written");
        assert!(!doc.chunks[2].text.contains("[foo]:") && !doc.chunks[2].text.contains("[img]:"), "{:?}", doc.chunks[2].text);
        assert_eq!(doc.chunks[1].text.matches("[foo]:").count(), 1, "once, used twice");
        let links: Vec<Vec<&str>> = doc.chunks.iter().map(|c| c.links.iter().map(String::as_str).collect()).collect();
        assert_eq!(links, [vec!["a.md", "b c.md"], vec!["a.md", "x.md"], vec!["b c.md"], vec!["a.md"], vec!["y.md"]]);
        assert_eq!(doc.local_links, ["a.md", "b c.md", "x.md", "y.md"]);
    }

    #[test]
    fn references_past_the_limit_of_the_whole_file_are_links() {
        // The whole file expands its references only up to 100 KB: of these
        // 1200 (300 bytes each), only the first 334.
        let mut text: String = (0..400).map(|i| format!("# h{i}\n\n[a] [a] [a]\n\n")).collect();
        text += &format!("[a]: https://example.com/{}\n", "x".repeat(280));
        assert!(links_in(&text).len() < 1200, "the limit is still there");
        let doc = prepare(&text);
        for c in &doc.chunks {
            assert_eq!(links_in(&c.text).len(), 3, "{:?}", c.anchor);
        }
        assert!(doc.chunks[1].text.matches("[a]:").count() == 1);
        // A chunk of its own that expands more than 100 KB: room for what
        // all the definitions gave it before, no more.
        let defs: String = (0..400).map(|i| format!("[d{i}]: https://example.com/{}\n", "y".repeat(280))).chain([format!("[a]: https://example.com/{}\n", "x".repeat(280))]).collect();
        let many = format!("# many\n\n{}\n\n", "[a] ".repeat(1000));
        let doc = prepare(&format!("{many}# defs\n\n{defs}"));
        let before: String = many.clone() + &defs.lines().map(|d| format!("\n{d}\n")).collect::<String>();
        let (now, was) = (links_in(&doc.chunks[0].text).len(), links_in(&before).len());
        assert!(was > 300 && was < 1000, "{was}");
        assert_eq!(now, was, "as many links as with all the definitions");
        assert!(doc.chunks[0].text.len() <= before.len(), "{} {}", doc.chunks[0].text.len(), before.len());
        let small = prepare(&format!("{many}# defs\n\n[a]: https://example.com/{}\n", "x".repeat(280)));
        assert_eq!(links_in(&small.chunks[0].text).len(), links_in(&format!("{many}\n[a]: https://example.com/{}\n", "x".repeat(280))).len(), "no more room than before");
    }

    #[test]
    fn labels_match_as_pulldown_cmark_matches_them() {
        let doc = prepare("# One\n\n[foo\n  bar] and [x][FOO   BAR]\n\n# Two\n\n[Foo Bar]: a.md\n");
        assert_eq!(doc.chunks[0].text.matches("[Foo Bar]: a.md").count(), 1, "{:?}", doc.chunks[0].text);
        assert_eq!(links_in(&doc.chunks[0].text).len(), 2);
        assert_eq!(doc.chunks[0].links, ["a.md"]);
    }

    #[test]
    fn a_changelog_is_not_blown_up() {
        let text = changelog(1000);
        let doc = prepare(&text);
        assert_eq!(doc.chunks.len(), 3001);
        let bytes: usize = doc.chunks.iter().map(|c| c.text.len()).sum();
        assert!(bytes < text.len() * 2, "{bytes} bytes in the chunks of {} bytes", text.len());
        let chunks: Vec<String> = doc.chunks.iter().flat_map(|c| links_in(&c.text)).collect();
        assert_eq!(chunks, links_in(&text));
    }

    #[test]
    fn headings_of_the_same_name_are_numbered_on() {
        let doc = prepare("# a\n\n# a-1\n\n# a\n\n# A\n\n# b\n\n# a-3\n\n# a\n");
        let anchors: Vec<&str> = doc.chunks.iter().filter_map(|c| c.anchor.as_deref()).collect();
        assert_eq!(anchors, ["a", "a-1", "a-2", "a-3", "b", "a-3-1", "a-4"]);
        let text = "### Fixed\n\n- x\n\n".repeat(5000);
        let start = std::time::Instant::now();
        let doc = prepare(&text);
        let took = start.elapsed();
        assert_eq!(doc.chunks.last().and_then(|c| c.anchor.as_deref()), Some("fixed-4999"));
        // Some milliseconds; minutes when each looked through all before.
        assert!(took < std::time::Duration::from_secs(2), "{took:?}");
    }

    /// A CHANGELOG in the form of Keep a Changelog: `versions` versions,
    /// each with "Added" and "Fixed", and a link reference definition for
    /// each at the end.
    fn changelog(versions: usize) -> String {
        let mut s = String::from("# Changelog\n\nAll notable changes to this project.\n\n");
        for v in (1..=versions).rev() {
            s += &format!("## [1.{v}.0] - 2024-01-01\n\n### Added\n\n- A feature of [1.{v}.0], see [the notes][1.{v}.0].\n\n### Fixed\n\n- A bug in [1.{v}.0].\n- Another one.\n\n");
        }
        for v in (1..=versions).rev() {
            s += &format!("[1.{v}.0]: https://example.com/compare/v1.{}.0...v1.{v}.0\n", v - 1);
        }
        s
    }

    #[test]
    fn what_follows_a_table_is_a_chunk_of_its_own() {
        let doc = prepare("| a | b |\n|---|---|\n| 1 | 2 |\n\nafter the table\n");
        assert_eq!(doc.chunks.len(), 2);
        assert!(doc.chunks[1].text.contains("after the table") && doc.chunks[1].anchor.is_none());
    }

    /// How long it takes to make a CHANGELOG ready and to draw it (run with
    /// `--ignored --nocapture`).
    #[test]
    #[ignore]
    fn measure_a_changelog() {
        let path = std::env::var("FILER_MD_MEASURE").ok();
        let text = path.as_ref().map_or_else(|| changelog(1000), |p| std::fs::read_to_string(p).unwrap());
        let start = std::time::Instant::now();
        let doc = prepare(&text);
        let prepared = start.elapsed();
        let bytes: usize = doc.chunks.iter().map(|c| c.text.len()).sum();
        let ctx = egui::Context::default();
        super::install_image_loaders(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let dir = std::env::temp_dir();
        let mut frames = Vec::new();
        for _ in 0..10 {
            let start = std::time::Instant::now();
            draw(&ctx, &mut cache, Some(&doc), &dir, &mut None);
            frames.push(start.elapsed().as_secs_f64() * 1000.0);
        }
        println!("text {} bytes, {} chunks of {bytes} bytes, prepared in {prepared:?}, frames (ms) {frames:.1?}", text.len(), doc.chunks.len());
    }

    #[test]
    fn local_links_resolve_from_the_folder() {
        let dir = Path::new("D:\\docs\\02");
        assert_eq!(resolve_link(dir, "#前提"), (None, Some("前提".to_string())));
        assert_eq!(resolve_link(dir, "../01/a%20b.md#x"), (Some(PathBuf::from("D:\\docs\\01\\a b.md")), Some("x".to_string())));
        assert_eq!(resolve_link(dir, "%E7%94%BB.md"), (Some(PathBuf::from("D:\\docs\\02\\画.md")), None));
        assert_eq!(slug(" A b_c-d "), "a-b_c-d");
    }

    #[test]
    fn file_uris_lead_to_their_drive_and_not_to_shares() {
        let dir = Path::new("D:\\docs\\02");
        let x = |p: &str| Some(PathBuf::from(p));
        assert_eq!(resolve_link(dir, "file:///C:/a%20b/x.md#h"), (x("C:\\a b\\x.md"), Some("h".to_string())));
        assert_eq!(resolve_link(dir, "file://localhost/C:/x.md"), (x("C:\\x.md"), None));
        assert_eq!(resolve_link(dir, "file:/C:/x.md"), (x("C:\\x.md"), None));
        assert_eq!(resolve_link(dir, "file:C:/x.md"), (x("C:\\x.md"), None));
        assert_eq!(resolve_link(dir, "file:../01/x.md"), (x("D:\\docs\\01\\x.md"), None));
        assert_eq!(resolve_link(dir, "file:////server/share/x.md#h"), (None, None), "another computer's share: not asked");
        assert_eq!(resolve_link(dir, "file://server/share/x.md"), (None, None));
        for share in ["file:/\\server/share/x.md", "file:\\\\server\\share\\x.md", "file:%5C%5Cserver%5Cshare\\x.md", "file:\\\\?\\UNC\\server\\share\\x.md", "file:\\\\.\\pipe\\x"] {
            assert_eq!(resolve_link(dir, share), (None, None), "{share}");
            assert!(!super::is_local_link(share), "{share}");
        }
        assert_eq!(resolve_link(dir, "file:\\\\?\\C:\\x.md"), (x("\\\\?\\C:\\x.md"), None));
        assert!(super::is_local_link("file:///C:/x.md") && super::is_local_link("file://localhost/C:/x.md#h"));
        assert!(!super::is_local_link("file:////server/share/x.md") && !super::is_local_link("file://server/share/x.md"), "left to the system");
        let doc = prepare("[a](file:///C:/x.md) [b](file://server/share/y.md) [c](https://example.com/)\n");
        assert_eq!(doc.local_links, ["file:///C:/x.md"]);
    }

    fn draw_with(ctx: &egui::Context, cache: &mut egui_commonmark::CommonMarkCache, doc: Option<&super::Doc>, dir: &Path, goto: &mut Option<String>, events: Vec<egui::Event>) -> egui::Id {
        let input = egui::RawInput {
            max_texture_side: Some(1024),
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 600.0))),
            events,
            ..Default::default()
        };
        let mut panel = egui::Id::NULL;
        let _ = ctx.run(input, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                panel = ui.id();
                if let Some(doc) = doc {
                    super::show(ui, cache, doc, dir, &theme("auto", false), 14.0, false, goto, egui::Vec2::ZERO);
                }
            });
        });
        // The scroll area of the document.
        panel.with(egui::Id::new("insp_markdown"))
    }

    /// Draws `doc` until it has gone to the heading of `goto` (in at most
    /// 120 frames); returns how far it is scrolled in the end.
    fn draw_until_gone_to(ctx: &egui::Context, cache: &mut egui_commonmark::CommonMarkCache, doc: &super::Doc, dir: &Path, goto: &mut Option<String>) -> f32 {
        let mut frames = 0;
        while goto.is_some() {
            frames += 1;
            assert!(frames <= 120, "never goes to {goto:?}");
            draw(ctx, cache, Some(doc), dir, goto);
        }
        // Then as long as the scrolling there takes (animated).
        let mut id = egui::Id::NULL;
        for _ in 0..60 {
            id = draw_with(ctx, cache, Some(doc), dir, goto, Vec::new());
        }
        egui::scroll_area::State::load(ctx, id).map_or(0.0, |s| s.offset.y)
    }

    fn draw(ctx: &egui::Context, cache: &mut egui_commonmark::CommonMarkCache, doc: Option<&super::Doc>, dir: &Path, goto: &mut Option<String>) {
        let _ = draw_with(ctx, cache, doc, dir, goto, Vec::new());
    }

    /// A folder of its own for `test`, with a tall PNG and a small one.
    fn image_dir(test: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("filer_md_{test}_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        image::RgbaImage::from_pixel(64, 3000, image::Rgba([200, 100, 50, 255])).save(dir.join("tall.png")).unwrap();
        image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 100, 50, 255])).save(dir.join("below.png")).unwrap();
        dir
    }

    fn textures(ctx: &egui::Context, name: &str) -> Vec<[usize; 2]> {
        ctx.tex_manager().read().allocated().filter(|(_, m)| m.name.ends_with(name)).map(|(_, m)| m.size).collect()
    }

    /// Draws `doc` (a frame each 16 ms, as the app repaints) until the
    /// texture of `name` is made.
    fn draw_until_shown(ctx: &egui::Context, cache: &mut egui_commonmark::CommonMarkCache, doc: &super::Doc, dir: &Path, goto: &mut Option<String>, name: &str) {
        let start = std::time::Instant::now();
        while textures(ctx, name).is_empty() {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "{name} is never shown");
            draw(ctx, cache, Some(doc), dir, goto);
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
    }

    #[test]
    fn images_fit_a_texture_and_are_let_go_of_with_the_document() {
        let dir = image_dir("fit");
        let ctx = egui::Context::default();
        super::install_image_loaders(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let mut doc = Some(prepare("![tall](tall.png)\n\n# After\n\n![again](tall.png)\n"));
        assert_eq!(doc.as_ref().unwrap().images, ["tall.png"]);
        let mut goto = Some("after".to_string());
        let start = std::time::Instant::now();
        while textures(&ctx, "/tall.png").is_empty() {
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "the image is never shown");
            draw(&ctx, &mut cache, doc.as_ref(), &dir, &mut goto);
            if textures(&ctx, "/tall.png").is_empty() {
                assert!(goto.is_some(), "scrolled to the heading before the image above it is in place");
            }
            std::thread::sleep(std::time::Duration::from_millis(16));
        }
        let offset = draw_until_gone_to(&ctx, &mut cache, doc.as_ref().unwrap(), &dir, &mut goto);
        // The heading is below the image (1024 high): the view is scrolled
        // as far as it goes (the document ends a little after it).
        assert!(offset > 1024.0 - 600.0, "scrolled to the heading below the image: {offset}");
        let first_tried = ctx.loaders().image.lock().last().map(|l| l.id().to_string());
        assert_eq!(first_tried.as_deref(), Some(super::images::Loader::ID), "tried first, after egui_commonmark has added its loaders");
        let (w, h) = super::images::fit(64, 3000, 1024);
        assert_eq!(textures(&ctx, "/tall.png"), [[w as usize, h as usize]], "no side longer than the GPU takes");
        doc = None;
        draw(&ctx, &mut cache, doc.as_ref(), &dir, &mut goto);
        assert!(textures(&ctx, "/tall.png").is_empty(), "let go of with the document");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_heading_waits_only_for_the_images_above_it() {
        let dir = image_dir("above");
        let ctx = egui::Context::default();
        super::install_image_loaders(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        // The image above shown already (by another document, still shown).
        let first = prepare("![tall](tall.png)\n");
        draw_until_shown(&ctx, &mut cache, &first, &dir, &mut None, "/tall.png");
        let doc = prepare("![tall](tall.png)\n\n# After\n\n![below](below.png)\n");
        let in_chunks: Vec<Vec<String>> = doc.chunks.iter().map(|c| c.images.clone()).collect();
        assert_eq!(in_chunks, [vec!["tall.png".to_string()], vec!["below.png".to_string()]]);
        let mut goto = Some("after".to_string());
        {
            // The image below it still waiting to be read.
            let _gate = super::images::GATE.lock().unwrap_or_else(|e| e.into_inner());
            let offset = draw_until_gone_to(&ctx, &mut cache, &doc, &dir, &mut goto);
            assert!(textures(&ctx, "/below.png").is_empty(), "gone to while the image below it is read");
            assert!(offset > 1024.0 - 600.0, "scrolled to the heading below the image above: {offset}");
        }
        draw_until_shown(&ctx, &mut cache, &doc, &dir, &mut None, "/below.png");
        drop(first);
        drop(doc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn scrolling_by_hand_stops_going_to_the_heading() {
        let dir = image_dir("wheel");
        let ctx = egui::Context::default();
        super::install_image_loaders(&ctx);
        let mut cache = egui_commonmark::CommonMarkCache::default();
        let doc = prepare("![tall](tall.png)\n\n# After\n");
        let mut goto = Some("after".to_string());
        {
            let _gate = super::images::GATE.lock().unwrap_or_else(|e| e.into_inner());
            draw(&ctx, &mut cache, Some(&doc), &dir, &mut goto);
            assert!(goto.is_some(), "waits for the image above");
            let wheel = vec![
                egui::Event::PointerMoved(egui::pos2(300.0, 300.0)),
                egui::Event::MouseWheel { unit: egui::MouseWheelUnit::Point, delta: egui::vec2(0.0, -40.0), modifiers: egui::Modifiers::NONE },
            ];
            let _ = draw_with(&ctx, &mut cache, Some(&doc), &dir, &mut goto, wheel);
            assert_eq!(goto, None, "the wheel takes over");
        }
        draw_until_shown(&ctx, &mut cache, &doc, &dir, &mut goto, "/tall.png");
        assert_eq!(goto, None);
        drop(doc);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn themes_are_light_then_dark() {
        for (i, id) in THEMES.iter().enumerate().skip(1) {
            assert_eq!(theme(id, false).dark, i >= LIGHT_END, "{id}");
            assert_eq!(theme(id, false), theme(id, true), "{id} does not follow the app");
        }
        assert_eq!(theme("auto", true), theme("github_dark", false));
        assert_eq!(theme("auto", false), theme("github_light", true));
        assert_eq!(theme("unknown", false), theme("github_light", false));
    }
}
