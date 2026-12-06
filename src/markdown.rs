//! Markdown preview in the inspector: the document drawn with egui widgets
//! (egui_commonmark), in themes that take the colors and typefaces of
//! well-known stylesheets (not their layout).

mod images;

use crate::i18n::tr;
use egui::{Color32, FontId, Stroke, Ui};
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

pub fn is_local_link(dest: &str) -> bool {
    !(dest.contains("://") || dest.starts_with("mailto:") || dest.starts_with("data:"))
}

/// Parses `text` (the file as it is) into the chunks to draw: cut before
/// each top-level heading and after each top-level table, with the link
/// reference definitions in every chunk.
pub fn prepare(text: &str) -> Doc {
    use pulldown_cmark::{Event, Parser, Tag, TagEnd};
    let body = strip_front_matter(text);
    let mut parser = Parser::new_ext(body, parser_options()).into_offset_iter();
    let mut depth = 0usize;
    // Where to cut, with the heading starting there.
    let mut heads: Vec<(usize, Option<String>)> = Vec::new();
    let mut heading: Option<(usize, String)> = None;
    let mut local_links = Vec::new();
    let mut images: Vec<String> = Vec::new();
    let mut image_at: Vec<(usize, String)> = Vec::new();
    for (ev, range) in parser.by_ref() {
        match &ev {
            Event::Start(Tag::Heading { .. }) if depth == 0 => heading = Some((range.start, String::new())),
            Event::End(TagEnd::Heading(_)) if depth == 0 => heads.extend(heading.take().map(|(at, title)| (at, Some(title)))),
            // A wide table widens the Ui it is in: what follows it is drawn
            // in a chunk of its own, at the width shown.
            Event::End(TagEnd::Table) if depth == 1 => heads.push((range.end, None)),
            Event::Start(Tag::Link { dest_url, .. }) => {
                if is_local_link(dest_url) && !local_links.iter().any(|l: &String| l.as_str() == dest_url.as_ref()) {
                    local_links.push(dest_url.to_string());
                }
            }
            Event::Start(Tag::Image { dest_url, .. }) => {
                if !images.iter().any(|i| i.as_str() == dest_url.as_ref()) {
                    images.push(dest_url.to_string());
                }
                image_at.push((range.start, dest_url.to_string()));
            }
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
    let defs: String = parser.reference_definitions().iter().map(|(_, d)| format!("\n{}\n", body[d.span.clone()].trim_end())).collect();
    let mut chunks = Vec::new();
    let mut used: Vec<String> = Vec::new();
    let (mut at, mut anchor) = (0, None);
    let cut = |from: usize, to: usize, anchor: Option<String>, chunks: &mut Vec<Chunk>| {
        let mut t = body[from..to].to_string();
        if !t.trim().is_empty() {
            t.push_str(&defs);
            let images = image_at.iter().filter(|(at, _)| (from..to).contains(at)).map(|(_, d)| d.clone()).collect();
            chunks.push(Chunk { anchor, text: t, images });
        }
    };
    for (start, title) in heads {
        cut(at, start, anchor.take(), &mut chunks);
        at = start;
        let Some(title) = title else { continue };
        let base = slug(&title);
        let mut a = base.clone();
        let mut n = 0;
        while used.contains(&a) {
            n += 1;
            a = format!("{base}-{n}");
        }
        used.push(a.clone());
        anchor = Some(a);
    }
    cut(at, body.len(), anchor, &mut chunks);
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
    doc.held.get_or_init(|| images::Held::new(ui.ctx(), doc.images.iter().map(|d| image_uri(&scheme, d)).collect()));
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
                    clicked = doc.local_links.iter().find(|l| cache.get_link_hook(l) == Some(true)).cloned();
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
/// %-escapes) and its anchor. No path for a link inside the file.
pub fn resolve_link(dir: &Path, link: &str) -> (Option<std::path::PathBuf>, Option<String>) {
    let (path, anchor) = match link.split_once('#') {
        Some((p, a)) => (p, Some(percent_decode(a))),
        None => (link, None),
    };
    if path.is_empty() {
        return (None, anchor);
    }
    let path = percent_decode(path.strip_prefix("file:").unwrap_or(path)).replace('/', "\\");
    let p = Path::new(&path);
    let full = if p.is_absolute() { p.to_path_buf() } else { dir.join(p) };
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
        assert!(doc.chunks.iter().all(|c| c.text.contains("[r]: other.md#x")), "the definitions go with every chunk");
        assert!(!doc.chunks[0].text.contains("title"), "no front matter");
    }

    #[test]
    fn what_follows_a_table_is_a_chunk_of_its_own() {
        let doc = prepare("| a | b |\n|---|---|\n| 1 | 2 |\n\nafter the table\n");
        assert_eq!(doc.chunks.len(), 2);
        assert!(doc.chunks[1].text.contains("after the table") && doc.chunks[1].anchor.is_none());
    }

    #[test]
    fn local_links_resolve_from_the_folder() {
        let dir = Path::new("D:\\docs\\02");
        assert_eq!(resolve_link(dir, "#前提"), (None, Some("前提".to_string())));
        assert_eq!(resolve_link(dir, "../01/a%20b.md#x"), (Some(PathBuf::from("D:\\docs\\01\\a b.md")), Some("x".to_string())));
        assert_eq!(resolve_link(dir, "%E7%94%BB.md"), (Some(PathBuf::from("D:\\docs\\02\\画.md")), None));
        assert_eq!(slug(" A b_c-d "), "a-b_c-d");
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
