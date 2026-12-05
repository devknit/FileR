//! Inspector: a per-panel side view previewing the item under the cursor.

use crate::fsutil::{self, Entry};
use crate::i18n::{tr, trf};
use crate::theme::{glyph, mono_font, Palette};
use crate::widgets::{self, icon_button, paint_glyph};
use egui::{Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2};
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

const IMAGE_LIMIT: u64 = 96 * 1024 * 1024;

enum Content {
    Empty,
    Text {
        lines: Vec<String>,
        encoding: &'static str,
        truncated: bool,
        /// The preview of a Markdown file.
        markdown: Option<crate::markdown::Doc>,
        /// The table of a CSV or TSV file.
        table: Option<crate::csv::Table>,
    },
    Image,
    Folder(Vec<Entry>),
    Binary,
    Error(String),
    /// Being read off the UI thread (a slow drive would stall it), since.
    Loading(std::time::Instant),
}

/// How long reading may take before "Loading..." is shown.
const LOADING_SHOWN_AFTER: std::time::Duration = std::time::Duration::from_millis(150);

/// What `read_content` sent, once it has; not shown if the reading stopped
/// (it panicked) without sending.
fn read_result(rx: &Receiver<Content>) -> Option<Content> {
    match rx.try_recv() {
        Ok(content) => Some(content),
        Err(TryRecvError::Disconnected) => Some(Content::Binary),
        Err(TryRecvError::Empty) => None,
    }
}

/// What a folder or a file (other than an image) shows; read off the UI
/// thread.
fn read_content(path: &std::path::Path, is_dir: bool, ext: &str) -> Content {
    if is_dir {
        return match fsutil::read_dir(path) {
            Ok(mut list) => {
                list.retain(|x| !x.hidden);
                list.sort_by(|a, b| b.is_dir.cmp(&a.is_dir).then_with(|| fsutil::natural_cmp(&a.name, &b.name)));
                Content::Folder(list)
            }
            Err(err) => Content::Error(err.to_string()),
        };
    }
    match crate::textload::load_text(path) {
        Ok(Some((text, truncated, encoding))) => Content::Text {
            lines: text.lines().map(|l| l.replace('\t', "    ")).collect(),
            encoding,
            truncated,
            markdown: crate::markdown::is_markdown(ext).then(|| crate::markdown::prepare(&text)),
            table: crate::csv::delimiter(ext).map(|d| crate::csv::Table::parse(&text, d)),
        },
        Ok(None) => Content::Binary,
        Err(err) => Content::Error(err.to_string()),
    }
}

pub enum Event {
    None,
    Close,
    ToggleLayout,
    /// Open the menu of the image filter above the button at this point.
    FilterMenu(Pos2),
    /// Open the menu of the image channels above the button at this point.
    ChannelMenu(Pos2),
    /// Open the menu of the Markdown themes above the button at this point.
    ThemeMenu(Pos2),
    /// A link of a Markdown file to a file or folder: show it in the listing.
    Reveal(PathBuf),
}

/// How the inspector draws a Markdown file: its theme, the theme's id and
/// whether the serif fonts are loaded.
pub struct MarkdownLook<'a> {
    pub theme: crate::markdown::Theme,
    pub id: &'a str,
    pub serif: bool,
}

/// The widths of a table's columns and the heights of its rows (the header
/// first), for the font size `font_px`.
struct TableLayout {
    font_px: f32,
    widths: Vec<f32>,
    heights: Vec<f32>,
}

/// A key for the inspector while it has the keys: it moves the caret in the
/// text, the cell chosen in a table, or else scrolls.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Nav {
    Up,
    Down,
    Left,
    Right,
    PageUp,
    PageDown,
    Home,
    End,
}

/// A place in the text: its line (in the file) and the character in it.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Default)]
pub struct TextPos {
    pub line: usize,
    pub ch: usize,
}

/// What a drag in a table chooses: cells, whole columns (from the column
/// letters) or whole rows (from the row numbers).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Drag {
    Cells,
    Columns,
    Rows,
}

impl Drop for Inspector {
    fn drop(&mut self) {
        self.forget_image();
    }
}

/// A decoded image: unmultiplied RGBA, and which channels its file has.
struct Decoded {
    size: [usize; 2],
    /// The image's own size (`size` is smaller when it was scaled down to
    /// fit in a texture).
    full: [usize; 2],
    rgba: Vec<u8>,
    color: bool,
    alpha: bool,
}

pub struct Inspector {
    /// Inspector below the list instead of to the right.
    pub below: bool,
    /// Which inspector asks the decoder: an image one asks for does not take
    /// the place of another's.
    id: u64,
    path: Option<PathBuf>,
    content: Content,
    image: Option<TextureHandle>,
    image_size: [usize; 2],
    image_rx: Option<Receiver<Option<Decoded>>>,
    content_rx: Option<Receiver<Content>>,
    source: Option<Decoded>,
    /// R, G, B and A as chosen (see `shown_channels` for those drawn).
    channels: [bool; 4],
    /// Pixels drawn with the nearest filter instead of bilinear.
    pub nearest: bool,
    /// A line drawn around the image, outside it, to show where it ends.
    pub outline: bool,
    /// The channels and filter the texture was made with.
    uploaded: Option<([bool; 4], bool)>,
    fit: bool,
    zoom: f32,
    pub line_numbers: bool,
    pub wrap: bool,
    filter: String,
    /// A Markdown file shown as its text instead of the preview.
    pub markdown_source: bool,
    markdown_cache: egui_commonmark::CommonMarkCache,
    /// A CSV or TSV file shown as its text instead of the table.
    pub table_source: bool,
    /// The sizes of the table's columns and rows, and the font size they are
    /// for.
    table_layout: Option<TableLayout>,
    /// The heading to scroll to (its anchor) once this file is shown.
    goto: Option<(PathBuf, String)>,
    /// The keys pressed (with Shift, with Ctrl), done when drawn.
    navs: Vec<(Nav, bool, bool)>,
    /// The text chosen: where the choice began and where it ends, the caret.
    text_sel: Option<(TextPos, TextPos)>,
    /// The cells chosen (the row in the table, the header being 0, and the
    /// column): where the choice began and where it ends, the active cell.
    cell_sel: Option<((usize, usize), (usize, usize))>,
    /// Part of the text of one cell chosen: its row and column, and the
    /// characters from and to. It counts while that cell alone is chosen.
    cell_text: Option<(usize, usize, usize, usize)>,
    /// The caret or the active cell moved with the keys: it is scrolled into
    /// view when drawn.
    caret_scroll: bool,
    /// When the caret last moved (it shows at once, then blinks).
    caret_time: f64,
    /// Where Up and Down keep the caret across the lines (from the left of
    /// the text).
    want_x: Option<f32>,
    /// The first line of the text, or row of the table, drawn: the keys start
    /// there while nothing is chosen.
    first_drawn: usize,
    /// The width the text was wrapped at.
    wrap_w: f32,
    /// A drag choosing text or cells is on.
    drag: Option<Drag>,
    /// The scrolling of a drag gone past the view, done when drawn.
    drag_scroll: Vec2,
}

impl Inspector {
    pub fn new(below: bool) -> Self {
        static NEXT_ID: AtomicU64 = AtomicU64::new(0);
        Self {
            below,
            id: NEXT_ID.fetch_add(1, Ordering::Relaxed),
            path: None,
            content: Content::Empty,
            image: None,
            image_size: [0, 0],
            image_rx: None,
            content_rx: None,
            source: None,
            channels: [true; 4],
            nearest: false,
            outline: false,
            uploaded: None,
            fit: true,
            zoom: 1.0,
            line_numbers: true,
            wrap: false,
            filter: String::new(),
            markdown_source: false,
            markdown_cache: egui_commonmark::CommonMarkCache::default(),
            table_source: false,
            table_layout: None,
            goto: None,
            navs: Vec::new(),
            text_sel: None,
            cell_sel: None,
            cell_text: None,
            caret_scroll: false,
            caret_time: 0.0,
            want_x: None,
            first_drawn: 0,
            wrap_w: 0.0,
            drag: None,
            drag_scroll: Vec2::ZERO,
        }
    }

    /// Moves the caret or the active cell (or scrolls) as the key `n` does,
    /// with Shift and Ctrl as given, when drawn next.
    pub fn nav(&mut self, n: Nav, shift: bool, ctrl: bool) {
        self.navs.push((n, shift, ctrl));
    }

    /// The text chosen past the caret: some text, more than one cell, or a
    /// part of a cell's text.
    pub fn has_selection(&self) -> bool {
        self.text_sel.is_some_and(|(a, b)| a != b) || self.cell_sel.is_some_and(|(a, b)| a != b) || self.chosen_cell_text().is_some()
    }

    /// Lets go of the text chosen, keeping the caret and the active cell.
    pub fn clear_selection(&mut self) {
        self.text_sel = self.text_sel.map(|(_, b)| (b, b));
        self.cell_sel = self.cell_sel.map(|(_, b)| (b, b));
        self.cell_text = None;
        self.drag = None;
    }

    /// The caret: the line and the character before which it stands.
    pub fn caret(&self) -> Option<TextPos> {
        self.text_sel.map(|(_, b)| b)
    }

    /// The first line of the text, or row of the table, drawn.
    #[cfg(test)]
    pub fn first_drawn(&self) -> usize {
        self.first_drawn
    }

    /// The active cell: its row (the header being 0) and its column.
    /// Still reading what it shows (off the UI thread).
    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.content_rx.is_some() || self.image_rx.is_some()
    }

    pub fn active_cell(&self) -> Option<(usize, usize)> {
        self.cell_sel.map(|(_, b)| b)
    }

    /// The part of a cell's text chosen, while that cell alone is chosen:
    /// its row, column, and the characters from and to (in order).
    fn chosen_cell_text(&self) -> Option<(usize, usize, usize, usize)> {
        let (r, c, a, b) = self.cell_text.filter(|&(_, _, a, b)| a != b)?;
        (self.cell_sel == Some(((r, c), (r, c)))).then_some((r, c, a.min(b), a.max(b)))
    }

    /// Chooses all the text shown (the lines the filter leaves), or all the
    /// cells of the table.
    pub fn select_all(&mut self) {
        let (preview, as_table) = (self.shows_markdown(), self.shows_table());
        match &self.content {
            Content::Text { table: Some(t), .. } if as_table => {
                if t.cols > 0 && !t.rows.is_empty() {
                    self.cell_sel = Some(((0, 0), (t.rows.len() - 1, t.cols - 1)));
                    self.cell_text = None;
                }
            }
            Content::Text { lines, .. } if !preview => {
                let q = self.filter.to_lowercase();
                let mut shown = (0..lines.len()).filter(|&n| line_shown(&lines[n], &q));
                if let Some(first) = shown.next() {
                    let last = shown.next_back().unwrap_or(first);
                    self.text_sel = Some((TextPos { line: first, ch: 0 }, TextPos { line: last, ch: lines[last].chars().count() }));
                }
            }
            _ => {}
        }
    }

    /// The text chosen, as it is copied: the lines shown in it, or the cells
    /// as tab-separated values (as spreadsheets take them).
    pub fn selected_text(&self) -> Option<String> {
        let q = self.filter.to_lowercase();
        match &self.content {
            Content::Text { table: Some(t), .. } if self.shows_table() => {
                if let Some((r, c, a, b)) = self.chosen_cell_text() {
                    let f = crate::csv::cell_text(t.rows.get(r)?.get(c)?);
                    return Some(f.chars().skip(a).take(b - a).collect());
                }
                let ((r0, c0), (r1, c1)) = ordered_cells(self.cell_sel?);
                let rows: Vec<String> = (r0..=r1.min(t.rows.len().saturating_sub(1)))
                    .filter(|&r| r == 0 || row_shown(&t.rows[r], &q))
                    .map(|r| (c0..=c1).map(|c| tsv_field(t.rows[r].get(c).map(String::as_str).unwrap_or(""))).collect::<Vec<_>>().join("\t"))
                    .collect();
                Some(rows.join("\r\n"))
            }
            Content::Text { lines, .. } if !self.shows_markdown() => {
                let (a, b) = self.text_sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) }).filter(|(a, b)| a != b)?;
                let parts: Vec<String> = (a.line..=b.line.min(lines.len().saturating_sub(1)))
                    .filter(|&n| line_shown(&lines[n], &q))
                    .map(|n| {
                        let from = if n == a.line { a.ch } else { 0 };
                        let to = if n == b.line { b.ch } else { usize::MAX };
                        lines[n].chars().skip(from).take(to.saturating_sub(from)).collect()
                    })
                    .collect();
                Some(parts.join("\r\n"))
            }
            _ => None,
        }
    }

    /// Puts the text chosen on the clipboard (the Markdown preview copies
    /// its own).
    pub fn copy(&self, ctx: &egui::Context) {
        if let Some(t) = self.selected_text().filter(|t| !t.is_empty()) {
            ctx.copy_text(t);
        }
    }

    /// A Markdown file is shown as its preview.
    pub fn shows_markdown(&self) -> bool {
        matches!(self.content, Content::Text { markdown: Some(_), .. }) && !self.markdown_source
    }

    /// A CSV or TSV file is shown as its table.
    pub fn shows_table(&self) -> bool {
        matches!(self.content, Content::Text { table: Some(_), .. }) && !self.table_source
    }

    /// The image's channels R, G, B and A: whether its file has each, and
    /// whether each is drawn. None while no image is shown.
    pub fn channels(&self) -> Option<([bool; 4], [bool; 4])> {
        let src = self.source.as_ref()?;
        Some(([src.color, src.color, src.color, src.alpha], shown_channels(self.channels, src.color, src.alpha)))
    }

    /// Shows every channel the image has.
    pub fn all_channels(&mut self) {
        self.channels = [true; 4];
    }

    /// Shows channel `c` only, unless the image does not have it.
    pub fn solo_channel(&mut self, c: usize) {
        if self.channels().is_some_and(|(available, _)| available[c]) {
            self.channels = [false; 4];
            self.channels[c] = true;
        }
    }

    /// Turns channel `c` on or off, unless it is missing or the last one on.
    pub fn toggle_channel(&mut self, c: usize) {
        let Some((available, shown)) = self.channels() else { return };
        let src = self.source.as_ref().unwrap();
        let fallback = chosen_channels(self.channels, src.color, src.alpha).iter().all(|&on| !on);
        let mut next = if fallback { shown } else { self.channels };
        next[c] = !shown[c];
        if available[c] && chosen_channels(next, src.color, src.alpha).iter().any(|&on| on) {
            self.channels = next;
        }
    }

    /// Lets go of the file shown, keeping how it is shown (channels, filter,
    /// outline...) for the next time the inspector opens.
    pub fn clear(&mut self) {
        self.unload();
        self.path = None;
        self.content = Content::Empty;
    }

    fn unload(&mut self) {
        self.image = None;
        self.forget_image();
        self.content_rx = None;
        self.source = None;
        self.uploaded = None;
        self.filter.clear();
        self.table_layout = None;
        self.fit = true;
        self.navs.clear();
        self.text_sel = None;
        self.cell_sel = None;
        self.cell_text = None;
        self.drag = None;
        self.want_x = None;
        self.first_drawn = 0;
    }

    /// No longer waits for the image asked for: still waiting to be decoded,
    /// it is not, and the other inspectors' come sooner.
    fn forget_image(&mut self) {
        if self.image_rx.take().is_some() {
            decoder().forget(self.id);
        }
    }

    fn load(&mut self, ctx: &egui::Context, e: Option<&Entry>) {
        self.unload();
        self.content = match e {
            None => Content::Empty,
            Some(e) if e.is_dir => self.read_later(ctx, e),
            Some(e) if fsutil::is_image(e) && e.size <= IMAGE_LIMIT => {
                let (tx, rx) = channel();
                let path = e.path.clone();
                let ctx = ctx.clone();
                // Larger than a texture can be, an image would stop the app
                // when uploaded: it is shown scaled down.
                let max_side = ctx.input(|i| i.max_texture_side).max(1) as u32;
                decoder().ask(self.id, DecodeJob { path, max_side, tx, ctx });
                self.image_rx = Some(rx);
                Content::Image
            }
            Some(e) => self.read_later(ctx, e),
        };
    }

    /// Reads a folder or a file off the UI thread; `Loading` until then.
    fn read_later(&mut self, ctx: &egui::Context, e: &Entry) -> Content {
        let (tx, rx) = channel();
        let (path, is_dir, ext) = (e.path.clone(), e.is_dir, e.ext.clone());
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(read_content(&path, is_dir, &ext));
            ctx.request_repaint();
        });
        self.content_rx = Some(rx);
        Content::Loading(std::time::Instant::now())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn ui(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        rect: Rect,
        entry: Option<&Entry>,
        font_pt: f32,
        round: bool,
        icons: &mut crate::icons::IconCache,
        md: &MarkdownLook,
        focused: bool,
    ) -> Event {
        let path = entry.map(|e| e.path.clone());
        if path != self.path {
            self.path = path;
            self.load(ui.ctx(), entry);
        }
        if let Some(rx) = &self.image_rx {
            let got = match rx.try_recv() {
                Ok(img) => Some(img),
                // The decoding stopped on this image (it panicked): not shown.
                Err(TryRecvError::Disconnected) => Some(None),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(img) = got {
                self.image_rx = None;
                match img {
                    Some(img) => {
                        self.image_size = img.full;
                        self.source = Some(img);
                    }
                    None => self.content = Content::Binary,
                }
            }
        }
        if let Some(rx) = &self.content_rx {
            if let Some(content) = read_result(rx) {
                self.content_rx = None;
                self.content = content;
            }
        }
        if let Some(src) = &self.source {
            let shown = shown_channels(self.channels, src.color, src.alpha);
            if self.uploaded != Some((shown, self.nearest)) {
                let img = ColorImage::from_rgba_unmultiplied(src.size, &compose(&src.rgba, shown));
                let options = if self.nearest { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
                match &mut self.image {
                    Some(tex) => tex.set(img, options),
                    None => self.image = Some(ui.ctx().load_texture("inspector", img, options)),
                }
                self.uploaded = Some((shown, self.nearest));
            }
        }

        let mut ev = Event::None;
        ui.painter().rect_filled(rect, 0.0, p.bg);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 30.0));
        let body = Rect::from_min_max(Pos2::new(rect.left(), header.bottom()), Pos2::new(rect.right(), rect.bottom() - 34.0));
        let footer = Rect::from_min_max(Pos2::new(rect.left(), body.bottom()), rect.max);

        // Header: name, view tools, layout toggle, close
        let mut hui = ui.new_child(egui::UiBuilder::new().max_rect(header.shrink2(Vec2::new(6.0, 2.0))).layout(egui::Layout::right_to_left(egui::Align::Center)));
        if icon_button(&mut hui, p, glyph::CLOSE, 26.0, true, false, round).on_hover_text(tr("inspector.close")).clicked() {
            ev = Event::Close;
        }
        hui.add_space(6.0);
        if icon_button(&mut hui, p, glyph::LIST, 26.0, true, self.below, round)
            .on_hover_text(tr("inspector.below"))
            .clicked()
            && !self.below
        {
            ev = Event::ToggleLayout;
        }
        if icon_button(&mut hui, p, glyph::SPLIT_RIGHT, 26.0, true, !self.below, round)
            .on_hover_text(tr("inspector.right"))
            .clicked()
            && self.below
        {
            ev = Event::ToggleLayout;
        }
        hui.add_space(8.0);
        let preview = self.shows_markdown();
        let as_table = self.shows_table();
        match &self.content {
            Content::Text { markdown, table, .. } => {
                if markdown.is_some()
                    && icon_button(&mut hui, p, glyph::EYE, 26.0, true, preview, round)
                        .on_hover_text(tr("inspector.markdown_preview"))
                        .clicked()
                {
                    self.markdown_source = !self.markdown_source;
                }
                if table.is_some()
                    && icon_button(&mut hui, p, glyph::EYE, 26.0, true, as_table, round)
                        .on_hover_text(tr("inspector.table"))
                        .clicked()
                {
                    self.table_source = !self.table_source;
                }
                if !preview && !as_table {
                    if icon_button(&mut hui, p, glyph::RETURN, 26.0, true, self.wrap, round)
                        .on_hover_text(tr("inspector.wrap"))
                        .clicked()
                    {
                        self.wrap = !self.wrap;
                    }
                    if icon_button(&mut hui, p, glyph::LIST, 26.0, true, self.line_numbers, round)
                        .on_hover_text(tr("inspector.line_numbers"))
                        .clicked()
                    {
                        self.line_numbers = !self.line_numbers;
                    }
                } else if as_table
                    && icon_button(&mut hui, p, glyph::LIST, 26.0, true, self.line_numbers, round)
                        .on_hover_text(tr("inspector.row_numbers"))
                        .clicked()
                {
                    self.line_numbers = !self.line_numbers;
                }
            }
            Content::Image => {
                if icon_button(&mut hui, p, glyph::ONE_TO_ONE, 26.0, true, !self.fit && (self.zoom - 1.0).abs() < 0.001, round)
                    .on_hover_text(tr("inspector.actual_size"))
                    .clicked()
                {
                    self.fit = false;
                    self.zoom = 1.0;
                }
                if icon_button(&mut hui, p, glyph::ZOOM_FIT, 26.0, true, self.fit, round)
                    .on_hover_text(tr("inspector.fit"))
                    .clicked()
                {
                    self.fit = true;
                }
            }
            _ => {}
        }
        if let Some(e) = entry {
            let left = header.left() + 8.0;
            let right = (hui.min_rect().left() - 12.0).max(left + 10.0);
            let r = Rect::from_min_max(Pos2::new(left, header.top()), Pos2::new(right, header.bottom()));
            widgets::paint_truncated(ui, r, widgets::simple_job(&e.name, FontId::proportional(12.0), p.text), false);
        }

        let font_px = font_pt * 96.0 / 72.0;
        let mono = mono_font(font_px);
        // The keys and a drag past the view scroll by this much (in egui,
        // scrolling up and left is positive).
        let step = font_px + 4.0;
        let page = (body.height() - step * 2.0).max(step);
        let mut delta = std::mem::take(&mut self.drag_scroll);
        // In the text and the table the keys move the caret or the active
        // cell, elsewhere they scroll.
        let navs = std::mem::take(&mut self.navs);
        let caret_keys = matches!(self.content, Content::Text { .. }) && !preview;
        for (n, _, _) in navs.iter().filter(|_| !caret_keys) {
            match n {
                Nav::Up => delta.y += step,
                Nav::Down => delta.y -= step,
                Nav::Left => delta.x += step * 2.0,
                Nav::Right => delta.x -= step * 2.0,
                Nav::PageUp => delta.y += page,
                Nav::PageDown => delta.y -= page,
                Nav::Home => delta.y += 1.0e9,
                Nav::End => delta.y -= 1.0e9,
            }
        }
        let scroll_by_keys = |ui: &Ui| {
            if delta != Vec2::ZERO {
                ui.scroll_with_delta(delta);
            }
        };
        let sel_fill = p.accent.gamma_multiply(0.4);
        let (pressed, down, pointer, shift, now) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.interact_pos(), i.modifiers.shift, i.time));
        if !down && !pressed {
            self.drag = None;
        }
        let mut status: Vec<String> = Vec::new();
        let mut zoom_label: Option<String> = None;
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        bui.set_clip_rect(body);
        match &self.content {
            Content::Empty => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("inspector.none"), FontId::proportional(12.0), p.text_dim);
            }
            Content::Error(err) => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, err, FontId::proportional(12.0), p.danger);
            }
            Content::Loading(since) => {
                // Said only when it takes a while (no flicker otherwise).
                if since.elapsed() >= LOADING_SHOWN_AFTER {
                    bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("palette.loading"), FontId::proportional(12.0), p.text_dim);
                } else {
                    bui.ctx().request_repaint_after(LOADING_SHOWN_AFTER - since.elapsed());
                }
            }
            Content::Binary => {
                if let Some(e) = entry {
                    if let Some(t) = icons.entry_thumb(e, 256) {
                        let side = body.width().min(body.height()).min(256.0) * 0.8;
                        let r = Rect::from_center_size(body.center(), Vec2::splat(side));
                        bui.painter().image(t, r, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    status.push(fsutil::type_label(e));
                    status.push(fsutil::format_size(e.size));
                }
            }
            Content::Folder(list) => {
                let row_h = font_px + 12.0;
                egui::ScrollArea::vertical().id_salt("insp_folder").auto_shrink([false, false]).show_rows(&mut bui, row_h, list.len(), |ui, range| {
                    for e in &list[range] {
                        let (r, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), Sense::hover());
                        if let Some(t) = icons.entry_icon(e, 32) {
                            let ir = Rect::from_center_size(Pos2::new(r.left() + 18.0, r.center().y), Vec2::splat(16.0));
                            ui.painter().image(t, ir, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        }
                        ui.painter().text(Pos2::new(r.left() + 34.0, r.center().y), Align2::LEFT_CENTER, &e.name, FontId::proportional(font_px), p.text);
                    }
                    scroll_by_keys(ui);
                });
                status.push(trf("inspector.items", &[("count", &list.len())]));
            }
            Content::Text { lines, encoding, truncated, markdown: Some(doc), .. } if preview => {
                let dir = entry.and_then(|e| e.path.parent()).map(|d| d.to_path_buf()).unwrap_or_default();
                let mut goto = self.goto.as_ref().filter(|(p, _)| Some(p) == self.path.as_ref()).map(|(_, a)| a.clone());
                let had = goto.is_some();
                let clicked = crate::markdown::show(&mut bui, &mut self.markdown_cache, doc, &dir, &md.theme, font_px, md.serif, &mut goto, delta);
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
                            ev = Event::Reveal(target);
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
            Content::Text { encoding, truncated, table: Some(table), .. } if as_table => {
                let font = FontId::proportional(font_px);
                if self.table_layout.as_ref().is_none_or(|l| l.font_px != font_px) {
                    let painter = bui.painter();
                    let mut widths = vec![0.0_f32; table.cols];
                    for row in &table.rows {
                        for (w, f) in widths.iter_mut().zip(row) {
                            if f.is_empty() {
                                continue;
                            }
                            let tw = painter.layout_no_wrap(crate::csv::cell_text(f), font.clone(), p.text).size().x;
                            *w = w.max(tw);
                        }
                    }
                    let widths: Vec<f32> = widths.into_iter().map(|w| (w + 16.0).clamp(40.0, 320.0)).collect();
                    let heights = table
                        .rows
                        .iter()
                        .map(|row| {
                            let text_h = row
                                .iter()
                                .zip(&widths)
                                .filter(|(f, _)| !f.is_empty())
                                .map(|(f, w)| painter.layout(crate::csv::cell_text(f), font.clone(), p.text, w - 16.0).size().y)
                                .fold(font_px, f32::max);
                            text_h.ceil() + 8.0
                        })
                        .collect();
                    self.table_layout = Some(TableLayout { font_px, widths, heights });
                }
                let TableLayout { widths, heights, .. } = self.table_layout.as_ref().unwrap();
                let q = self.filter.to_lowercase();
                let data = table.rows.get(1..).unwrap_or_default();
                let shown: Vec<(usize, &Vec<String>)> = data
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| q.is_empty() || r.iter().any(|f| f.to_lowercase().contains(&q)))
                    .collect();
                let mut tops = Vec::with_capacity(shown.len() + 1);
                tops.push(0.0_f32);
                for (n, _) in &shown {
                    tops.push(tops[tops.len() - 1] + heights[n + 1]);
                }
                let gutter = if self.line_numbers {
                    let digits = data.len().max(1).to_string().len() as f32;
                    digits * font_px * 0.62 + 16.0
                } else {
                    0.0
                };
                let total_w = gutter + widths.iter().sum::<f32>();
                let letters = Rect::from_min_size(body.min, Vec2::new(body.width(), font_px + 8.0));
                let head_h = heights.first().copied().unwrap_or(font_px + 8.0).min((body.height() - letters.height()) / 2.0);
                let head = Rect::from_min_size(letters.left_bottom(), Vec2::new(body.width(), head_h));
                let rows_rect = Rect::from_min_max(Pos2::new(body.left(), head.bottom()), body.max);
                let ncols = widths.len();
                // The keys move the active cell through the header and the rows
                // shown (the k-th of them), Shift taking the cells on the way.
                if ncols > 0 && !navs.is_empty() {
                    let last_k = shown.len();
                    let row_of = |k: usize| if k == 0 { 0 } else { shown[k - 1].0 + 1 };
                    let k_of = |r: usize| if r == 0 { 0 } else { (shown.partition_point(|(m, _)| m + 1 < r) + 1).min(last_k) };
                    let page_rows = if shown.is_empty() { 1 } else { ((rows_rect.height() * shown.len() as f32 / tops[shown.len()]).floor() as usize).saturating_sub(1).max(1) };
                    for &(n, shift, ctrl) in &navs {
                        let (anchor, (r, c)) = match self.cell_sel {
                            Some(s) => s,
                            None => {
                                let start = (row_of(k_of(self.first_drawn)), 0);
                                self.cell_sel = Some((start, start));
                                self.cell_text = None;
                                self.caret_scroll = true;
                                if !(ctrl && matches!(n, Nav::Home | Nav::End)) {
                                    continue;
                                }
                                (start, start)
                            }
                        };
                        let (k, c) = (k_of(r), c.min(ncols - 1));
                        let (k, c) = match n {
                            Nav::Up => (if ctrl { 0 } else { k.saturating_sub(1) }, c),
                            Nav::Down => (if ctrl { last_k } else { (k + 1).min(last_k) }, c),
                            Nav::Left => (k, if ctrl { 0 } else { c.saturating_sub(1) }),
                            Nav::Right => (k, if ctrl { ncols - 1 } else { (c + 1).min(ncols - 1) }),
                            Nav::PageUp => (k.saturating_sub(page_rows), c),
                            Nav::PageDown => ((k + page_rows).min(last_k), c),
                            Nav::Home => (if ctrl { 0 } else { k }, 0),
                            Nav::End => (if ctrl { last_k } else { k }, ncols - 1),
                        };
                        let to = (row_of(k), c);
                        self.cell_sel = Some((if shift { anchor } else { to }, to));
                        self.cell_text = None;
                        self.caret_scroll = true;
                    }
                }
                // Under the table and its scroll bars (added after it): a press
                // or a drag on the cells, the column letters or the row numbers
                // chooses cells, columns or rows.
                let sel_resp = bui.interact(Rect::from_min_max(letters.min, body.max), bui.id().with("insp_table_sel"), Sense::click_and_drag());
                let cells = self.cell_sel.filter(|(a, b)| a != b).map(ordered_cells);
                let active = self.active_cell();
                let part = self.chosen_cell_text();
                let scroll_cell = if std::mem::take(&mut self.caret_scroll) { active } else { None };
                let active_stroke = if focused { Stroke::new(2.0_f32, p.accent) } else { Stroke::new(1.0_f32, p.accent.gamma_multiply(0.6)) };
                let mut rui = bui.new_child(egui::UiBuilder::new().max_rect(rows_rect).layout(egui::Layout::top_down(egui::Align::Min)));
                rui.set_clip_rect(rows_rect);
                let ln = self.line_numbers;
                let paint_row = |ui: &Ui, r: Rect, n: Option<usize>, row: &[String]| {
                    if let Some(n) = n.filter(|_| ln) {
                        ui.painter().text(Pos2::new(r.left() + gutter - 8.0, r.top() + 4.0), Align2::RIGHT_TOP, n.to_string(), font.clone(), p.text_dim);
                    }
                    // The row in the table: the header is 0, the data from 1.
                    let ri = n.unwrap_or(0);
                    let mut x = r.left() + gutter;
                    for (c, w) in widths.iter().enumerate() {
                        let cell = Rect::from_min_size(Pos2::new(x, r.top()), Vec2::new(*w, r.height()));
                        x += w;
                        if cell.left() > ui.clip_rect().right() {
                            break;
                        }
                        if !ui.is_rect_visible(cell) {
                            continue;
                        }
                        let f = row.get(c).map_or("", String::as_str);
                        if cells.is_some_and(|((r0, c0), (r1, c1))| (r0..=r1).contains(&ri) && (c0..=c1).contains(&c)) {
                            ui.painter().rect_filled(cell, 0.0, sel_fill);
                        }
                        ui.painter().vline(cell.right(), cell.y_range(), Stroke::new(1.0_f32, p.chrome));
                        if !f.is_empty() {
                            let (galley, at) = cell_galley(ui, f, &font, p.text, cell, n.is_some());
                            let painter = ui.painter().with_clip_rect(cell.intersect(ui.clip_rect()));
                            if let Some((_, _, a, b)) = part.filter(|&(pr, pc, ..)| (pr, pc) == (ri, c)) {
                                paint_text_selection(&painter, &galley, at, 0, TextPos { line: 0, ch: a }, TextPos { line: 0, ch: b }, sel_fill, 0.0);
                            }
                            painter.galley(at, galley, p.text);
                        }
                        if active == Some((ri, c)) {
                            ui.painter().rect_stroke(cell, 0.0, active_stroke, egui::StrokeKind::Inside);
                        }
                    }
                };
                let mut first_row = self.first_drawn;
                let out = egui::ScrollArea::both().id_salt("insp_table").auto_shrink([false, false]).drag_to_scroll(false).show_viewport(&mut rui, |ui, viewport| {
                    ui.set_min_size(Vec2::new(total_w, tops[tops.len() - 1]) + Vec2::splat(bar_room(ui)));
                    let origin = ui.min_rect().min;
                    // The active cell moved with the keys comes into view (the
                    // header's always is, above the rows).
                    if let Some((r, c)) = scroll_cell {
                        let left = origin.x + if c == 0 { 0.0 } else { gutter + widths[..c].iter().sum::<f32>() };
                        let right = origin.x + gutter + widths[..=c].iter().sum::<f32>();
                        let (top, bottom) = match shown.iter().position(|(m, _)| m + 1 == r) {
                            Some(k) => (tops[k], tops[k + 1]),
                            None => (viewport.top(), viewport.top()),
                        };
                        let target = Rect::from_x_y_ranges(left..=right, origin.y + top..=origin.y + bottom).expand(bar_room(ui));
                        ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
                    }
                    let first = tops.partition_point(|&t| t <= viewport.top()).saturating_sub(1);
                    first_row = match shown.get(first) {
                        Some((m, _)) if viewport.top() > 0.0 => m + 1,
                        _ => 0,
                    };
                    for (k, (n, row)) in shown.iter().enumerate().skip(first) {
                        if tops[k] > viewport.bottom() {
                            break;
                        }
                        let r = Rect::from_min_size(origin + Vec2::new(0.0, tops[k]), Vec2::new(total_w, tops[k + 1] - tops[k]));
                        if n % 2 == 1 {
                            ui.painter().rect_filled(r, 0.0, p.alt_row);
                        }
                        paint_row(ui, r, Some(n + 1), row);
                    }
                    scroll_by_keys(ui);
                });
                if let Some(header) = table.rows.first() {
                    let mut hui = bui.new_child(egui::UiBuilder::new().max_rect(head));
                    hui.set_clip_rect(head);
                    hui.painter().rect_filled(head, 0.0, p.chrome);
                    let r = Rect::from_min_size(Pos2::new(head.left() - out.state.offset.x, head.top()), Vec2::new(total_w, heights[0]));
                    paint_row(&hui, r, None, header);
                }
                let mut lui = bui.new_child(egui::UiBuilder::new().max_rect(letters));
                lui.set_clip_rect(letters);
                lui.painter().rect_filled(letters, 0.0, p.bg);
                let mut x = letters.left() - out.state.offset.x + gutter;
                for (c, w) in widths.iter().enumerate() {
                    let cell = Rect::from_min_size(Pos2::new(x, letters.top()), Vec2::new(*w, letters.height()));
                    x += w;
                    if !lui.is_rect_visible(cell) {
                        continue;
                    }
                    lui.painter().vline(cell.right(), cell.y_range(), Stroke::new(1.0_f32, p.chrome));
                    lui.painter().text(cell.center(), Align2::CENTER_CENTER, crate::csv::column_name(c), font.clone(), p.text_dim);
                }
                // Where a point falls in the table: its column (none on the row
                // numbers) and its row (the header above the rows).
                self.first_drawn = first_row;
                let off = out.state.offset;
                let last_row = table.rows.len().saturating_sub(1);
                let col_at = |x: f32| -> Option<usize> {
                    let mut cx = x - body.left() + off.x - gutter;
                    if cx < 0.0 {
                        return None;
                    }
                    for (c, w) in widths.iter().enumerate() {
                        if cx < *w {
                            return Some(c);
                        }
                        cx -= w;
                    }
                    Some(ncols.saturating_sub(1))
                };
                let row_at = |y: f32| -> usize {
                    if y < head.bottom() || shown.is_empty() {
                        return 0;
                    }
                    let cy = y - rows_rect.top() + off.y;
                    let k = tops.partition_point(|t| *t <= cy).saturating_sub(1).min(shown.len() - 1);
                    shown[k].0 + 1
                };
                // The character of cell (`ri`, `c`) at a point, as its text is
                // drawn.
                let char_in = |ri: usize, c: usize, pos: Pos2| -> Option<usize> {
                    let f = table.rows.get(ri)?.get(c)?;
                    let left = rows_rect.left() - off.x + gutter + widths[..c].iter().sum::<f32>();
                    let (top, h) = if ri == 0 {
                        (head.top(), heights[0])
                    } else {
                        let k = shown.iter().position(|(m, _)| m + 1 == ri)?;
                        (rows_rect.top() - off.y + tops[k], tops[k + 1] - tops[k])
                    };
                    let (galley, at) = cell_galley(&bui, f, &font, p.text, Rect::from_min_size(Pos2::new(left, top), Vec2::new(widths[c], h)), ri > 0);
                    Some(galley.cursor_from_pos(pos - at).ccursor.index)
                };
                if let Some(pos) = pointer.filter(|_| ncols > 0) {
                    let to = |mode: Drag| {
                        let c = col_at(pos.x).unwrap_or(0);
                        match mode {
                            Drag::Cells => (row_at(pos.y), c),
                            Drag::Columns => (last_row, c),
                            Drag::Rows => (row_at(pos.y), ncols - 1),
                        }
                    };
                    if pressed && sel_resp.hovered() {
                        let (mode, from) = if pos.y < letters.bottom() {
                            (Drag::Columns, (0, col_at(pos.x).unwrap_or(0)))
                        } else {
                            match col_at(pos.x) {
                                None => (Drag::Rows, (row_at(pos.y), 0)),
                                Some(c) => (Drag::Cells, (row_at(pos.y), c)),
                            }
                        };
                        self.cell_sel = Some(match self.cell_sel {
                            Some((a, _)) if shift => (a, to(mode)),
                            _ => (from, to(mode)),
                        });
                        // A press in a cell also puts the start of a choice of
                        // its text there.
                        self.cell_text = if mode == Drag::Cells && !shift { char_in(from.0, from.1, pos).map(|ch| (from.0, from.1, ch, ch)) } else { None };
                        self.drag = Some(mode);
                    } else if let Some(mode) = self.drag.filter(|_| down) {
                        let t = to(mode);
                        if let Some(s) = self.cell_sel.as_mut() {
                            s.1 = t;
                        }
                        if let Some(ct) = self.cell_text.as_mut().filter(|ct| (ct.0, ct.1) == t) {
                            if let Some(ch) = char_in(t.0, t.1, pos) {
                                ct.3 = ch;
                            }
                        }
                        self.drag_scroll = drag_past(rows_rect, pos, step, true);
                        bui.ctx().request_repaint();
                    }
                    if sel_resp.double_clicked() && pos.y >= letters.bottom() {
                        if let Some(c) = col_at(pos.x) {
                            let r = row_at(pos.y);
                            if let (Some(ch), Some(f)) = (char_in(r, c, pos), table.rows.get(r).and_then(|row| row.get(c))) {
                                let (a, b) = word_at(&crate::csv::cell_text(f), ch);
                                self.cell_sel = Some(((r, c), (r, c)));
                                self.cell_text = Some((r, c, a, b));
                                self.drag = None;
                            }
                        }
                    }
                }
                status.push(encoding.to_string());
                status.push(trf("inspector.rows", &[("count", &data.len())]));
                status.push(trf("inspector.columns", &[("count", &table.cols)]));
                if *truncated {
                    status.push(tr("inspector.truncated"));
                }
            }
            Content::Text { lines, encoding, truncated, .. } => {
                let q = self.filter.to_lowercase();
                let shown: Vec<(usize, &String)> = lines.iter().enumerate().filter(|(_, l)| line_shown(l, &q)).collect();
                let gutter = if self.line_numbers {
                    let digits = lines.len().max(1).to_string().len() as f32;
                    digits * font_px * 0.62 + 22.0
                } else {
                    10.0
                };
                let row_h = font_px + 4.0;
                let wrap = self.wrap;
                let ln = self.line_numbers;
                let nums: Vec<usize> = shown.iter().map(|(n, _)| *n).collect();
                if !nums.is_empty() && !navs.is_empty() {
                    let wrap_w = if self.wrap_w > 0.0 { self.wrap_w } else { (body.width() - gutter).max(20.0) };
                    let layout = |n: usize| -> Arc<egui::Galley> {
                        if wrap {
                            bui.painter().layout(lines[n].clone(), mono.clone(), p.text, wrap_w)
                        } else {
                            bui.painter().layout_no_wrap(lines[n].clone(), mono.clone(), p.text)
                        }
                    };
                    let page_rows = ((body.height() / (row_h + bui.spacing().item_spacing.y)).floor() as usize).saturating_sub(1).max(1);
                    for &(n, shift, ctrl) in &navs {
                        let (anchor, caret) = match self.text_sel {
                            Some(s) => s,
                            None => {
                                let line = nums[nums.partition_point(|&m| m < self.first_drawn).min(nums.len() - 1)];
                                let start = TextPos { line, ch: 0 };
                                self.text_sel = Some((start, start));
                                self.caret_scroll = true;
                                if !(ctrl && matches!(n, Nav::Home | Nav::End)) {
                                    continue;
                                }
                                (start, start)
                            }
                        };
                        let (lo, hi) = if anchor <= caret { (anchor, caret) } else { (caret, anchor) };
                        let to = if !shift && !ctrl && lo != hi && matches!(n, Nav::Left | Nav::Right) {
                            self.want_x = None;
                            if n == Nav::Left {
                                lo
                            } else {
                                hi
                            }
                        } else {
                            caret_moved(caret, n, ctrl, page_rows, lines, &nums, &layout, &mut self.want_x)
                        };
                        self.text_sel = Some((if shift { anchor } else { to }, to));
                        self.caret_scroll = true;
                    }
                    self.caret_time = now;
                }
                // Under the rows and the scroll bars (added after it): a press
                // or a drag on the text chooses it.
                let sel_resp = bui.interact(body, bui.id().with("insp_text_sel"), Sense::click_and_drag());
                let sel = self.text_sel.map(|(a, b)| if a <= b { (a, b) } else { (b, a) }).filter(|(a, b)| a != b);
                let caret = self.caret();
                let caret_on = caret.is_some() && caret_shown(&bui, focused, self.caret_time);
                let scroll_caret = if std::mem::take(&mut self.caret_scroll) { caret } else { None };
                let line_end_w = font_px * 0.4;
                // The lines drawn: the line, its text, where the text is and the
                // row it is in.
                let mut drawn: Vec<(usize, Arc<egui::Galley>, Pos2, Rect)> = Vec::new();
                let mut draw_line = |ui: &Ui, n: usize, galley: Arc<egui::Galley>, r: Rect| {
                    if ln {
                        ui.painter().text(Pos2::new(r.left() + gutter - 10.0, r.top() + row_h / 2.0), Align2::RIGHT_CENTER, (n + 1).to_string(), mono.clone(), p.text_dim);
                    }
                    let at = text_origin(&galley, r, gutter, row_h);
                    if let Some((a, b)) = sel {
                        paint_text_selection(ui.painter(), &galley, at, n, a, b, sel_fill, line_end_w);
                    }
                    ui.painter().galley(at, galley.clone(), p.text);
                    if let Some(c) = caret.filter(|c| caret_on && c.line == n) {
                        ui.painter().rect_filled(caret_rect(&galley, at, c.ch), 0.0, p.text);
                    }
                    drawn.push((n, galley, at, r));
                };
                let to_caret = |ui: &Ui, cr: Rect, line: Rect| {
                    let margin = step * 2.0;
                    let left = if cr.left() - line.left() < gutter + margin * 2.0 { line.left() } else { cr.left() - margin };
                    let target = Rect::from_x_y_ranges(left..=cr.right() + margin, line.y_range()).expand2(Vec2::new(0.0, bar_room(ui)));
                    ui.scroll_to_rect_animation(target, None, egui::style::ScrollAnimation::none());
                };
                if wrap {
                    egui::ScrollArea::vertical().id_salt("insp_text").auto_shrink([false, false]).drag_to_scroll(false).show(&mut bui, |ui| {
                        let w = (ui.available_width() - gutter).max(20.0);
                        self.wrap_w = w;
                        for (n, l) in &shown {
                            let galley = ui.painter().layout(l.to_string(), mono.clone(), p.text, w);
                            let (r, _) = ui.allocate_exact_size(Vec2::new(gutter + w, galley.size().y.max(row_h)), Sense::hover());
                            if let Some(c) = scroll_caret.filter(|c| c.line == *n) {
                                let cr = caret_rect(&galley, text_origin(&galley, r, gutter, row_h), c.ch);
                                to_caret(ui, cr, cr);
                            }
                            if ui.is_rect_visible(r) {
                                draw_line(ui, *n, galley, r);
                            }
                        }
                        scroll_by_keys(ui);
                    });
                } else {
                    // A row more than the lines, empty, so the last line can
                    // come out from under the scroll bar.
                    egui::ScrollArea::both().id_salt("insp_text").auto_shrink([false, false]).drag_to_scroll(false).show_rows(&mut bui, row_h, shown.len() + 1, |ui, range| {
                        // The caret's row, drawn or not: rows are as high as
                        // `row_h` and the spacing.
                        if let Some(c) = scroll_caret {
                            let k = nums.partition_point(|&m| m < c.line);
                            if nums.get(k) == Some(&c.line) {
                                let y = ui.max_rect().top() + (k as f32 - range.start as f32) * (row_h + ui.spacing().item_spacing.y);
                                let r = Rect::from_min_size(Pos2::new(ui.max_rect().left(), y), Vec2::new(gutter, row_h));
                                let galley = ui.painter().layout_no_wrap(lines[c.line].clone(), mono.clone(), p.text);
                                to_caret(ui, caret_rect(&galley, text_origin(&galley, r, gutter, row_h), c.ch), r);
                            }
                        }
                        for (n, l) in &shown[range.start.min(shown.len())..range.end.min(shown.len())] {
                            let galley = ui.painter().layout_no_wrap(l.to_string(), mono.clone(), p.text);
                            let (r, _) = ui.allocate_exact_size(Vec2::new(gutter + galley.size().x + 20.0, row_h), Sense::hover());
                            draw_line(ui, *n, galley, r);
                        }
                        scroll_by_keys(ui);
                    });
                }
                if let Some(d) = drawn.iter().find(|d| d.3.bottom() > body.top() + 1.0) {
                    self.first_drawn = d.0;
                }
                // Where a point falls in the text: above the lines drawn, the
                // start of the first; below them, the end of the last.
                let hit = |pos: Pos2| -> Option<TextPos> {
                    let first = drawn.first()?;
                    let last = drawn.last()?;
                    if pos.y < first.3.top() {
                        return Some(TextPos { line: first.0, ch: 0 });
                    }
                    if pos.y >= last.3.bottom() {
                        return Some(TextPos { line: last.0, ch: last.1.text().chars().count() });
                    }
                    let (n, galley, at, _) = drawn.iter().find(|d| pos.y < d.3.bottom() + 2.0)?;
                    Some(TextPos { line: *n, ch: galley.cursor_from_pos(pos - *at).ccursor.index })
                };
                if let Some(pos) = pointer {
                    if pressed && sel_resp.hovered() {
                        if let Some(t) = hit(pos) {
                            self.text_sel = Some(match self.text_sel {
                                Some((a, _)) if shift => (a, t),
                                _ => (t, t),
                            });
                            self.drag = Some(Drag::Cells);
                            self.want_x = None;
                            self.caret_time = now;
                        }
                    } else if self.drag.is_some() && down {
                        if let (Some(t), Some(s)) = (hit(pos), self.text_sel.as_mut()) {
                            s.1 = t;
                        }
                        self.drag_scroll = drag_past(body, pos, step, !wrap);
                        bui.ctx().request_repaint();
                    }
                    if sel_resp.double_clicked() {
                        if let Some(t) = hit(pos) {
                            let (from, to) = word_at(&lines[t.line], t.ch);
                            self.text_sel = Some((TextPos { line: t.line, ch: from }, TextPos { line: t.line, ch: to }));
                            self.drag = None;
                        }
                    }
                }
                status.push(encoding.to_string());
                status.push(trf("inspector.lines", &[("count", &lines.len())]));
                if *truncated {
                    status.push(tr("inspector.truncated"));
                }
            }
            Content::Image => {
                paint_checker(&bui, body, p);
                if let Some(tex) = &self.image {
                    let [w, h] = self.image_size;
                    let (w, h) = (w as f32, h as f32);
                    let fit_zoom = (body.width() / w).min(body.height() / h).min(1.0);
                    let scroll = bui.ctx().input(|i| if i.modifiers.ctrl { i.raw_scroll_delta.y } else { 0.0 });
                    if scroll != 0.0 && bui.rect_contains_pointer(body) {
                        let base = if self.fit { fit_zoom } else { self.zoom };
                        self.zoom = (base * if scroll > 0.0 { 1.15 } else { 1.0 / 1.15 }).clamp(0.02, 32.0);
                        self.fit = false;
                    }
                    let z = if self.fit { fit_zoom } else { self.zoom };
                    let size = Vec2::new(w * z, h * z);
                    let outline = self.outline;
                    egui::ScrollArea::both().id_salt("insp_img").auto_shrink([false, false]).show(&mut bui, |ui| {
                        let avail = ui.available_size();
                        let (r, _) = ui.allocate_exact_size(size.max(avail), Sense::hover());
                        let img_rect = Rect::from_center_size(r.center(), size);
                        ui.painter().image(tex.id(), img_rect, Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                        if outline {
                            ui.painter().rect_stroke(img_rect, 0.0, Stroke::new(1.0_f32, p.accent), egui::StrokeKind::Outside);
                        }
                        scroll_by_keys(ui);
                    });
                    status.push(format!("{} × {}", w as u32, h as u32));
                    zoom_label = Some(format!("{}%", (z * 100.0).round() as u32));
                } else {
                    bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("status.loading"), FontId::proportional(12.0), p.text_dim);
                }
            }
        }

        // Footer
        ui.painter().rect_filled(footer, 0.0, p.bg);
        let mut fui = ui.new_child(egui::UiBuilder::new().max_rect(footer.shrink2(Vec2::new(8.0, 4.0))).layout(egui::Layout::left_to_right(egui::Align::Center)));
        if preview {
            let labels: Vec<String> = crate::markdown::THEMES.iter().map(|id| crate::markdown::label(id)).collect();
            let resp = dropdown_button(&mut fui, p, round, crate::markdown::label(md.id), &labels, tr("inspector.markdown_theme"));
            if resp.clicked() {
                ev = Event::ThemeMenu(resp.rect.left_top());
            }
        } else if matches!(self.content, Content::Text { .. }) {
            let hint = match &self.content {
                Content::Text { table: Some(t), .. } if as_table => trf("inspector.filter_rows", &[("count", &t.rows.len().saturating_sub(1))]),
                Content::Text { lines, .. } => trf("inspector.filter_lines", &[("count", &lines.len())]),
                _ => String::new(),
            };
            let fr = fui.allocate_exact_size(Vec2::new((footer.width() * 0.45).min(240.0), 26.0), Sense::hover()).0;
            fui.painter().rect_filled(fr, widgets::radius(round, 5), p.chrome);
            paint_glyph(&fui, Pos2::new(fr.left() + 14.0, fr.center().y), glyph::SEARCH, 12.0, p.text_dim);
            let mut child = fui.new_child(egui::UiBuilder::new().max_rect(Rect::from_min_max(Pos2::new(fr.left() + 26.0, fr.top() + 4.0), fr.max - Vec2::new(4.0, 2.0))));
            let te = child.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .frame(false)
                    .hint_text(egui::RichText::new(hint).color(p.text_dim))
                    .desired_width(fr.width() - 34.0),
            );
            widgets::edit_menu(&te, &mut self.filter, true);
        }
        if let Some(src) = &self.source {
            let shown = shown_channels(self.channels, src.color, src.alpha);
            let label: String = "RGBA".chars().zip(shown).filter(|(_, on)| *on).map(|(c, _)| c).collect();
            let resp = dropdown_button(&mut fui, p, round, label, &["RGBA".to_string()], tr("inspector.channels"));
            if resp.clicked() {
                ev = Event::ChannelMenu(resp.rect.left_top());
            }
            fui.add_space(6.0);
            let label = tr(if self.nearest { "inspector.nearest" } else { "inspector.bilinear" });
            let resp = dropdown_button(&mut fui, p, round, label, &[tr("inspector.nearest"), tr("inspector.bilinear")], tr("inspector.filter"));
            if resp.clicked() {
                ev = Event::FilterMenu(resp.rect.left_top());
            }
            fui.add_space(10.0);
            let font = FontId::proportional(12.0);
            let label = fui.painter().layout_no_wrap(tr("inspector.outline"), font, p.text);
            let (r, resp) = fui.allocate_exact_size(Vec2::new(label.size().x + 30.0, 24.0), Sense::click());
            if resp.hovered() {
                fui.painter().rect_filled(r, widgets::radius(round, 4), p.hover);
            }
            widgets::paint_check(&fui, p, Rect::from_center_size(Pos2::new(r.left() + 13.0, r.center().y), Vec2::splat(14.0)), self.outline);
            fui.painter().galley(Pos2::new(r.left() + 26.0, r.center().y - label.size().y / 2.0), label, p.text);
            if resp.on_hover_text(tr("inspector.outline_tip")).clicked() {
                self.outline = !self.outline;
            }
        }
        fui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(z) = &zoom_label {
                let (r, _) = ui.allocate_exact_size(Vec2::new(44.0, 24.0), Sense::hover());
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.accent);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, z, FontId::proportional(12.0), Color32::WHITE);
            }
            for s in status.iter().rev() {
                ui.label(egui::RichText::new(s).color(p.text));
                ui.add_space(6.0);
            }
        });
        ui.painter().vline(rect.left(), rect.y_range(), Stroke::new(1.0_f32, p.chrome));
        ev
    }
}

/// The line is shown with the filter `q` (lowercase).
fn line_shown(line: &str, q: &str) -> bool {
    q.is_empty() || line.to_lowercase().contains(q)
}

/// The row of a table is shown with the filter `q` (lowercase).
fn row_shown(row: &[String], q: &str) -> bool {
    q.is_empty() || row.iter().any(|f| f.to_lowercase().contains(q))
}

/// The cells from the top left corner to the bottom right one.
fn ordered_cells(((r0, c0), (r1, c1)): ((usize, usize), (usize, usize))) -> ((usize, usize), (usize, usize)) {
    ((r0.min(r1), c0.min(c1)), (r0.max(r1), c0.max(c1)))
}

/// A cell as tab-separated values hold it: quoted when it holds a tab, a
/// line break or a quote.
fn tsv_field(f: &str) -> String {
    if f.contains(['\t', '\n', '\r', '"']) {
        format!("\"{}\"", f.replace('"', "\"\""))
    } else {
        f.to_string()
    }
}

/// The word around the character `ch` of `line` (its letters, digits and
/// underscores, or else the character alone), as characters from and to.
fn word_at(line: &str, ch: usize) -> (usize, usize) {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return (0, 0);
    }
    let at = ch.min(chars.len() - 1);
    let word = |c: char| c.is_alphanumeric() || c == '_';
    if !word(chars[at]) {
        return (at, at + 1);
    }
    let from = chars[..at].iter().rposition(|c| !word(*c)).map_or(0, |k| k + 1);
    let to = chars[at..].iter().position(|c| !word(*c)).map_or(chars.len(), |k| at + k);
    (from, to)
}

/// The scrolling of a drag at `pos` gone past `view`: more the farther it
/// goes, up to a few steps a frame.
fn drag_past(view: Rect, pos: Pos2, step: f32, sideways: bool) -> Vec2 {
    let past = |v: f32, lo: f32, hi: f32| {
        if v < lo {
            (lo - v).min(step * 3.0)
        } else if v > hi {
            -(v - hi).min(step * 3.0)
        } else {
            0.0
        }
    };
    let x = if sideways { past(pos.x, view.left(), view.right()) } else { 0.0 };
    Vec2::new(x, past(pos.y, view.top(), view.bottom()))
}

/// Paints the part of line `line` (laid out in `galley`, drawn at `at`)
/// chosen from `a` to `b`, with a little more past its end when the choice
/// goes on to the next line.
#[allow(clippy::too_many_arguments)]
fn paint_text_selection(painter: &egui::Painter, galley: &egui::Galley, at: Pos2, line: usize, a: TextPos, b: TextPos, fill: Color32, end_w: f32) {
    if line < a.line || line > b.line {
        return;
    }
    let start = if line == a.line { a.ch } else { 0 };
    let end = if line == b.line { b.ch } else { usize::MAX };
    let last = galley.rows.len().saturating_sub(1);
    let mut off = 0;
    for (k, row) in galley.rows.iter().enumerate() {
        let n = row.char_count_including_newline();
        let shown = row.char_count_excluding_newline();
        let s = start.clamp(off, off + n) - off;
        let e = end.clamp(off, off + n) - off;
        let past = k == last && end > off + n;
        if s < e || (past && s <= shown) {
            let x0 = row.x_offset(s.min(shown));
            let x1 = row.x_offset(e.min(shown)) + if past { end_w } else { 0.0 };
            painter.rect_filled(Rect::from_min_max(at + Vec2::new(x0, row.rect.top()), at + Vec2::new(x1, row.rect.bottom())), 0.0, fill);
        }
        off += n;
    }
}

/// Where the text of a line laid out in `galley` is drawn in its row `r`:
/// past the line numbers, in the middle of the row's height.
fn text_origin(galley: &egui::Galley, r: Rect, gutter: f32, row_h: f32) -> Pos2 {
    Pos2::new(r.left() + gutter, r.top() + ((row_h - galley.rows.first().map_or(row_h, |w| w.rect.height())) / 2.0).max(0.0))
}

/// The row of `galley` (wrapped) holding character `ch`, and the character
/// that row starts with. Where a line wraps, the caret goes on the next row.
fn galley_row(galley: &egui::Galley, ch: usize) -> (usize, usize) {
    let last = galley.rows.len().saturating_sub(1);
    let mut off = 0;
    for (k, row) in galley.rows.iter().enumerate() {
        let n = row.char_count_including_newline();
        if ch < off + n || k == last {
            return (k, off);
        }
        off += n;
    }
    (0, 0)
}

/// The caret before character `ch` of the text laid out in `galley`, drawn
/// at `at`.
fn caret_rect(galley: &egui::Galley, at: Pos2, ch: usize) -> Rect {
    let (k, off) = galley_row(galley, ch);
    let Some(row) = galley.rows.get(k) else {
        return Rect::from_min_size(at, Vec2::new(2.0, 0.0));
    };
    let x = at.x + row.x_offset(ch - off);
    Rect::from_x_y_ranges(x - 0.5..=x + 1.5, at.y + row.rect.top()..=at.y + row.rect.bottom())
}

/// The room a scroll bar takes over the edge of a view: what is scrolled into
/// view keeps that far from it.
fn bar_room(ui: &Ui) -> f32 {
    let s = &ui.spacing().scroll;
    s.bar_width + s.bar_outer_margin + s.bar_inner_margin
}

/// The caret shows: it has the keys, and is on in its blinking (half a
/// second on, half off, on from when it last moved, at `since`).
fn caret_shown(ui: &Ui, focused: bool, since: f64) -> bool {
    if !focused {
        return false;
    }
    let phase = (ui.input(|i| i.time) - since).max(0.0) % 1.0;
    let wait = if phase < 0.5 { 0.5 - phase } else { 1.0 - phase };
    ui.ctx().request_repaint_after(std::time::Duration::from_secs_f64(wait.max(0.01)));
    phase < 0.5
}

/// The text of the cell `f` laid out in `cell`, and where it is drawn: the
/// numbers of the data rows to the right.
fn cell_galley(ui: &Ui, f: &str, font: &FontId, color: Color32, cell: Rect, data: bool) -> (Arc<egui::Galley>, Pos2) {
    let galley = ui.painter().layout(crate::csv::cell_text(f), font.clone(), color, cell.width() - 16.0);
    let left = if data && crate::csv::is_number(f) { cell.right() - 8.0 - galley.size().x } else { cell.left() + 8.0 };
    (galley, Pos2::new(left, cell.top() + 4.0))
}

/// The kind of a character, for the word keys: letters, digits and
/// underscores (0), spaces (1), or others (2).
fn char_kind(c: char) -> u8 {
    if c.is_alphanumeric() || c == '_' {
        0
    } else if c.is_whitespace() {
        1
    } else {
        2
    }
}

/// Where Ctrl+Left goes from `at`: the start of the word before.
fn word_left(chars: &[char], at: usize) -> usize {
    let mut i = at.min(chars.len());
    while i > 0 && char_kind(chars[i - 1]) == 1 {
        i -= 1;
    }
    if i > 0 {
        let k = char_kind(chars[i - 1]);
        while i > 0 && char_kind(chars[i - 1]) == k {
            i -= 1;
        }
    }
    i
}

/// Where Ctrl+Right goes from `at`: past the word and the spaces after it.
fn word_right(chars: &[char], at: usize) -> usize {
    let mut i = at.min(chars.len());
    if i < chars.len() && char_kind(chars[i]) != 1 {
        let k = char_kind(chars[i]);
        while i < chars.len() && char_kind(chars[i]) == k {
            i += 1;
        }
    }
    while i < chars.len() && char_kind(chars[i]) == 1 {
        i += 1;
    }
    i
}

/// Where the key `n` (with Ctrl or not) takes the caret `c` in the text:
/// `shown` the lines the filter leaves (in order), `layout` a line as drawn
/// (wrapped or not), `page` the rows a page key goes by. Up and Down go by the
/// rows drawn and keep the caret's x in `want_x`; the other keys let it go.
#[allow(clippy::too_many_arguments)]
fn caret_moved(c: TextPos, n: Nav, ctrl: bool, page: usize, lines: &[String], shown: &[usize], layout: &dyn Fn(usize) -> Arc<egui::Galley>, want_x: &mut Option<f32>) -> TextPos {
    let len = |line: usize| lines[line].chars().count();
    let k = shown.partition_point(|&m| m < c.line).min(shown.len() - 1);
    let c = if shown[k] == c.line { TextPos { line: c.line, ch: c.ch.min(len(c.line)) } } else { TextPos { line: shown[k], ch: 0 } };
    let rows = match n {
        Nav::Up | Nav::Down => 1,
        Nav::PageUp | Nav::PageDown => page,
        _ => 0,
    };
    if rows > 0 {
        let down = matches!(n, Nav::Down | Nav::PageDown);
        let mut g = layout(c.line);
        let (mut row, off) = galley_row(&g, c.ch);
        let x = *want_x.get_or_insert_with(|| g.rows.get(row).map_or(0.0, |r| r.x_offset(c.ch - off)));
        let mut k = k;
        for _ in 0..rows {
            if down {
                if row + 1 < g.rows.len() {
                    row += 1;
                } else if k + 1 < shown.len() {
                    k += 1;
                    g = layout(shown[k]);
                    row = 0;
                } else {
                    return TextPos { line: shown[k], ch: len(shown[k]) };
                }
            } else if row > 0 {
                row -= 1;
            } else if k > 0 {
                k -= 1;
                g = layout(shown[k]);
                row = g.rows.len().saturating_sub(1);
            } else {
                return TextPos { line: shown[k], ch: 0 };
            }
        }
        let start: usize = g.rows[..row].iter().map(|r| r.char_count_including_newline()).sum();
        let ch = start + g.rows.get(row).map_or(0, |r| r.char_at(x));
        return TextPos { line: shown[k], ch };
    }
    *want_x = None;
    let chars: Vec<char> = lines[c.line].chars().collect();
    match n {
        Nav::Left if c.ch > 0 => TextPos { line: c.line, ch: if ctrl { word_left(&chars, c.ch) } else { c.ch - 1 } },
        Nav::Left if k > 0 => TextPos { line: shown[k - 1], ch: len(shown[k - 1]) },
        Nav::Right if c.ch < chars.len() => TextPos { line: c.line, ch: if ctrl { word_right(&chars, c.ch) } else { c.ch + 1 } },
        Nav::Right if k + 1 < shown.len() => TextPos { line: shown[k + 1], ch: 0 },
        Nav::Home if ctrl => TextPos { line: shown[0], ch: 0 },
        Nav::Home => TextPos { line: c.line, ch: 0 },
        Nav::End if ctrl => TextPos { line: shown[shown.len() - 1], ch: len(shown[shown.len() - 1]) },
        Nav::End => TextPos { line: c.line, ch: chars.len() },
        _ => c,
    }
}

/// A button showing `label` with a down arrow, opening a menu. As wide as the
/// widest of `labels` (all it can show), so it keeps its width.
fn dropdown_button(ui: &mut Ui, p: &Palette, round: bool, label: String, labels: &[String], tip: String) -> egui::Response {
    let font = FontId::proportional(12.0);
    let text_w = labels.iter().map(|l| ui.painter().layout_no_wrap(l.clone(), font.clone(), p.text).size().x).fold(0.0, f32::max);
    let (r, resp) = ui.allocate_exact_size(Vec2::new(text_w + 34.0, 24.0), Sense::click());
    ui.painter().rect_filled(r, widgets::radius(round, 4), if resp.hovered() { p.hover } else { p.chrome });
    ui.painter().text(Pos2::new(r.left() + 10.0, r.center().y), Align2::LEFT_CENTER, label, font, p.text);
    paint_glyph(ui, Pos2::new(r.right() - 12.0, r.center().y), glyph::CHEVRON_DOWN_SMALL, 10.0, p.text_dim);
    resp.on_hover_text(tip)
}

/// The channels drawn for the chosen ones: a channel the image does not have
/// is not drawn. A grayscale image has its gray in R, G and B together: shown
/// unless none of them is chosen (its alpha alone).
/// When none of the chosen is drawn (alpha alone for an image without it),
/// every channel the image has is.
fn shown_channels(chosen: [bool; 4], color: bool, alpha: bool) -> [bool; 4] {
    let shown = chosen_channels(chosen, color, alpha);
    if shown.iter().any(|&on| on) {
        shown
    } else {
        [true, true, true, alpha]
    }
}

/// The chosen channels that the image has.
fn chosen_channels(chosen: [bool; 4], color: bool, alpha: bool) -> [bool; 4] {
    let gray = chosen[..3].iter().any(|&on| on);
    let rgb = |c: usize| if color { chosen[c] } else { gray };
    [rgb(0), rgb(1), rgb(2), chosen[3] && alpha]
}

/// RGBA pixels showing the channels `on`: two or more of R, G and B in
/// their colors (the others at 0); one of them, or A alone, in gray. Opaque
/// unless A is on.
/// An image as the inspector shows it: no side longer than `max_side`.
fn decoded(i: image::DynamicImage, max_side: u32) -> Decoded {
    let ct = i.color();
    let full = [i.width() as usize, i.height() as usize];
    let i = if i.width() > max_side || i.height() > max_side { i.resize(max_side, max_side, image::imageops::FilterType::Triangle) } else { i };
    let rgba = i.to_rgba8();
    Decoded { size: [rgba.width() as usize, rgba.height() as usize], full, rgba: rgba.into_raw(), color: ct.has_color(), alpha: ct.has_alpha() }
}

struct DecodeJob {
    path: PathBuf,
    max_side: u32,
    tx: Sender<Option<Decoded>>,
    ctx: egui::Context,
}

/// Decodes the images shown, one at a time. A decoding cannot be stopped:
/// when the cursor moves on quickly, the images passed over while one is
/// decoded are not decoded at all.
fn decoder() -> &'static OneAtATime<DecodeJob> {
    static DECODER: OnceLock<OneAtATime<DecodeJob>> = OnceLock::new();
    DECODER.get_or_init(|| {
        OneAtATime::new(|job: DecodeJob| {
            let img = image::open(&job.path).ok().map(|i| decoded(i, job.max_side));
            let _ = job.tx.send(img);
            job.ctx.request_repaint();
        })
    })
}

/// Work done on one thread, an item at a time. Asked for while it works, an
/// item replaces the one waiting from the same asker: only the last one each
/// asks for is wanted. Those of other askers wait their turn (were they
/// replaced, an inspector would wait for an image never decoded).
struct OneAtATime<J: Send + 'static> {
    next: Arc<(Mutex<(VecDeque<(u64, J)>, bool)>, Condvar)>,
}

impl<J: Send + 'static> OneAtATime<J> {
    fn new(work: impl Fn(J) + Send + 'static) -> Self {
        let next = Arc::new((Mutex::new((VecDeque::<(u64, J)>::new(), false)), Condvar::new()));
        let shared = next.clone();
        std::thread::spawn(move || loop {
            let job = {
                let (lock, wake) = &*shared;
                let mut slot = lock.lock().unwrap();
                loop {
                    if slot.1 {
                        return;
                    }
                    if let Some((_, job)) = slot.0.pop_front() {
                        break job;
                    }
                    slot = wake.wait(slot).unwrap();
                }
            };
            // An item that panics (a decoder falling over a broken image)
            // is dropped, its asker told by its channel closing: the thread
            // goes on with the others.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| work(job)));
        });
        Self { next }
    }

    fn ask(&self, from: u64, job: J) {
        {
            let mut slot = self.next.0.lock().unwrap();
            match slot.0.iter_mut().find(|(f, _)| *f == from) {
                Some(waiting) => waiting.1 = job,
                None => slot.0.push_back((from, job)),
            }
        }
        self.next.1.notify_one();
    }

    /// Drops the item waiting from `from`, if any.
    fn forget(&self, from: u64) {
        self.next.0.lock().unwrap().0.retain(|(f, _)| *f != from);
    }
}

impl<J: Send + 'static> Drop for OneAtATime<J> {
    fn drop(&mut self) {
        self.next.0.lock().unwrap().1 = true;
        self.next.1.notify_one();
    }
}

fn compose(src: &[u8], on: [bool; 4]) -> Vec<u8> {
    let colors: Vec<usize> = (0..3).filter(|&c| on[c]).collect();
    let mut out = Vec::with_capacity(src.len());
    for px in src.chunks_exact(4) {
        let a = if on[3] { px[3] } else { 255 };
        match colors.as_slice() {
            [] => out.extend_from_slice(&[px[3], px[3], px[3], 255]),
            [c] => out.extend_from_slice(&[px[*c], px[*c], px[*c], a]),
            _ => out.extend_from_slice(&[
                if on[0] { px[0] } else { 0 },
                if on[1] { px[1] } else { 0 },
                if on[2] { px[2] } else { 0 },
                a,
            ]),
        }
    }
    out
}

fn paint_checker(ui: &Ui, rect: Rect, p: &Palette) {
    let s = 24.0;
    let a = p.bg;
    let b = p.chrome;
    ui.painter().rect_filled(rect, 0.0, a);
    let cols = (rect.width() / s).ceil() as i32;
    let rows = (rect.height() / s).ceil() as i32;
    for y in 0..rows {
        for x in 0..cols {
            if (x + y) % 2 == 0 {
                continue;
            }
            let r = Rect::from_min_size(rect.min + Vec2::new(x as f32 * s, y as f32 * s), Vec2::splat(s)).intersect(rect);
            ui.painter().rect_filled(r, 0.0, b);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{compose, decoded, shown_channels};

    #[test]
    fn an_image_larger_than_a_texture_is_scaled_down() {
        let img = image::DynamicImage::new_rgba8(300, 100);
        let d = decoded(img.clone(), 128);
        assert_eq!(d.full, [300, 100], "its own size is kept");
        assert_eq!(d.size, [128, 43]);
        assert_eq!(d.rgba.len(), 128 * 43 * 4);
        let d = decoded(img, 300);
        assert_eq!(d.size, [300, 100], "one that fits stays as it is");
    }

    const PX: [u8; 4] = [10, 20, 30, 40];

    #[test]
    fn channels_combine_in_color_and_alone_in_gray() {
        assert_eq!(compose(&PX, [true; 4]), PX, "all channels: the image as it is");
        assert_eq!(compose(&PX, [true, true, false, true]), [10, 20, 0, 40], "R and G in their colors");
        assert_eq!(compose(&PX, [true, false, true, false]), [10, 0, 30, 255], "without A it is opaque");
        assert_eq!(compose(&PX, [false, true, false, false]), [20, 20, 20, 255], "G alone in gray");
        assert_eq!(compose(&PX, [false, false, true, true]), [30, 30, 30, 40], "B alone keeps A when A is on");
        assert_eq!(compose(&PX, [false, false, false, true]), [40, 40, 40, 255], "A alone in gray");
    }

    #[test]
    fn missing_channels_are_not_shown() {
        assert_eq!(shown_channels([true; 4], true, false), [true, true, true, false], "no alpha: A is off");
        assert_eq!(shown_channels([true, false, false, true], false, true), [true; 4], "gray in R, G and B together");
        assert_eq!(shown_channels([false, false, false, true], false, true), [false, false, false, true], "the alpha of a gray image alone");
        assert_eq!(shown_channels([true, false, true, true], true, true), [true, false, true, true]);
        assert_eq!(shown_channels([false, false, false, true], true, false), [true, true, true, false], "alpha alone, but no alpha: all it has");
    }

    #[test]
    fn folders_and_text_are_read_for_the_inspector() {
        use super::{read_content, Content};
        let dir = std::env::temp_dir().join(format!("filer_insp_read_{}", std::process::id()));
        std::fs::create_dir_all(dir.join("b_folder")).unwrap();
        std::fs::write(dir.join("a.md"), "# Title\nline\tx").unwrap();
        match read_content(&dir, true, "") {
            Content::Folder(list) => assert_eq!(list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>(), ["b_folder", "a.md"]),
            _ => panic!("not a folder"),
        }
        match read_content(&dir.join("a.md"), false, "md") {
            Content::Text { lines, markdown, .. } => {
                assert_eq!(lines, ["# Title", "line    x"]);
                assert!(markdown.is_some());
            }
            _ => panic!("not text"),
        }
        assert!(matches!(read_content(&dir.join("gone.txt"), false, "txt"), Content::Error(_)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn only_one_image_is_decoded_at_a_time_and_only_the_last_asked_for() {
        use super::OneAtATime;
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Mutex};
        let running = Arc::new(AtomicUsize::new(0));
        let most = Arc::new(AtomicUsize::new(0));
        let done = Arc::new(Mutex::new(Vec::new()));
        let (r, m, d) = (running.clone(), most.clone(), done.clone());
        let work = OneAtATime::new(move |n: u32| {
            let now = r.fetch_add(1, Ordering::SeqCst) + 1;
            m.fetch_max(now, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(200));
            d.lock().unwrap().push(n);
            r.fetch_sub(1, Ordering::SeqCst);
        });
        work.ask(0, 1);
        // The others are asked for once 1 is being decoded (a loaded
        // machine may take a while to start it).
        for _ in 0..250 {
            if running.load(Ordering::SeqCst) == 1 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert_eq!(running.load(Ordering::SeqCst), 1, "1 is being decoded");
        for n in 2..=5 {
            work.ask(0, n);
        }
        for _ in 0..100 {
            if done.lock().unwrap().len() == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert_eq!(*done.lock().unwrap(), [1, 5], "the ones asked for while 1 was decoded give way to the last");
        assert_eq!(most.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn the_images_of_two_inspectors_are_both_decoded() {
        use super::OneAtATime;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (started_tx, started_rx) = channel();
        let (go_tx, go_rx) = channel::<()>();
        let (done_tx, done_rx) = channel();
        let work = OneAtATime::new(move |(from, n): (u64, u32)| {
            if n == 0 {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            }
            done_tx.send((from, n)).unwrap();
        });
        work.ask(1, (1, 0));
        started_rx.recv_timeout(Duration::from_secs(10)).expect("the first image is being decoded");
        // While it is, the two inspectors ask for theirs, and the second
        // asks again.
        work.ask(2, (2, 1));
        work.ask(3, (3, 2));
        work.ask(3, (3, 3));
        go_tx.send(()).unwrap();
        let done: Vec<(u64, u32)> = (0..3).map(|_| done_rx.recv_timeout(Duration::from_secs(10)).expect("decoded")).collect();
        assert_eq!(done, [(1, 0), (2, 1), (3, 3)], "neither takes the place of the other; each one's last is decoded");
    }

    #[test]
    fn the_images_after_one_that_panics_are_still_decoded() {
        use super::OneAtATime;
        use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
        use std::time::Duration;
        let work = OneAtATime::new(|(n, tx): (u32, Sender<u32>)| {
            if n == 0 {
                panic!("a decoder falling over a broken image");
            }
            tx.send(n).unwrap();
        });
        let (tx, rx) = channel();
        work.ask(1, (0, tx));
        assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Err(RecvTimeoutError::Disconnected), "its asker is told it is not decoded");
        for n in 1..=2 {
            let (tx, rx) = channel();
            work.ask(n as u64, (n, tx));
            assert_eq!(rx.recv_timeout(Duration::from_secs(10)), Ok(n), "the next ones are decoded");
        }
    }

    #[test]
    fn a_reading_that_panics_is_not_left_loading() {
        use super::{read_result, Content};
        use std::sync::mpsc::channel;
        let (tx, rx) = channel::<Content>();
        assert!(read_result(&rx).is_none(), "being read");
        let reading = std::thread::spawn(move || {
            let _tx = tx;
            panic!("a reading falling over a file");
        });
        assert!(reading.join().is_err());
        assert!(matches!(read_result(&rx), Some(Content::Binary)), "shown as not shown, not loading");
        let (tx, rx) = channel();
        tx.send(Content::Empty).unwrap();
        assert!(matches!(read_result(&rx), Some(Content::Empty)), "what was read is shown");
    }

    #[test]
    fn an_image_no_longer_waited_for_is_not_decoded() {
        use super::OneAtATime;
        use std::sync::mpsc::channel;
        use std::time::Duration;
        let (started_tx, started_rx) = channel();
        let (go_tx, go_rx) = channel::<()>();
        let (done_tx, done_rx) = channel();
        let work = OneAtATime::new(move |(from, n): (u64, u32)| {
            if n == 0 {
                started_tx.send(()).unwrap();
                go_rx.recv().unwrap();
            }
            done_tx.send((from, n)).unwrap();
        });
        work.ask(1, (1, 0));
        started_rx.recv_timeout(Duration::from_secs(10)).expect("the first image is being decoded");
        work.ask(2, (2, 1));
        work.ask(3, (3, 2));
        work.ask(4, (4, 3));
        // The second inspector goes on to a text file, or is closed.
        work.forget(2);
        go_tx.send(()).unwrap();
        let done: Vec<(u64, u32)> = (0..3).map(|_| done_rx.recv_timeout(Duration::from_secs(10)).expect("decoded")).collect();
        assert_eq!(done, [(1, 0), (3, 2), (4, 3)], "the second one's is not decoded; the others' are, in turn");
    }
}
