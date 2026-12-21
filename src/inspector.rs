//! Inspector: a per-panel side view previewing the item under the cursor.

use crate::fsutil::{self, Entry};
use crate::i18n::{tr, trf};
use crate::theme::{glyph, mono_font, Palette};
use crate::widgets::{self, icon_button, paint_glyph};
use egui::{Align2, Color32, ColorImage, FontId, Pos2, Rect, Sense, Stroke, TextureHandle, TextureOptions, Ui, Vec2};
use crate::background::{Lanes, OneAtATime};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender, TryRecvError};
use std::sync::{Arc, OnceLock};

mod folder;
mod markdown;
mod picture;
mod playing;
mod table;
mod text;

const IMAGE_LIMIT: u64 = 96 * 1024 * 1024;

/// The most pixels an image is shown with (64 MB): a larger photo is scaled
/// down, or it would be kept (and drawn) with hundreds of megabytes.
const PREVIEW_PIXELS: f64 = 4096.0 * 4096.0;

/// The most points the thumbnail of a file not shown as text or an image
/// is drawn in (four fifths of 256).
const THUMB_PT: f32 = 204.8;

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
        /// The heights of the lines wrapped, once laid out.
        wrapped: std::sync::Mutex<text::Wrapped>,
    },
    Image,
    Folder(Vec<Entry>),
    /// Not shown (the thumbnail Windows makes of it, if any), and why if it
    /// is said (a video not drawn).
    Binary(Option<String>),
    Error(String),
    /// A picture not drawn (too large or complex, see `render`), and why.
    NotDrawn(String),
    /// Being read off the UI thread (a slow drive would stall it), since.
    Loading(std::time::Instant),
}

/// How long reading may take before "Loading..." is shown.
const LOADING_SHOWN_AFTER: std::time::Duration = std::time::Duration::from_millis(150);

/// How often the file or folder shown is asked whether it changed (a file
/// written in place does not change its folder, so the listing does not
/// see it).
const CHECK_EVERY: std::time::Duration = std::time::Duration::from_millis(1000);

/// The size and the time of change of a file or folder: when either is not
/// what it was, it is read again.
type Stamp = (u64, std::time::SystemTime);

/// The stamp of an item the listing has; none for those that are not files
/// or folders (drives, computers, shares), which are not asked again.
fn stamp_of(e: &Entry) -> Option<Stamp> {
    e.modified.map(|m| (if e.is_dir { 0 } else { e.size }, m))
}

/// The stamp of `path` as it is now; none if it cannot be had.
fn stamp_now(path: &std::path::Path) -> Option<Stamp> {
    let m = std::fs::metadata(fsutil::exact(path)).ok()?;
    Some((if m.is_dir() { 0 } else { m.len() }, m.modified().ok()?))
}

/// What `read_content` sent, once it has; not shown if the reading stopped
/// (it panicked) without sending.
fn read_result(rx: &Receiver<Content>) -> Option<Content> {
    match rx.try_recv() {
        Ok(content) => Some(content),
        Err(TryRecvError::Disconnected) => Some(Content::Binary(None)),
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
            wrapped: Default::default(),
        },
        Ok(None) => Content::Binary(None),
        Err(err) => Content::Error(err.to_string()),
    }
}

pub enum Event {
    None,
    Close,
    ToggleLayout,
    /// Open the menu of how the image is shown (its channels, filter and
    /// outline) above the button at this point.
    ImageMenu(Pos2),
    /// Open the menu of the Markdown themes above the button at this point.
    ThemeMenu(Pos2),
    /// A link of a Markdown file to a file or folder (`dir`): show it in the
    /// listing.
    Reveal { target: PathBuf, dir: bool },
}

/// How the inspector draws a Markdown file: its theme, the theme's id and
/// whether the serif fonts are loaded.
pub struct MarkdownLook<'a> {
    pub theme: crate::markdown::Theme,
    pub id: &'a str,
    pub serif: bool,
}

/// The widths of a table's columns and the heights of its rows (the header
/// first), for the font size, the pixels per point (glyphs are sized to the
/// pixel) and the language (whose fonts take the CJK text:
/// `theme::install_fonts`).
struct TableLayout {
    key: (f32, f32, String),
    widths: Vec<f32>,
    heights: Vec<f32>,
}

/// What the kinds of content are drawn with in a frame, and what they give
/// back: the status shown in the footer, the zoom, the event.
struct View<'a> {
    p: &'a Palette,
    body: Rect,
    entry: Option<&'a Entry>,
    font_px: f32,
    mono: FontId,
    step: f32,
    delta: Vec2,
    navs: Vec<(Nav, bool, bool)>,
    sel_fill: Color32,
    pressed: bool,
    down: bool,
    pointer: Option<Pos2>,
    shift: bool,
    now: f64,
    focused: bool,
    icons: &'a mut crate::icons::IconCache,
    md: &'a MarkdownLook<'a>,
    status: Vec<String>,
    zoom_label: Option<String>,
    ev: Event,
}

/// Scrolls by what the keys and a drag past the view asked for.
fn scroll_with(ui: &Ui, delta: Vec2) {
    if delta != Vec2::ZERO {
        ui.scroll_with_delta(delta);
    }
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
        self.forget_compose();
        self.forget_content();
        self.forget_stamp();
        markdown::forget_followed(self.id);
    }
}

/// What decoding an image gave: the image, a file that is not one (or is
/// broken), or a file that could not be opened (another has it, letting no
/// one read it), and why.
enum Decode {
    /// The image, and it as drawn with the channels chosen when it was asked
    /// for.
    Image(Arc<Decoded>, ([bool; 4], Arc<ColorImage>)),
    Broken,
    Unreadable(String),
    /// A picture whose worker ended or gave up (see `render`), and why;
    /// and the memory it was given, when that was not enough (#623).
    NotDrawn(String, Option<usize>),
    /// A video not drawn (see `video`), shown as the thumbnail Windows
    /// makes of it (as a file not shown): why, and the memory it was
    /// given, when that was not enough.
    Shell(String, Option<usize>),
}

/// A decoded image: as drawn with every channel it has, and which channels
/// its file has.
struct Decoded {
    size: [usize; 2],
    /// The image's own size (`size` is smaller when it was scaled down to
    /// fit in a texture, or to `PREVIEW_PIXELS`).
    full: [usize; 2],
    /// The pixels as drawn with every channel (opaque, those of the image).
    all: Arc<ColorImage>,
    /// The pixels unmultiplied, kept for an image with alpha only (`all` has
    /// them multiplied by it).
    rgba: Option<Vec<u8>>,
    color: bool,
    alpha: bool,
    /// Of a picture drawn for the zoom it is shown at (an SVG, a PDF): which
    /// part, at what scale (drawn again as they change).
    part: Option<Part>,
    /// What the footer says of it, after its size: a PDF's pages, that a
    /// thumbnail is shown in its place, and why.
    notes: Vec<String>,
    /// Shown in place of a picture not drawn with the memory it was given
    /// (a thumbnail, #623): that memory.
    short_of: Option<usize>,
    /// A PDF's page drawn: how many pages it has (#618).
    pages: Option<u32>,
}

/// Of the SVG an inspector shows (see `Inspector::svg_shown`).
#[cfg(test)]
#[derive(Debug)]
pub struct SvgShown {
    pub seen: [f32; 4],
    pub scale: f32,
    pub shows: [f32; 4],
    pub asked: f32,
    pub size: [usize; 2],
}

/// The part of a picture (an SVG) an image is of (see `render::Drawn`).
#[derive(Clone)]
struct Part {
    /// The picture, drawn again from it.
    doc: Arc<crate::render::Doc>,
    /// Its own size, in its units.
    full: [f32; 2],
    /// The scale asked for (drawn at a smaller one past `render::PIXEL_CAP`).
    asked: f32,
    /// The part asked for (none: the whole picture), and the part the
    /// pixels show (x, y, width, height, in its units).
    of: Option<[f32; 4]>,
    shows: [f32; 4],
    /// How it was asked to be drawn (not asked again).
    view: crate::render::View,
    /// What FileR read of it (a PSD's).
    look: Option<Arc<Look>>,
    /// How long it plays, in seconds (a video's; 0 if it is not told).
    duration: f64,
}

impl Decoded {
    /// The channels drawn when all are chosen.
    fn every_channel(&self) -> [bool; 4] {
        shown_channels([true; 4], self.color, self.alpha)
    }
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
    /// The image being read and decoded, what tells those doing it that it
    /// is still wanted, and the number of the asking.
    image_rx: Option<(Receiver<Decode>, Arc<()>, u64)>,
    content_rx: Option<Receiver<Content>>,
    /// The size and time of change of what is shown, as last known: from
    /// the listing, or asked off the UI thread now and then.
    stamp: Option<Stamp>,
    /// The size and time of change the listing last gave for it.
    listed: Option<Stamp>,
    /// The size and time of change being asked for, off the UI thread
    /// every `CHECK_EVERY` until they change (`stamp_later`), and what
    /// tells those asking that it is still wanted.
    stamp_rx: Option<(Receiver<StampTold>, Arc<()>)>,
    /// Read again when drawn next (F5).
    read_again: bool,
    /// Changed while being read: read again once that reading is done (not
    /// in its place, or a file read more slowly than it changes would never
    /// be shown again).
    pending: bool,
    /// The reading under way is of what is shown: it stays shown until then.
    reloading: bool,
    /// F5 asked for it to be read again: if that reading fails, why is
    /// shown (in place of what was).
    f5: bool,
    /// The reading under way is the one F5 asked for.
    shows_why: bool,
    /// The times over it could not be read (another had it, letting no one
    /// read it), and why the last time: what was shown stays, and it is read
    /// again at `retry_at`, a while longer each time.
    failures: u32,
    failure: Option<String>,
    retry_at: Option<std::time::Instant>,
    /// How many times what is shown was read (or decoded).
    #[cfg(test)]
    reads: usize,
    source: Option<Arc<Decoded>>,
    /// The image as drawn with these channels (made off the UI thread).
    drawn: Option<([bool; 4], Arc<ColorImage>)>,
    /// It being drawn with these channels, off the UI thread.
    compose_rx: Option<([bool; 4], Receiver<Arc<ColorImage>>)>,
    /// R, G, B and A as chosen (see `shown_channels` for those drawn).
    channels: [bool; 4],
    /// Images drawn with the nearest filter instead of bilinear (not
    /// pictures drawn for their zoom, see `shows_drawn`).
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
    /// An SVG file shown as its text instead of the picture (as
    /// `markdown_source`, kept from one file to the next).
    pub svg_source: bool,
    /// The body last drawn: an SVG is drawn to fit it at first.
    last_body: Option<Rect>,
    /// The SVG shown being drawn again (for the zoom, or the part shown),
    /// what tells the painter it is still wanted, the number of the asking,
    /// and how it is drawn.
    redraw_rx: Option<(Receiver<Decode>, Arc<()>, u64, crate::render::View)>,
    /// How it is to be drawn again, and since when that stays so: asked
    /// once it stayed so a while, not at each step of a zoom or a scroll.
    redraw_want: Option<(crate::render::View, std::time::Instant)>,
    /// The scale it could not be drawn at again, and why (not asked again);
    /// and the memory that was not enough, if it was short of it.
    redraw_failed: Option<(f32, String, Option<usize>)>,
    /// The memory a picture drawn may take (the options' Preview Memory,
    /// `set_preview_memory`).
    memory: usize,
    /// The memory the picture shown was not drawn with, short of it: it is
    /// read again once there is more (#623).
    short_of: Option<usize>,
    /// The memory the picture being read (`image_rx`) was asked to be drawn
    /// with; none for an image not drawn (`usize::MAX`).
    asked_memory: usize,
    /// The memory the picture being drawn again (`redraw_rx`) was asked to
    /// be drawn with.
    redraw_memory: usize,
    /// The video shown, played (#641).
    playing: Option<playing::Playing>,
    /// The page shown of the PDF shown (from 0), how many it has once one
    /// was drawn, and whether another was asked for (`turn_page`; #618).
    page: u32,
    pages: Option<u32>,
    page_asked: bool,
    /// How many times an SVG shown was asked to be drawn again.
    #[cfg(test)]
    redraws: usize,
    /// Where the image shown was last drawn, at what zoom, and in what view
    /// (the scroll area's inner rect): a zoom with the wheel keeps the point
    /// under the pointer where it was (#624).
    image_at: Option<(Rect, f32, Rect)>,
    /// What was seen of the SVG shown (x, y, width, height, in its units),
    /// and at what scale, the last time it was drawn.
    #[cfg(test)]
    svg_seen: Option<([f32; 4], f32)>,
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
            stamp: None,
            listed: None,
            stamp_rx: None,
            read_again: false,
            pending: false,
            reloading: false,
            f5: false,
            shows_why: false,
            failures: 0,
            failure: None,
            retry_at: None,
            #[cfg(test)]
            reads: 0,
            source: None,
            drawn: None,
            compose_rx: None,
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
            svg_source: false,
            last_body: None,
            redraw_rx: None,
            redraw_want: None,
            redraw_failed: None,
            memory: crate::render::MEMORY,
            short_of: None,
            asked_memory: usize::MAX,
            redraw_memory: usize::MAX,
            playing: None,
            page: 0,
            pages: None,
            page_asked: false,
            #[cfg(test)]
            redraws: 0,
            #[cfg(test)]
            svg_seen: None,
            image_at: None,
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

    /// The memory a picture drawn may take (`set_preview_memory`).
    #[cfg(test)]
    pub fn preview_memory(&self) -> usize {
        self.memory
    }

    /// The widths of the table's columns, as last measured.
    #[cfg(test)]
    pub fn table_widths(&self) -> Option<Vec<f32>> {
        self.table_layout.as_ref().map(|l| l.widths.clone())
    }

    /// The active cell: its row (the header being 0) and its column.
    /// Still reading what it shows (off the UI thread).
    #[cfg(test)]
    pub fn is_loading(&self) -> bool {
        self.content_rx.is_some() || self.image_rx.is_some()
    }

    /// How many times what is shown was read (or decoded).
    #[cfg(test)]
    pub fn reads(&self) -> usize {
        self.reads
    }

    /// The size of the image shown.
    #[cfg(test)]
    pub fn image_size(&self) -> [usize; 2] {
        self.image_size
    }

    /// Read again, what is shown could not be, some times over: the footer
    /// says so.
    #[cfg(test)]
    pub fn cannot_read_again(&self) -> bool {
        self.cannot_read_again_why().is_some()
    }

    /// Why what is shown could not be read again, when it could not be some
    /// times over and is still shown (not the error in its place).
    fn cannot_read_again_why(&self) -> Option<&str> {
        self.failure.as_deref().filter(|_| self.failures >= 2 && !matches!(self.content, Content::Error(_)))
    }

    /// What is shown was read (or decoded): it is no longer read again for
    /// having failed.
    fn read_well(&mut self) {
        self.shows_why = false;
        self.failures = 0;
        self.failure = None;
        self.retry_at = None;
    }

    /// What is shown could not be read (or opened, for an image): read
    /// again, what was shown stays, unless F5 asked for it; else why is
    /// shown. It is read again in a while, longer each time it fails.
    fn read_failed(&mut self, why: String) {
        let kept = std::mem::take(&mut self.reloading) && !self.shows_why;
        self.shows_why = false;
        self.failures += 1;
        self.retry_at = Some(std::time::Instant::now() + CHECK_EVERY * 2u32.pow((self.failures - 1).min(4)));
        if !kept {
            self.let_go_of_image();
            self.let_go_of_places();
            self.content = Content::Error(why.clone());
        }
        self.failure = Some(why);
    }

    /// What is shown, in short: the text's lines, the folder's items, or
    /// the kind.
    #[cfg(test)]
    pub fn shown(&self) -> String {
        match &self.content {
            Content::Text { lines, .. } => lines.join("\n"),
            Content::Folder(list) => list.iter().map(|e| e.name.as_str()).collect::<Vec<_>>().join("\n"),
            Content::Image if self.source.is_some() => "(image)".into(),
            Content::Image | Content::Loading(_) => "(loading)".into(),
            Content::Binary(None) => "(binary)".into(),
            Content::Binary(Some(why)) => format!("(binary) {why}"),
            Content::Error(_) => "(error)".into(),
            Content::NotDrawn(why) => format!("(not drawn) {why}"),
            Content::Empty => "(none)".into(),
        }
    }

    /// The size of the image shown, in pixels (of an SVG, as drawn).
    #[cfg(test)]
    pub fn drawn_size(&self) -> Option<[usize; 2]> {
        self.source.as_ref().map(|s| s.size)
    }

    /// The pixel at (`x`, `y`) of the image shown, as drawn.
    #[cfg(test)]
    pub fn drawn_pixel(&self, x: usize, y: usize) -> Option<Color32> {
        let all = &self.source.as_ref()?.all;
        (x < all.size[0] && y < all.size[1]).then(|| all.pixels[y * all.size[0] + x])
    }

    /// How many times an SVG shown was asked to be drawn again.
    #[cfg(test)]
    pub fn redraws(&self) -> usize {
        self.redraws
    }

    /// The body last drawn.
    #[cfg(test)]
    pub fn body_rect(&self) -> Option<Rect> {
        self.last_body
    }

    /// Where the image shown was last drawn, at what zoom, and in what view.
    #[cfg(test)]
    pub fn image_at(&self) -> Option<(Rect, f32, Rect)> {
        self.image_at
    }

    /// Of the SVG shown: what was seen of it and at what scale, the last
    /// time it was drawn; the part its pixels show, the scale they were
    /// asked for, and how many they are.
    #[cfg(test)]
    pub fn svg_shown(&self) -> Option<SvgShown> {
        let src = self.source.as_ref()?;
        let part = src.part.as_ref()?;
        let (seen, scale) = self.svg_seen?;
        Some(SvgShown { seen, scale, shows: part.shows, asked: part.asked, size: src.size })
    }

    /// Whether the SVG shown is to be drawn again, or is being drawn.
    #[cfg(test)]
    pub fn redrawing(&self) -> bool {
        self.redraw_rx.is_some() || self.redraw_want.is_some()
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

    /// The texture of the image shown, once it is made.
    #[cfg(test)]
    pub fn texture(&self) -> Option<egui::TextureId> {
        self.image.as_ref().map(|t| t.id())
    }

    /// Whether the image shown is a picture drawn (an SVG's, a PDF's page),
    /// drawn again for the zoom it is shown at: its filter does not show.
    /// A PSD's is not drawn larger than its pixels: shown larger, it is
    /// scaled as an image is, with the filter chosen.
    pub fn shows_drawn(&self) -> bool {
        self.source.as_ref().and_then(|s| s.part.as_ref()).is_some_and(|p| p.doc.kind().most_scale().is_none())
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
        self.forget_stamp();
        self.path = None;
        self.content = Content::Empty;
    }

    /// Reads what is shown again when drawn next (F5), changed or not.
    pub fn refresh(&mut self) {
        self.read_again = self.path.is_some();
    }

    /// The page shown of the PDF shown (from 0) and how many it has, when
    /// it has more than one (#618).
    pub fn page_nav(&self) -> Option<(u32, u32)> {
        self.pages.filter(|&n| n > 1).map(|n| (self.page, n))
    }

    /// Shows the page `by` pages after the one shown (before it, if
    /// negative), as far as there are pages.
    pub fn turn_page(&mut self, by: i32) {
        let Some((page, count)) = self.page_nav() else { return };
        let to = (i64::from(page) + i64::from(by)).clamp(0, i64::from(count) - 1) as u32;
        if to != page {
            self.page = to;
            self.page_asked = true;
        }
    }

    /// Shows the page asked for (`turn_page`): what was shown is let go of
    /// at once, said to be loading until the page is drawn, at the zoom it
    /// was shown at.
    fn show_page(&mut self, ctx: &egui::Context, e: &Entry) {
        self.forget_image();
        self.let_go_of_image();
        self.short_of = None;
        self.content = Content::Image;
        self.decode_later(ctx, e);
    }

    /// Pictures are drawn with `mb` MiB at most (the options' Preview
    /// Memory, taken between `settings::PREVIEW_MB_MIN` and `_MAX`; #623),
    /// told at each frame. The one shown, not drawn with less, is read
    /// again; drawn again at its zoom, if it was that drawing that was short
    /// of it. One being read, or drawn again, with less is asked again with
    /// this (not waited on to fail first: the memory may be raised a step
    /// at a time).
    pub fn set_preview_memory(&mut self, mb: u32) {
        let memory = (mb.clamp(crate::settings::PREVIEW_MB_MIN, crate::settings::PREVIEW_MB_MAX) as usize) << 20;
        self.memory = memory;
        if self.short_of.is_some_and(|m| m < memory) {
            self.short_of = None;
            self.refresh();
        }
        if self.image_rx.is_some() && self.asked_memory < memory {
            self.forget_image();
            self.refresh();
        }
        if self.redraw_failed.as_ref().is_some_and(|(_, _, m)| m.is_some_and(|m| m < memory)) {
            self.redraw_failed = None;
        }
        if self.redraw_rx.is_some() && self.redraw_memory < memory {
            self.forget_redraw_asked();
        }
    }

    fn unload(&mut self) {
        markdown::forget_followed(self.id);
        self.forget_image();
        self.forget_content();
        self.let_go_of_image();
        self.filter.clear();
        self.fit = true;
        self.navs.clear();
        self.let_go_of_places();
    }

    /// Lets go of the places in what is shown (the choice, the caret, the
    /// table's sizes): read again, it may no longer have them.
    fn let_go_of_places(&mut self) {
        self.table_layout = None;
        self.text_sel = None;
        self.cell_sel = None;
        self.cell_text = None;
        self.drag = None;
        self.want_x = None;
        self.first_drawn = 0;
    }

    /// No longer waits for the stamp asked for.
    fn forget_stamp(&mut self) {
        if self.stamp_rx.take().is_some() {
            stampers().forget(self.id);
        }
    }

    /// Lets go of the image shown, and of it as drawn.
    fn let_go_of_image(&mut self) {
        self.forget_compose();
        self.forget_redraw();
        self.image = None;
        self.image_at = None;
        self.source = None;
        self.drawn = None;
        self.uploaded = None;
        self.playing = None;
    }

    /// No longer waits for the image asked for: still waiting to be read or
    /// decoded, it is not, and the other inspectors' come sooner.
    fn forget_image(&mut self) {
        if let Some((_, _, serial)) = self.image_rx.take() {
            image_readers().forget(self.id);
            decoder().forget(serial);
            // The painters are not made for it (they are, the first time
            // an SVG or a PDF is shown).
            if let Some(painters) = PAINTERS.get() {
                painters.forget(serial);
            }
        }
    }

    /// No longer waits for the SVG shown to be drawn again: it is not, or
    /// its worker is ended (see `painter`).
    fn forget_redraw_asked(&mut self) {
        if let Some((_, _, serial, _)) = self.redraw_rx.take() {
            if let Some(painters) = PAINTERS.get() {
                painters.forget(serial);
            }
        }
    }

    /// Lets go of drawing the SVG shown again: it is shown no more, or read
    /// again.
    fn forget_redraw(&mut self) {
        self.forget_redraw_asked();
        self.redraw_want = None;
        self.redraw_failed = None;
    }

    /// No longer waits for the image to be drawn with other channels.
    fn forget_compose(&mut self) {
        if self.compose_rx.take().is_some() {
            composer().forget(self.id);
        }
    }

    /// No longer waits for the folder or file asked for: still waiting to be
    /// read, it is not.
    fn forget_content(&mut self) {
        if self.content_rx.take().is_some() {
            readers().forget(self.id);
        }
    }

    fn load(&mut self, ctx: &egui::Context, e: Option<&Entry>) {
        self.unload();
        self.reloading = false;
        self.f5 = false;
        #[cfg(test)]
        {
            self.reads += e.is_some() as usize;
        }
        self.content = match e {
            None => Content::Empty,
            Some(e) if self.shown_as_image(e) => {
                self.decode_later(ctx, e);
                Content::Image
            }
            Some(e) => self.read_later(ctx, e),
        };
    }

    /// Shown as an image (decoded, or drawn for an SVG), not read as a
    /// file: by its size as last known (the listing's may be older, the
    /// file written in place).
    fn shown_as_image(&self, e: &Entry) -> bool {
        let size = self.stamp.map_or(e.size, |(size, _)| size);
        // Of any size: read as it is drawn, not into memory.
        if fsutil::is_document(e) || fsutil::is_psd(e) || fsutil::is_video(e) {
            return true;
        }
        if fsutil::is_svg(e) {
            // An SVGZ has no text to show.
            return size <= crate::svg::FILE_LIMIT && (e.ext == "svgz" || !self.svg_source);
        }
        !e.is_dir && fsutil::is_image(e) && size <= IMAGE_LIMIT
    }

    /// An SVG file that may be shown as its picture or its text.
    fn has_svg_text(&self, e: &Entry) -> bool {
        fsutil::is_svg(e) && e.ext == "svg" && self.stamp.map_or(e.size, |(size, _)| size) <= crate::svg::FILE_LIMIT
    }

    /// Reads `e` again, changed since it was shown: what was shown stays
    /// until then, and so do the zoom, the filter and the scrolling.
    fn reload(&mut self, ctx: &egui::Context, e: &Entry) {
        let was_image = self.image_rx.is_some() || self.source.is_some();
        let image = self.shown_as_image(e);
        // Why it could not be read, or that it is not shown, stays until
        // it is read (and then is no longer read for nothing).
        let nothing_kept = matches!(self.content, Content::Error(_) | Content::Binary(_) | Content::NotDrawn(_));
        if image != was_image && !nothing_kept {
            self.load(ctx, Some(e));
            return;
        }
        #[cfg(test)]
        {
            self.reads += 1;
        }
        self.reloading = true;
        self.shows_why = std::mem::take(&mut self.f5);
        if image {
            self.forget_image();
            self.decode_later(ctx, e);
        } else {
            self.forget_content();
            let loading = self.read_later(ctx, e);
            if matches!(self.content, Content::Empty) {
                self.content = loading;
            }
        }
    }

    /// Reads and decodes an image off the UI thread (an SVG, a PDF is drawn
    /// for the pixels it is shown with).
    fn decode_later(&mut self, ctx: &egui::Context, e: &Entry) {
        // Larger than a texture can be, an image would stop the app when
        // uploaded: it is shown scaled down.
        let max_side = ctx.input(|i| i.max_texture_side).max(1) as u32;
        let shown = if fsutil::is_document(e) {
            Shown::Document(self.svg_view(ctx))
        } else if fsutil::is_psd(e) {
            let mut view = self.svg_view(ctx);
            view.scale = crate::render::Kind::Psd.most_scale().map_or(view.scale, |most| view.scale.min(most));
            Shown::Psd(view)
        } else if fsutil::is_video(e) {
            let mut view = self.svg_view(ctx);
            view.scale = crate::render::Kind::Video.most_scale().map_or(view.scale, |most| view.scale.min(most));
            Shown::Video(view)
        } else if fsutil::is_svg(e) {
            Shown::Svg(self.svg_view(ctx))
        } else {
            Shown::Image
        };
        self.asked_memory = if matches!(shown, Shown::Image) { usize::MAX } else { self.memory };
        self.image_rx = Some(ask_to_decode(self.id, e.path.clone(), max_side, shown, self.channels, self.memory, self.page, ctx.clone()));
    }

    /// How an SVG (a PDF) is drawn when read: at first fitted into the body
    /// (as images are shown), no larger than its own size; read again, at
    /// the zoom it is shown at.
    fn svg_view(&self, ctx: &egui::Context) -> crate::render::View {
        let ppp = ctx.pixels_per_point();
        let cap = self.svg_cap(ctx);
        match self.source.as_ref().and_then(|s| s.part.as_ref()) {
            Some(p) if !self.fit => crate::render::View { scale: self.zoom * ppp, fit: None, part: p.of, cap },
            _ => crate::render::View { scale: ppp, fit: self.last_body.map(|b| [b.width() * ppp, b.height() * ppp]), part: None, cap },
        }
    }

    /// The most pixels an SVG is drawn with at once for this inspector:
    /// those of its body, twice over (see `render::cap_for`).
    fn svg_cap(&self, ctx: &egui::Context) -> u64 {
        let ppp = ctx.pixels_per_point();
        self.last_body.map_or(crate::render::PIXEL_CAP, |b| crate::render::cap_for([b.width() * ppp, b.height() * ppp]))
    }

    /// Draws the image with the channels shown, off the UI thread (only
    /// when they are not all of them), and makes the texture of it.
    fn upload(&mut self, ctx: &egui::Context) {
        let Some(src) = self.source.clone() else { return };
        let want = shown_channels(self.channels, src.color, src.alpha);
        if let Some((on, rx)) = &self.compose_rx {
            match rx.try_recv() {
                // Drawn with channels no longer chosen, it is not shown.
                Ok(img) => {
                    if *on == want {
                        self.drawn = Some((*on, img));
                    }
                    self.compose_rx = None;
                }
                Err(TryRecvError::Disconnected) => self.compose_rx = None,
                Err(TryRecvError::Empty) => {}
            }
        }
        if self.drawn.as_ref().map(|d| d.0) == Some(want) {
            self.forget_compose();
        } else if self.compose_rx.as_ref().map(|c| c.0) != Some(want) {
            if want == src.every_channel() {
                self.forget_compose();
                self.drawn = Some((want, src.all.clone()));
            } else {
                let (tx, rx) = channel();
                composer().ask(self.id, ComposeJob { src, on: want, tx, ctx: ctx.clone() });
                self.compose_rx = Some((want, rx));
            }
        }
        // A picture drawn for its zoom (an SVG's, a PDF's page) is shown
        // with the bilinear filter: the one chosen for images does not show
        // on it (its menu has none), and is kept for them.
        let nearest = self.nearest && !self.shows_drawn();
        // What is drawn stays until it is drawn with the channels chosen.
        let Some((on, img)) = &self.drawn else { return };
        if self.uploaded != Some((*on, nearest)) {
            let options = if nearest { TextureOptions::NEAREST } else { TextureOptions::LINEAR };
            match &mut self.image {
                Some(tex) => tex.set(img.clone(), options),
                None => self.image = Some(ctx.load_texture("inspector", img.clone(), options)),
            }
            self.uploaded = Some((*on, nearest));
        }
    }

    /// Reads what is shown again when it changed: the listing gave it
    /// another stamp, it was asked for and found changed (off the UI thread,
    /// as a drive may not answer, and drawn or not: `stamp_later`), or F5
    /// was pressed. While it is being read, once that is done.
    fn reload_if_changed(&mut self, ctx: &egui::Context, e: &Entry) {
        let f5 = std::mem::take(&mut self.read_again);
        self.f5 |= f5;
        let mut again = f5;
        if let Some(at) = self.retry_at {
            let now = std::time::Instant::now();
            if now >= at {
                self.retry_at = None;
                again = true;
            } else {
                ctx.request_repaint_after(crate::repaint::once_due(at - now));
            }
        }
        let listed = stamp_of(e);
        if listed != self.listed {
            self.listed = listed;
            if listed.is_some() && listed != self.stamp {
                self.stamp = listed;
                again = true;
                // Asked again for another stamp than this one.
                self.forget_stamp();
            }
        }
        if let Some((rx, _)) = &self.stamp_rx {
            match rx.try_recv() {
                Ok((path, now)) => {
                    self.stamp_rx = None;
                    if Some(&path) == self.path.as_ref() {
                        if let Some(now) = now.filter(|&n| Some(n) != self.stamp) {
                            again |= self.stamp.is_some();
                            self.stamp = Some(now);
                        }
                    }
                }
                Err(TryRecvError::Empty) => {}
                Err(TryRecvError::Disconnected) => self.stamp_rx = None,
            }
        }
        if self.stamp_rx.is_none() && listed.is_some() {
            let (tx, rx) = channel();
            let wanted = Arc::new(());
            stamp_later(StampJob { path: e.path.clone(), known: self.stamp, from: self.id, tx, ctx: ctx.clone(), wanted: Arc::downgrade(&wanted) });
            self.stamp_rx = Some((rx, wanted));
        }
        self.pending |= again;
        if self.pending && self.content_rx.is_none() && self.image_rx.is_none() {
            self.pending = false;
            self.reload(ctx, e);
        }
    }

    /// Takes what was read again in place of what was shown, keeping the
    /// text or the cells chosen where it still has them.
    fn take_reloaded(&mut self, content: Content) {
        let keep = match &content {
            Content::Text { lines, table, .. } => {
                let chars = |line: usize| lines.get(line).map(|l| l.chars().count());
                let in_text = |t: TextPos| chars(t.line).is_some_and(|n| t.ch <= n);
                if !self.text_sel.is_some_and(|(a, b)| in_text(a) && in_text(b)) {
                    self.text_sel = None;
                }
                let in_table = |(r, c): (usize, usize)| table.as_ref().is_some_and(|t| r < t.rows.len() && c < t.cols);
                if !self.cell_sel.is_some_and(|(a, b)| in_table(a) && in_table(b)) {
                    self.cell_sel = None;
                }
                let cell_chars = |r: usize, c: usize| table.as_ref().and_then(|t| t.rows.get(r)?.get(c)).map(|f| crate::csv::cell_text(f).chars().count());
                if !self.cell_text.is_some_and(|(r, c, a, b)| cell_chars(r, c).is_some_and(|n| a.max(b) <= n)) {
                    self.cell_text = None;
                }
                let count = table.as_ref().filter(|_| !self.table_source).map_or(lines.len(), |t| t.rows.len());
                if self.first_drawn >= count {
                    self.first_drawn = 0;
                }
                true
            }
            _ => false,
        };
        if !keep {
            self.let_go_of_places();
        }
        self.table_layout = None;
        self.want_x = None;
        self.content = content;
    }

    /// Reads a folder or a file off the UI thread; `Loading` until then.
    fn read_later(&mut self, ctx: &egui::Context, e: &Entry) -> Content {
        self.content_rx = Some(ask_to_read(self.id, ReadJob { path: e.path.clone(), is_dir: e.is_dir, ext: e.ext.clone(), ctx: ctx.clone() }));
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
        // Known before what is shown is read: an SVG is drawn to fit it.
        self.last_body = Some(body_in(ui, rect));
        let path = entry.map(|e| e.path.clone());
        let moved = path != self.path;
        if moved {
            self.path = path;
            self.short_of = None;
            self.page = 0;
            self.pages = None;
            self.page_asked = false;
            self.forget_stamp();
            self.stamp = entry.and_then(stamp_of);
            self.listed = self.stamp;
            self.read_again = false;
            self.pending = false;
            self.read_well();
            self.load(ui.ctx(), entry);
        }
        if let Some((rx, _, _)) = &self.image_rx {
            let got = match rx.try_recv() {
                Ok(img) => Some(img),
                // The decoding stopped on this image (it panicked): not shown.
                Err(TryRecvError::Disconnected) => Some(Decode::Broken),
                Err(TryRecvError::Empty) => None,
            };
            if let Some(img) = got {
                self.image_rx = None;
                if let Decode::Unreadable(why) = img {
                    self.read_failed(why);
                } else {
                    self.reloading = false;
                    self.read_well();
                    // Read again, an image is made anew (and may no longer be one).
                    self.uploaded = None;
                    match img {
                        Decode::Image(img, drawn) => {
                            self.forget_compose();
                            // Read again: drawn again from it.
                            self.forget_redraw();
                            self.image_size = img.full;
                            self.short_of = img.short_of;
                            if img.pages.is_some() {
                                self.pages = img.pages;
                            }
                            self.source = Some(img);
                            self.drawn = Some(drawn);
                            self.content = Content::Image;
                        }
                        Decode::NotDrawn(why, short_of) => {
                            self.let_go_of_image();
                            self.short_of = short_of;
                            self.content = Content::NotDrawn(why);
                        }
                        Decode::Shell(why, short_of) => {
                            self.let_go_of_image();
                            self.short_of = short_of;
                            self.content = Content::Binary(Some(why));
                        }
                        _ => {
                            self.let_go_of_image();
                            self.content = Content::Binary(None);
                        }
                    }
                }
            }
        }
        // What was read again waits for a drag choosing text or cells to end
        // (it would be cut short).
        if let Some(rx) = self.content_rx.as_ref().filter(|_| !(self.reloading && self.drag.is_some())) {
            if let Some(content) = read_result(rx) {
                self.content_rx = None;
                match content {
                    Content::Error(why) => self.read_failed(why),
                    content => {
                        self.read_well();
                        if std::mem::take(&mut self.reloading) {
                            self.take_reloaded(content);
                        } else {
                            self.content = content;
                        }
                    }
                }
            }
        }
        if std::mem::take(&mut self.page_asked) {
            if let Some(e) = entry.filter(|_| !moved) {
                self.show_page(ui.ctx(), e);
            }
        }
        if let Some(e) = entry.filter(|_| !moved) {
            self.reload_if_changed(ui.ctx(), e);
        }
        self.upload(ui.ctx());

        let mut ev = Event::None;
        ui.painter().rect_filled(rect, 0.0, p.bg);
        let header = Rect::from_min_size(rect.min, Vec2::new(rect.width(), 30.0));
        // The footer's filter and labels are in the main font (not the
        // inspector's): the footer and the filter grow as its line does (#544).
        let grow = crate::app::line_growth(ui.ctx(), egui::TextStyle::Body.resolve(ui.style()).size);
        let body = body_in(ui, rect);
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
        // Shown as its picture or its text, it is read again.
        let mut svg_toggled = false;
        if entry.is_some_and(|e| self.has_svg_text(e))
            && icon_button(&mut hui, p, glyph::EYE, 26.0, true, !self.svg_source, round)
                .on_hover_text(tr("inspector.svg_picture"))
                .clicked()
        {
            self.svg_source = !self.svg_source;
            svg_toggled = true;
        }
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
        if svg_toggled {
            self.load(ui.ctx(), entry);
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
        let sel_fill = p.accent.gamma_multiply(0.4);
        let (pressed, down, pointer, shift, now) = ui.input(|i| (i.pointer.primary_pressed(), i.pointer.primary_down(), i.pointer.interact_pos(), i.modifiers.shift, i.time));
        if !down && !pressed {
            self.drag = None;
        }
        let mut f = View { p, body, entry, font_px, mono, step, delta, navs, sel_fill, pressed, down, pointer, shift, now, focused, icons, md, status: Vec::new(), zoom_label: None, ev };
        let mut bui = ui.new_child(egui::UiBuilder::new().max_rect(body).layout(egui::Layout::top_down(egui::Align::Min)));
        bui.set_clip_rect(body);
        // Taken out while drawn (the kinds borrow it and change `self`):
        // until put back, `self.content` is `Empty`, so `shows_table`,
        // `shows_markdown`, `select_all`, `selected_text` and the like must
        // not be called from the kinds' functions.
        if !preview {
            markdown::forget_followed(self.id);
        }
        let content = std::mem::replace(&mut self.content, Content::Empty);
        match &content {
            Content::Empty => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("inspector.none"), FontId::proportional(12.0), p.text_dim);
            }
            Content::Error(err) => {
                bui.painter().text(body.center(), Align2::CENTER_CENTER, err, FontId::proportional(12.0), p.danger);
            }
            Content::NotDrawn(why) => {
                let wrap = egui::text::LayoutJob::simple(why.clone(), FontId::proportional(12.0), p.text_dim, (body.width() - 24.0).max(40.0));
                let galley = bui.painter().layout_job(wrap);
                let at = body.center() - galley.size() / 2.0;
                bui.painter().galley(at, galley, p.text_dim);
                if let Some(e) = entry {
                    f.status.push(fsutil::type_label(e));
                    f.status.push(fsutil::format_size(e.size));
                }
            }
            Content::Loading(since) => {
                // Said only when it takes a while (no flicker otherwise).
                if since.elapsed() >= LOADING_SHOWN_AFTER {
                    bui.painter().text(body.center(), Align2::CENTER_CENTER, tr("palette.loading"), FontId::proportional(12.0), p.text_dim);
                } else {
                    bui.ctx().request_repaint_after(crate::repaint::once_due(LOADING_SHOWN_AFTER.saturating_sub(since.elapsed())));
                }
            }
            Content::Binary(why) => {
                if let Some(e) = entry {
                    let thumb = f.icons.entry_thumb(e, thumb_px(bui.ctx().pixels_per_point()));
                    if let Some(t) = thumb {
                        let side = (body.width().min(body.height()) * 0.8).min(THUMB_PT);
                        let size = bui.ctx().tex_manager().read().meta(t).map_or([1, 1], |m| m.size);
                        bui.painter().image(t, thumb_rect(body.center(), side, size), Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)), Color32::WHITE);
                    }
                    f.status.push(fsutil::type_label(e));
                    f.status.push(fsutil::format_size(e.size));
                    // Why it is not drawn: of the thumbnail shown in its
                    // place, if there is one.
                    if let Some(why) = why {
                        f.status.push(match thumb {
                            Some(_) => trf("inspector.thumbnail_for", &[("why", why)]),
                            None => why.clone(),
                        });
                    }
                }
            }
            Content::Folder(list) => self.folder_body(&mut bui, &mut f, list),
            Content::Text { lines, encoding, truncated, markdown: Some(doc), .. } if preview => self.markdown_body(&mut bui, &mut f, lines, encoding, truncated, doc),
            Content::Text { encoding, truncated, table: Some(table), .. } if as_table => self.table_body(&mut bui, &mut f, encoding, truncated, table),
            Content::Text { lines, encoding, truncated, wrapped, .. } => self.text_body(&mut bui, &mut f, lines, encoding, truncated, wrapped),
            Content::Image => self.image_body(&mut bui, &mut f),
        }
        self.content = content;
        let View { status, zoom_label, mut ev, .. } = f;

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
            let fr = fui.allocate_exact_size(Vec2::new((footer.width() * 0.45).min(240.0), 26.0 + grow), Sense::hover()).0;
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
            // One menu (its channels, filter and outline), the channels
            // shown on its button: the footer keeps its room for what it
            // tells of the image (#615).
            let shown = shown_channels(self.channels, src.color, src.alpha);
            let label: String = "RGBA".chars().zip(shown).filter(|(_, on)| *on).map(|(c, _)| c).collect();
            let resp = dropdown_button(&mut fui, p, round, label, &["RGBA".to_string()], tr("inspector.image_options"));
            if resp.clicked() {
                ev = Event::ImageMenu(resp.rect.left_top());
            }
        }
        // A PDF's pages, turned with the buttons beside the one shown (and
        // Ctrl+PageUp, Ctrl+PageDown; #618).
        if let Some((page, count)) = self.page_nav() {
            let side = 22.0 + grow;
            let back = widgets::icon_button(&mut fui, p, glyph::CHEVRON_LEFT, side, page > 0, false, round).on_hover_text(tr("inspector.prev_page"));
            fui.label(egui::RichText::new(trf("inspector.page", &[("page", &(page + 1)), ("count", &count)])).color(p.text));
            let next = widgets::icon_button(&mut fui, p, glyph::CHEVRON_RIGHT, side, page + 1 < count, false, round).on_hover_text(tr("inspector.next_page"));
            let by = i32::from(next.clicked()) - i32::from(back.clicked());
            if by != 0 {
                self.turn_page(by);
                ui.ctx().request_repaint();
            }
        }
        let failing = self.cannot_read_again_why();
        fui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if let Some(z) = &zoom_label {
                let (r, _) = ui.allocate_exact_size(Vec2::new(44.0, 24.0), Sense::hover());
                ui.painter().rect_filled(r, widgets::radius(round, 4), p.accent);
                ui.painter().text(r.center(), Align2::CENTER_CENTER, z, FontId::proportional(12.0), Color32::WHITE);
            }
            if let Some(why) = failing {
                ui.label(egui::RichText::new(tr("inspector.cannot_read_again")).color(p.danger))
                    .on_hover_text(format!("{why}\n{}", tr("inspector.cannot_read_again_tip")));
                ui.add_space(6.0);
            }
            // As many as fit, from the right (what is said of a picture
            // comes after its size), and "…" for the rest, the whole on
            // hover: not over the controls on their left (#615). Each takes
            // the space after it, and the layout's between items.
            let gap = ui.spacing().item_spacing.x;
            let width = |s: &str| egui::WidgetText::from(s).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::TextStyle::Body).size().x + 6.0 + gap;
            let widths: Vec<f32> = status.iter().map(|s| width(s)).collect();
            let mut room = ui.available_width();
            let cut = !status.is_empty() && widths.iter().sum::<f32>() > room;
            if cut {
                room -= width("…");
            }
            let mut shown = 0;
            for (s, w) in status.iter().zip(&widths).rev() {
                if *w > room {
                    break;
                }
                ui.label(egui::RichText::new(s).color(p.text));
                ui.add_space(6.0);
                room -= w;
                shown += 1;
            }
            if cut {
                let resp = if shown == 0 {
                    // Not even the last fits beside "…": it is cut short
                    // (ending in "…" itself).
                    let last = egui::WidgetText::from(status[status.len() - 1].as_str());
                    let g = last.into_galley(ui, Some(egui::TextWrapMode::Truncate), (ui.available_width() - gap).max(0.0), egui::TextStyle::Body);
                    let (r, resp) = ui.allocate_exact_size(g.size(), Sense::hover());
                    ui.painter().galley(r.min, g, p.text);
                    resp
                } else {
                    ui.label(egui::RichText::new("…").color(p.text))
                };
                resp.on_hover_text(status.join("  "));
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

/// The caret shows: it has the keys, in the window that has them (as in
/// egui's text fields: a window in the background is not drawn again and
/// again for it, #533), and is on in its blinking (half a second on, half
/// off, on from when it last moved, at `since`).
fn caret_shown(ui: &Ui, focused: bool, since: f64) -> bool {
    if !focused || !ui.input(|i| i.focused) {
        return false;
    }
    let phase = (ui.input(|i| i.time) - since).max(0.0) % 1.0;
    let wait = if phase < 0.5 { 0.5 - phase } else { 1.0 - phase };
    ui.ctx().request_repaint_after(crate::repaint::once_due(std::time::Duration::from_secs_f64(wait.max(0.01))));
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

/// Pixels to make the thumbnail drawn in `THUMB_PT` in at `ppp` pixels per
/// point, so that it is not drawn larger than made.
fn thumb_px(ppp: f32) -> u32 {
    (THUMB_PT * ppp).ceil() as u32
}

/// Where a thumbnail of `size` pixels is drawn: as large as fits in a
/// square of `side` points around `center`, its shape kept (a video's is
/// wider than high).
fn thumb_rect(center: Pos2, side: f32, size: [usize; 2]) -> Rect {
    let [w, h] = size.map(|s| s.max(1) as f32);
    let s = side / w.max(h);
    Rect::from_center_size(center, Vec2::new(w * s, h * s))
}

/// The longest side an image of `w` × `h` is shown with: no longer than
/// `max_side`, and no more pixels than `PREVIEW_PIXELS`.
fn preview_side(w: u32, h: u32, max_side: u32) -> u32 {
    let fewer = (PREVIEW_PIXELS / (w.max(1) as f64 * h.max(1) as f64)).sqrt() * w.max(h) as f64;
    max_side.min(fewer as u32).max(1)
}

/// An image as the inspector shows it: no side longer than `max_side`, no
/// more pixels than `PREVIEW_PIXELS`.
fn decoded(i: image::DynamicImage, max_side: u32) -> Decoded {
    let ct = i.color();
    let full = [i.width() as usize, i.height() as usize];
    let side = preview_side(i.width(), i.height(), max_side);
    // Each pixel shown the average of those it covers: quicker than a
    // filter, and without its copy of the image in floats.
    let i = if i.width() > side || i.height() > side { i.thumbnail(side, side) } else { i };
    let rgba = i.into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let all = Arc::new(ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()));
    Decoded { size, full, all, rgba: ct.has_alpha().then(|| rgba.into_raw()), color: ct.has_color(), alpha: ct.has_alpha(), part: None, notes: Vec::new(), short_of: None, pages: None }
}

struct ReadJob {
    path: PathBuf,
    is_dir: bool,
    ext: String,
    ctx: egui::Context,
}

/// Reads `job` off the UI thread, for the inspector `from`: what it shows
/// comes by the receiver.
fn ask_to_read(from: u64, job: ReadJob) -> Receiver<Content> {
    let (tx, rx) = channel();
    // A file read slowly (in the tests) is read on a thread of its own: the
    // others on its drive do not wait for it.
    #[cfg(test)]
    if let Some(d) = slow_reads().lock().unwrap().iter().find(|(p, _)| *p == job.path).map(|(_, d)| *d) {
        std::thread::spawn(move || {
            std::thread::sleep(d);
            let _ = tx.send(read_content(&job.path, job.is_dir, &job.ext));
            job.ctx.request_repaint();
        });
        return rx;
    }
    readers().ask(&job.path.clone(), from, (job, tx));
    rx
}

/// Reads the folders and files shown (other than images), one at a time on
/// each drive: a drive that does not answer holds up only its own, and when
/// the cursor moves on over it, only the last one waits to be read.
fn readers() -> &'static Lanes<(ReadJob, Sender<Content>)> {
    static READERS: OnceLock<Lanes<(ReadJob, Sender<Content>)>> = OnceLock::new();
    READERS.get_or_init(|| {
        Lanes::new(|(job, tx): (ReadJob, Sender<Content>)| {
            let _ = tx.send(read_content(&job.path, job.is_dir, &job.ext));
            job.ctx.request_repaint();
        })
    })
}

/// How a file is shown as an image.
#[derive(Clone, Copy)]
enum Shown {
    /// Decoded (by `decoder`).
    Image,
    /// Drawn so (by `painter`).
    Svg(crate::render::View),
    /// A PDF's first page drawn so (by `painter`), or the thumbnail it
    /// holds (see `pdf`).
    Document(crate::render::View),
    /// The image a Photoshop file holds merged drawn so (by `painter`), or
    /// the thumbnail it holds (see `psd`).
    Psd(crate::render::View),
    /// A video's first frame drawn so (by `painter`), or the thumbnail
    /// Windows makes of it (see `video`).
    Video(crate::render::View),
}

impl Shown {
    /// How it is drawn, if it is (not decoded).
    fn view(self) -> Option<crate::render::View> {
        match self {
            Shown::Image => None,
            Shown::Svg(v) | Shown::Document(v) | Shown::Psd(v) | Shown::Video(v) => Some(v),
        }
    }
}

struct DecodeJob {
    /// The number of this asking, its place in the decoder's queue.
    serial: u64,
    path: PathBuf,
    max_side: u32,
    shown: Shown,
    /// The channels chosen: it is drawn with them.
    on: [bool; 4],
    /// The memory a picture drawn may take (`render::Ask::memory`).
    memory: usize,
    /// The page drawn of a PDF (from 0).
    page: u32,
    tx: Sender<Decode>,
    ctx: egui::Context,
    /// Gone once the inspector no longer waits for it.
    wanted: std::sync::Weak<()>,
}

impl DecodeJob {
    fn send(self, img: Decode) {
        let _ = self.tx.send(img);
        self.ctx.request_repaint();
    }
}

/// The body of an inspector in `rect`: below its header (30 points), above
/// its footer.
fn body_in(ui: &Ui, rect: Rect) -> Rect {
    let grow = crate::app::line_growth(ui.ctx(), egui::TextStyle::Body.resolve(ui.style()).size);
    Rect::from_min_max(Pos2::new(rect.left(), rect.top() + 30.0), Pos2::new(rect.right(), rect.bottom() - 34.0 - grow))
}

/// The number of an asking to decode (or draw) an image: its place in the
/// decoder's (or painter's) queue.
fn next_serial() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Reads and decodes the image at `path` off the UI thread (draws it as
/// `shown` says, if it is drawn), for the inspector `from`, to be drawn
/// with the channels `on`: it comes by the receiver, while what is given
/// with it is kept; the number of the asking lets go of it in the
/// decoder's (or painter's) queue.
#[allow(clippy::too_many_arguments)]
fn ask_to_decode(from: u64, path: PathBuf, max_side: u32, shown: Shown, on: [bool; 4], memory: usize, page: u32, ctx: egui::Context) -> (Receiver<Decode>, Arc<()>, u64) {
    let serial = next_serial();
    let (tx, rx) = channel();
    let wanted = Arc::new(());
    image_readers().ask(&path.clone(), from, DecodeJob { serial, path, max_side, shown, on, memory, page, tx, ctx, wanted: Arc::downgrade(&wanted) });
    (rx, wanted, serial)
}

/// The files that take this long to read (as on a slow drive).
#[cfg(test)]
fn slow_reads() -> &'static std::sync::Mutex<Vec<(PathBuf, std::time::Duration)>> {
    static SLOW: OnceLock<std::sync::Mutex<Vec<(PathBuf, std::time::Duration)>>> = OnceLock::new();
    SLOW.get_or_init(Default::default)
}

/// Makes reading `path` take `d` longer.
#[cfg(test)]
pub fn read_slowly(path: &std::path::Path, d: std::time::Duration) {
    slow_reads().lock().unwrap().push((path.to_path_buf(), d));
}

/// A stamp told: the path asked, and its stamp.
type StampTold = (PathBuf, Option<Stamp>);

struct StampJob {
    path: PathBuf,
    /// The stamp shown: only another one is told.
    known: Option<Stamp>,
    /// The inspector asking.
    from: u64,
    tx: Sender<StampTold>,
    ctx: egui::Context,
    /// Gone once the inspector no longer waits for it.
    wanted: std::sync::Weak<()>,
}

/// Asks the files and folders shown for their stamps, one at a time on each
/// drive: a drive that does not answer holds up only its own. A stamp
/// other than the one shown is told (and a frame asked for); the same one
/// is asked again in a while (`stamp_later`), drawn or not, as the app
/// draws nothing while nothing changes (#533).
fn stampers() -> &'static Lanes<StampJob> {
    static STAMPERS: OnceLock<Lanes<StampJob>> = OnceLock::new();
    STAMPERS.get_or_init(|| {
        Lanes::new(|job: StampJob| {
            if job.wanted.strong_count() == 0 {
                return;
            }
            let now = stamp_now(&job.path);
            #[cfg(test)]
            stamped().lock().unwrap().push(job.path.clone());
            if now.is_none() || now == job.known {
                stamp_later(job);
            } else if job.tx.send((job.path, now)).is_ok() {
                job.ctx.request_repaint();
            }
        })
    })
}

/// Asks for the stamp of `job` in `CHECK_EVERY`, off the UI thread, unless
/// it is no longer wanted by then.
fn stamp_later(job: StampJob) {
    static LATER: OnceLock<Sender<(std::time::Instant, StampJob)>> = OnceLock::new();
    let later = LATER.get_or_init(|| {
        let (tx, rx) = channel::<(std::time::Instant, StampJob)>();
        std::thread::spawn(move || {
            let mut waiting: Vec<(std::time::Instant, StampJob)> = Vec::new();
            loop {
                let got = match waiting.iter().map(|(at, _)| *at).min() {
                    Some(at) => rx.recv_timeout(at.saturating_duration_since(std::time::Instant::now())),
                    None => rx.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match got {
                    Ok(w) => waiting.push(w),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                let now = std::time::Instant::now();
                waiting.retain(|(_, job)| job.wanted.strong_count() > 0);
                let (due, rest): (Vec<_>, Vec<_>) = waiting.drain(..).partition(|(at, _)| *at <= now);
                waiting = rest;
                for (_, job) in due {
                    stampers().ask(&job.path.clone(), job.from, job);
                }
            }
        });
        tx
    });
    let _ = later.send((std::time::Instant::now() + CHECK_EVERY, job));
}

/// The paths whose stamps were asked, in order.
#[cfg(test)]
fn stamped() -> &'static std::sync::Mutex<Vec<PathBuf>> {
    static STAMPED: OnceLock<std::sync::Mutex<Vec<PathBuf>>> = OnceLock::new();
    STAMPED.get_or_init(Default::default)
}

/// Reads the images shown into memory, one at a time on each drive: a drive
/// that does not answer holds up only its own, not the decoding of the
/// others. One that cannot be opened or read through is told from one that
/// is not an image: it may be read once another lets go of it.
fn image_readers() -> &'static Lanes<DecodeJob> {
    static READERS: OnceLock<Lanes<DecodeJob>> = OnceLock::new();
    READERS.get_or_init(|| {
        Lanes::new(|job: DecodeJob| {
            if job.wanted.strong_count() == 0 {
                return;
            }
            #[cfg(test)]
            {
                let slow = slow_reads().lock().unwrap().iter().find(|(p, _)| *p == job.path).map(|(_, d)| *d);
                if let Some(d) = slow {
                    std::thread::sleep(d);
                }
            }
            let limit = match job.shown {
                Shown::Image => IMAGE_LIMIT,
                Shown::Svg(_) => crate::svg::FILE_LIMIT,
                Shown::Document(_) => return read_document(job),
                Shown::Psd(_) => return read_psd(job),
                Shown::Video(_) => return read_video(job),
            };
            match read_image(&job.path, limit) {
                // Each asking has a place of its own in the decoder's queue:
                // one no longer wanted, if it comes after the next, does not
                // take that one's place (it is let go of when its turn comes).
                Ok(Some(bytes)) if job.wanted.strong_count() > 0 && matches!(job.shown, Shown::Svg(_)) => painters().ask(job.serial, job, PaintSource::Svg(bytes)),
                Ok(Some(bytes)) if job.wanted.strong_count() > 0 => decoder().ask(job.serial, (job, bytes)),
                Ok(Some(_)) => {}
                Ok(None) => job.send(Decode::Broken),
                Err(err) => job.send(Decode::Unreadable(err.to_string())),
            }
        })
    })
}

/// The bytes of the image at `path`; none if it has grown past `limit`
/// since it was listed (it is not read on).
fn read_image(path: &std::path::Path, limit: u64) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(fsutil::exact(path))?.take(limit + 1).read_to_end(&mut bytes)?;
    Ok((bytes.len() as u64 <= limit).then_some(bytes))
}

/// Opens a PDF or an Illustrator file shown, and reads its first bytes
/// (`pdf::HEAD`), on its drive's lane, closing it there: a PDF is drawn by
/// its drive's painter, its worker reading of it what it draws as it draws it
/// (see `render::Doc::of_file`); an Illustrator file of version 8 or
/// before shows the thumbnail it holds. What it is is told by its first
/// bytes, not by its name.
fn read_document(job: DecodeJob) {
    use std::io::Read;
    let read = std::fs::File::open(fsutil::exact(&job.path)).and_then(|file| {
        let mut head = Vec::with_capacity(crate::pdf::HEAD);
        (&file).take(crate::pdf::HEAD as u64).read_to_end(&mut head)?;
        let doc = match crate::pdf::sniff(&head) {
            crate::pdf::Kind::Pdf => Some(crate::render::Doc::of_file(crate::render::Kind::Pdf, job.path.clone(), &file, job.page)?),
            _ => None,
        };
        Ok((doc, head))
    });
    let (doc, head) = match read {
        Ok(read) => read,
        Err(err) => return job.send(Decode::Unreadable(err.to_string())),
    };
    if job.wanted.strong_count() == 0 {
        return;
    }
    match crate::pdf::sniff(&head) {
        crate::pdf::Kind::Pdf => match doc {
            Some(doc) => painters().ask(job.serial, job, PaintSource::Pdf(doc, head)),
            None => job.send(Decode::Broken),
        },
        crate::pdf::Kind::PostScript => {
            // An Illustrator file's only when named so: PostScript of
            // another name (an EPS, a file named a PDF) may hold the same
            // thumbnail.
            let ai = job.path.extension().is_some_and(|x| x.eq_ignore_ascii_case("ai"));
            let (thumb, none) = match ai {
                true => ("inspector.thumbnail_ps", "inspector.ps_no_thumbnail"),
                false => ("inspector.thumbnail_postscript", "inspector.postscript_no_thumbnail"),
            };
            let img = match crate::pdf::ai7_thumbnail(&head) {
                Some(rgb) => thumbnail_shown(image::DynamicImage::ImageRgb8(rgb), &job, tr(thumb), None),
                None => Decode::NotDrawn(tr(none), None),
            };
            job.send(img);
        }
        crate::pdf::Kind::Other => job.send(Decode::NotDrawn(tr("inspector.not_pdf"), None)),
    }
}

/// What FileR read of a Photoshop file shown (see `read_psd`).
enum PsdRead {
    /// Not one (its first bytes say so).
    Other,
    Broken,
    /// Its head, the thumbnail it holds, and the file opened to be drawn
    /// (if it is drawn).
    Head(crate::psd::Head, Option<crate::psd::ThumbRead>, Option<Arc<crate::render::Doc>>),
}

/// Opens a Photoshop file shown and reads its head (`psd::Head`) and the
/// thumbnail it holds, on its drive's lane, closing it there: the image it
/// holds merged is drawn by its drive's painter, its worker reading of it
/// the rows it draws as it draws them (see `render::Doc::of_file`); one
/// holding none (or one FileR does not draw) shows the thumbnail. What it
/// is is told by its first bytes, not by its name.
fn read_psd(job: DecodeJob) {
    use std::io::Read;
    let read = std::fs::File::open(fsutil::exact(&job.path)).and_then(|file| {
        let len = file.metadata()?.len();
        let mut r = std::io::BufReader::new(&file);
        let mut sig = [0u8; 4];
        if r.read_exact(&mut sig).is_err() || &sig != b"8BPS" {
            return Ok(PsdRead::Other);
        }
        let head = match crate::psd::Head::read(&mut r, len) {
            Ok(head) => head,
            Err(e) if matches!(e.kind(), std::io::ErrorKind::InvalidData | std::io::ErrorKind::UnexpectedEof) => return Ok(PsdRead::Broken),
            Err(e) => return Err(e),
        };
        let thumb = crate::psd::read_thumbnail(&mut r, &head);
        let doc = match head.undrawn() {
            None => Some(crate::render::Doc::of_file(crate::render::Kind::Psd, job.path.clone(), &file, 0)?),
            Some(_) => None,
        };
        Ok(PsdRead::Head(head, thumb, doc))
    });
    let (head, thumb, doc) = match read {
        Ok(PsdRead::Head(head, thumb, doc)) => (head, thumb, doc),
        Ok(PsdRead::Other) => return job.send(Decode::NotDrawn(tr("inspector.not_psd"), None)),
        Ok(PsdRead::Broken) => return job.send(Decode::NotDrawn(tr("inspector.psd_broken"), None)),
        Err(err) => return job.send(Decode::Unreadable(err.to_string())),
    };
    if job.wanted.strong_count() == 0 {
        return;
    }
    let mut notes = Vec::new();
    if head.mode == crate::psd::Mode::Duotone {
        notes.push(tr("inspector.psd_duotone"));
    }
    if head.mode == crate::psd::Mode::Cmyk && !head.has_icc() {
        notes.push(tr("inspector.psd_cmyk_no_profile"));
    }
    let look = Arc::new(Look { color: head.mode.color(), alpha: head.has_alpha(), notes, thumb });
    match (doc, head.undrawn()) {
        (Some(doc), _) => painters().ask(job.serial, job, PaintSource::Psd(doc, look)),
        (None, why) => {
            use crate::psd::Undrawn;
            let (short, long) = match why {
                Some(Undrawn::NotMerged) => ("inspector.thumbnail_not_merged", "inspector.psd_not_merged"),
                Some(Undrawn::Multichannel) => ("inspector.thumbnail_multichannel", "inspector.psd_multichannel"),
                _ => ("inspector.thumbnail_psd_unknown", "inspector.psd_unknown"),
            };
            let thumb = look.thumb.as_ref().and_then(|t| t.decode());
            let img = not_drawn_with(&job, thumb, tr(short), tr(long), None);
            job.send(img);
        }
    }
}

/// Opens a video shown, on its drive's lane, closing it there: its first
/// frame is drawn by its drive's painter, its worker reading of it what it
/// reads as it draws it (see `render::Doc::of_file`). What it is is told
/// by its bytes, not by its name.
fn read_video(job: DecodeJob) {
    let doc = std::fs::File::open(fsutil::exact(&job.path)).and_then(|file| crate::render::Doc::of_file(crate::render::Kind::Video, job.path.clone(), &file, 0));
    match doc {
        Ok(doc) if job.wanted.strong_count() > 0 => painters().ask(job.serial, job, PaintSource::Video(doc)),
        Ok(_) => {}
        Err(err) => job.send(Decode::Unreadable(err.to_string())),
    }
}

/// What FileR read of a Photoshop file before it is drawn (see `read_psd`):
/// whether it is in color and transparent, what the footer says of it, and
/// the thumbnail it holds (shown if it is not drawn).
struct Look {
    color: bool,
    alpha: bool,
    notes: Vec<String>,
    thumb: Option<crate::psd::ThumbRead>,
}

/// A thumbnail a file holds, shown in place of what it is of (said in the
/// footer, `note`).
fn thumbnail_shown(i: image::DynamicImage, job: &DecodeJob, note: String, short_of: Option<usize>) -> Decode {
    let mut d = decoded(i, job.max_side);
    d.notes.push(note);
    d.short_of = short_of;
    as_shown(d, job.on)
}

/// An image decoded (or drawn), with the channels chosen.
fn as_shown(d: Decoded, on: [bool; 4]) -> Decode {
    let on = shown_channels(on, d.color, d.alpha);
    let drawn = composed(&d, on);
    Decode::Image(Arc::new(d), (on, drawn))
}

/// Decodes the images read, one at a time. A decoding cannot be stopped:
/// when the cursor moves on quickly, the images passed over while one is
/// decoded are not decoded at all.
fn decoder() -> &'static OneAtATime<(DecodeJob, Vec<u8>)> {
    static DECODER: OnceLock<OneAtATime<(DecodeJob, Vec<u8>)>> = OnceLock::new();
    DECODER.get_or_init(|| {
        OneAtATime::new(|(job, bytes): (DecodeJob, Vec<u8>)| {
            if job.wanted.strong_count() == 0 {
                return;
            }
            let mut reader = image::ImageReader::new(std::io::Cursor::new(bytes));
            // Of the format its name says, as when opened by its name.
            if let Ok(format) = image::ImageFormat::from_path(&job.path) {
                reader.set_format(format);
            }
            let img = match reader.decode() {
                Ok(i) => as_shown(decoded(i, job.max_side), job.on),
                Err(_) => Decode::Broken,
            };
            job.send(img);
        })
    })
}

/// Where a picture drawn comes from.
enum PaintSource {
    /// An SVG's bytes read (an SVGZ's packed).
    Svg(Vec<u8>),
    /// A PDF opened (served to the worker), and the first bytes of its file:
    /// the thumbnail they may hold is shown if it is not drawn.
    Pdf(Arc<crate::render::Doc>, Vec<u8>),
    /// A Photoshop file opened (served to the worker), and what FileR read
    /// of it: the thumbnail it holds is shown if it is not drawn.
    Psd(Arc<crate::render::Doc>, Arc<Look>),
    /// A video opened (served to the worker): the thumbnail Windows makes
    /// of it is shown if it is not drawn.
    Video(Arc<crate::render::Doc>),
    /// The picture already given to the worker once (drawn again at
    /// another zoom), and what FileR read of it (a PSD's).
    Kept(Arc<crate::render::Doc>, Option<Arc<Look>>),
}

/// The SVGs, PDFs and PSDs drawn, in worker processes (see `render`), each
/// painter drawing one at a time on a thread of its own: one taking seconds
/// holds up no image (decoded by `decoder`), nor FileR (its worker ends,
/// not FileR, past its memory, its stack or `render::TIMEOUT`). One no
/// longer wanted (the cursor moved on) ends its worker: the pictures passed
/// over meanwhile are not drawn at all.
///
/// A PDF's worker reads its file as it draws it (a PSD's too), and waits
/// on a drive that does not answer (until `render::TIMEOUT`): the PDFs and
/// PSDs of each drive (or server) have a painter of their own, as their
/// files have a lane of their own (`background::Lanes`), so that such a
/// drive holds up its own only. An SVG's bytes are read before it is
/// drawn: the SVGs have a painter of their own, held up by no drive. A
/// painter is made the first time it is asked to draw; its workers (one
/// for each kind) are let go of once it drew none for `render::IDLE`, or
/// once a PDF or a PSD of another drive is drawn (each may take up to the
/// memory given, `render::Ask::memory`: no more of them are kept than
/// draw, as many as the inspectors shown at most; a PSD's worker keeps
/// little once it drew, the pixels it sent let go of).
struct Painters {
    lanes: std::sync::Mutex<std::collections::HashMap<String, Lane>>,
}

/// A painter (see `Painters`): what it is asked to draw, drawn one at a
/// time, and its workers.
struct Lane {
    asked: OneAtATime<(DecodeJob, PaintSource)>,
    worker: Arc<std::sync::Mutex<crate::render::Painter>>,
    /// It draws files served (a drive's PDFs and PSDs).
    served: bool,
}

static PAINTERS: OnceLock<Painters> = OnceLock::new();

fn painters() -> &'static Painters {
    PAINTERS.get_or_init(|| Painters { lanes: Default::default() })
}

impl Painters {
    /// Asks for `job` drawn from `source` (numbered `serial`) by the
    /// painter of its kind (its drive's, a PDF's or a PSD's).
    fn ask(&'static self, serial: u64, job: DecodeJob, source: PaintSource) {
        let served = match &source {
            PaintSource::Svg(_) => false,
            PaintSource::Pdf(..) | PaintSource::Psd(..) | PaintSource::Video(_) => true,
            PaintSource::Kept(doc, _) => doc.kind().served(),
        };
        let lane = if served { crate::render::drive_of(&job.path) } else { String::new() };
        let mut lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        lanes.entry(lane.clone()).or_insert_with(|| self.painter(lane, served)).asked.ask(serial, (job, source));
    }

    /// A painter (see `Painters`) for the lane `lane` (of files served if
    /// `served`), with workers of its own.
    fn painter(&'static self, lane: String, served: bool) -> Lane {
        let worker = Arc::new(std::sync::Mutex::new(crate::render::Painter::default()));
        let (idle, working) = (worker.clone(), worker.clone());
        let stop = move || idle.lock().unwrap_or_else(|e| e.into_inner()).stop();
        let asked = OneAtATime::with_idle(crate::render::IDLE, stop, move |(job, source): (DecodeJob, PaintSource)| {
            if served && job.wanted.strong_count() > 0 {
                self.let_go_of_idle(&lane);
            }
            paint(&working, job, source)
        });
        Lane { asked, worker, served }
    }

    /// Ends the workers of the files served of the other lanes than `lane`
    /// not drawing, as a file of `lane` is to be drawn. Those drawing (or
    /// waiting on their drive) are not waited on, nor are the workers
    /// waited on to end (`render::Painter::stop_later`).
    fn let_go_of_idle(&self, lane: &str) {
        let lanes = self.lanes.lock().unwrap_or_else(|e| e.into_inner());
        for (_, other) in lanes.iter().filter(|(k, l)| l.served && k.as_str() != lane) {
            let mut painter = match other.worker.try_lock() {
                Ok(painter) => painter,
                Err(std::sync::TryLockError::Poisoned(e)) => e.into_inner(),
                Err(std::sync::TryLockError::WouldBlock) => continue,
            };
            painter.stop_later();
        }
    }

    /// The process of the worker of the lane `lane`, while there is one.
    #[cfg(test)]
    fn pid(&self, lane: &str) -> Option<u32> {
        let lanes = self.lanes.lock().unwrap();
        lanes.get(lane).and_then(|l| l.worker.lock().unwrap_or_else(|e| e.into_inner()).pid())
    }

    /// Ends the workers of every lane.
    #[cfg(test)]
    fn stop(&self) {
        for lane in self.lanes.lock().unwrap().values() {
            lane.worker.lock().unwrap_or_else(|e| e.into_inner()).stop();
        }
    }

    /// Drops the drawing numbered `serial` still waiting, of any painter.
    fn forget(&self, serial: u64) {
        for lane in self.lanes.lock().unwrap_or_else(|e| e.into_inner()).values() {
            lane.asked.forget(serial);
        }
    }
}

/// Draws `job` from `source` with the workers of `worker`, and sends it
/// (or why it is not drawn).
fn paint(worker: &std::sync::Mutex<crate::render::Painter>, job: DecodeJob, source: PaintSource) {
    if job.wanted.strong_count() == 0 {
        return;
    }
    // Drawn the first time, a PSD not drawn shows the thumbnail it holds.
    let first = matches!(source, PaintSource::Psd(..));
    let (doc, head, look) = match source {
        PaintSource::Svg(bytes) => match crate::svg::text(bytes) {
            Ok(text) => (crate::render::Doc::new(crate::render::Kind::Svg, text), None, None),
            Err(()) => return job.send(Decode::Broken),
        },
        PaintSource::Pdf(doc, head) => (doc, Some(head), None),
        PaintSource::Psd(doc, look) => (doc, None, Some(look)),
        PaintSource::Video(doc) => (doc, None, None),
        PaintSource::Kept(doc, look) => (doc, None, look),
    };
    let view = job.shown.view().unwrap_or(crate::render::View { scale: 1.0, fit: None, part: None, cap: crate::render::PIXEL_CAP });
    #[allow(unused_mut)]
    let mut ask = crate::render::Ask::new(doc.clone(), view, job.max_side);
    ask.memory = job.memory;
    #[cfg(test)]
    if let Some((_, pause)) = slow_paints().lock().unwrap().iter().find(|(p, _)| *p == job.path) {
        ask.pause = *pause;
    }
    let outcome = worker.lock().unwrap_or_else(|e| e.into_inner()).draw(&ask, &|| job.wanted.strong_count() > 0);
    let pdf = doc.kind() == crate::render::Kind::Pdf;
    let psd = doc.kind() == crate::render::Kind::Psd;
    let video = doc.kind() == crate::render::Kind::Video;
    let thumb = || look.as_ref().filter(|_| first).and_then(|l| l.thumb.as_ref()).and_then(|t| t.decode());
    let img = match outcome {
        crate::render::Outcome::Drawn(drawn) => as_shown(picture_decoded(drawn, doc, view, look), job.on),
        crate::render::Outcome::Broken(flaw) if pdf => {
            use crate::render::Flaw;
            let (short, long) = match flaw {
                Flaw::Encrypted => ("inspector.thumbnail_encrypted", "inspector.pdf_encrypted"),
                Flaw::Broken | Flaw::Unsupported => ("inspector.thumbnail_broken", "inspector.pdf_broken"),
                Flaw::Unread => ("inspector.thumbnail_unread", "inspector.pdf_unread"),
            };
            not_drawn_pdf(&job, head.as_deref(), tr(short), tr(long), None)
        }
        crate::render::Outcome::Broken(flaw) if psd => {
            let (short, long) = match flaw {
                crate::render::Flaw::Unread => ("inspector.thumbnail_unread", "inspector.pdf_unread"),
                _ => ("inspector.thumbnail_psd_broken", "inspector.psd_broken"),
            };
            not_drawn_with(&job, thumb(), tr(short), tr(long), None)
        }
        crate::render::Outcome::Broken(flaw) if video => Decode::Shell(
            tr(match flaw {
                crate::render::Flaw::Unread => "inspector.thumbnail_unread",
                crate::render::Flaw::Unsupported => "inspector.thumbnail_video_unsupported",
                _ => "inspector.thumbnail_video_broken",
            }),
            None,
        ),
        crate::render::Outcome::Broken(_) => Decode::Broken,
        crate::render::Outcome::Stopped => return,
        crate::render::Outcome::Failed(why) if pdf => failed_pdf(&job, head.as_deref(), &why),
        crate::render::Outcome::Failed(why) if psd => not_drawn_with(&job, thumb(), failed_short(&why, job.memory), not_drawn(&why, job.memory), short_of(&why, job.memory)),
        crate::render::Outcome::Failed(why) if video => Decode::Shell(failed_short(&why, job.memory), short_of(&why, job.memory)),
        crate::render::Outcome::Failed(why) => Decode::NotDrawn(not_drawn(&why, job.memory), short_of(&why, job.memory)),
    };
    job.send(img);
}

/// A PDF whose worker failed (`why`): the thumbnail its first bytes `head`
/// hold, else why (see `not_drawn_pdf`).
fn failed_pdf(job: &DecodeJob, head: Option<&[u8]>, why: &crate::render::Failure) -> Decode {
    not_drawn_pdf(job, head, failed_short(why, job.memory), not_drawn(why, job.memory), short_of(why, job.memory))
}

/// Why a picture whose worker failed (`why`, given `memory`) is shown as
/// its thumbnail, in words.
fn failed_short(why: &crate::render::Failure, memory: usize) -> String {
    use crate::render::Failure;
    match why {
        Failure::TooHeavy => tr("inspector.thumbnail_too_heavy"),
        Failure::OutOfMemory => trf("inspector.thumbnail_out_of_memory", &[("limit", &mib_of(memory))]),
        Failure::TooSlow => tr("inspector.thumbnail_too_slow"),
        Failure::NoWorker(error) => trf("inspector.thumbnail_no_worker", &[("error", error)]),
        Failure::OtherVersion => tr("inspector.thumbnail_after_restart"),
    }
}

/// The memory a picture was given, if it failed (`why`) short of it.
fn short_of(why: &crate::render::Failure, memory: usize) -> Option<usize> {
    (*why == crate::render::Failure::OutOfMemory).then_some(memory)
}

/// `memory` in words, as the options show it ("1 GiB").
fn mib_of(memory: usize) -> String {
    crate::settings::mib_text(u32::try_from(memory >> 20).unwrap_or(u32::MAX))
}

/// A PDF not drawn: the thumbnail its first bytes `head` hold (its XMP
/// metadata's, as Illustrator writes it), saying why in the footer
/// (`short`); without one, why it is not shown (`long`). Drawn again at
/// another zoom (no `head`), why it is not (as an SVG's).
fn not_drawn_pdf(job: &DecodeJob, head: Option<&[u8]>, short: String, long: String, short_of: Option<usize>) -> Decode {
    // The thumbnail is of its first page.
    not_drawn_with(job, head.filter(|_| job.page == 0).and_then(crate::pdf::thumbnail), short, long, short_of)
}

/// A picture not drawn: the thumbnail `thumb` its file holds, saying why
/// in the footer (`short`); without one, why it is not shown (`long`).
fn not_drawn_with(job: &DecodeJob, thumb: Option<image::DynamicImage>, short: String, long: String, short_of: Option<usize>) -> Decode {
    match thumb {
        Some(thumb) => thumbnail_shown(thumb, job, trf("inspector.thumbnail_for", &[("why", &short)]), short_of),
        None => Decode::NotDrawn(long, short_of),
    }
}

/// Why a picture is not shown, in words (drawn with `memory`).
fn not_drawn(why: &crate::render::Failure, memory: usize) -> String {
    use crate::render::Failure;
    match why {
        Failure::TooHeavy => tr("inspector.picture_too_heavy"),
        Failure::OutOfMemory => trf("inspector.picture_out_of_memory", &[("limit", &mib_of(memory))]),
        Failure::TooSlow => trf("inspector.picture_too_slow", &[("seconds", &crate::render::TIMEOUT.as_secs())]),
        Failure::NoWorker(why) => trf("inspector.picture_no_worker", &[("error", why)]),
        Failure::OtherVersion => tr("inspector.picture_after_restart"),
    }
}

/// A picture drawn, as the inspector shows images, in color; of the part
/// of it drawn for `view`. An SVG with alpha (what it does not cover is
/// transparent); a PDF's page opaque (drawn on white, as it is printed); a
/// PSD's as FileR read of it (`look`).
fn picture_decoded(d: crate::render::Drawn, doc: Arc<crate::render::Doc>, view: crate::render::View, look: Option<Arc<Look>>) -> Decoded {
    let all = Arc::new(ColorImage::from_rgba_unmultiplied(d.size, &d.rgba));
    let full = d.full.map(|v| v.round().max(1.0) as usize);
    let alpha = look.as_ref().map_or(doc.kind() == crate::render::Kind::Svg, |l| l.alpha);
    let color = look.as_ref().is_none_or(|l| l.color);
    let mut notes = look.as_ref().map_or_else(Vec::new, |l| l.notes.clone());
    if doc.kind() == crate::render::Kind::Video {
        notes.extend(video_notes(d.media));
    }
    let pages = (doc.kind() == crate::render::Kind::Pdf).then_some(d.pages);
    let duration = d.media.duration as f64 / 1e7;
    let part = Part { doc, full: d.full, asked: d.asked, of: view.part, shows: d.part(), view, look, duration };
    Decoded { size: d.size, full, all, rgba: alpha.then_some(d.rgba), color, alpha, part: Some(part), notes, short_of: None, pages }
}

/// What the footer says of a video drawn: how long it plays and its codec
/// (what is told of them).
fn video_notes(media: crate::render::Media) -> Vec<String> {
    let duration = (media.duration > 0).then(|| crate::video::duration_shown(media.duration));
    duration.into_iter().chain(crate::video::codec_name(media.codec)).collect()
}

/// The SVGs the worker waits this long before drawing (as a heavy one).
#[cfg(test)]
pub(crate) fn slow_paints() -> &'static std::sync::Mutex<Vec<(PathBuf, std::time::Duration)>> {
    static SLOW: OnceLock<std::sync::Mutex<Vec<(PathBuf, std::time::Duration)>>> = OnceLock::new();
    SLOW.get_or_init(Default::default)
}

struct ComposeJob {
    src: Arc<Decoded>,
    on: [bool; 4],
    tx: Sender<Arc<ColorImage>>,
    ctx: egui::Context,
}

/// Draws the images shown with the channels chosen, one at a time: only the
/// last channels each inspector chose are drawn.
fn composer() -> &'static OneAtATime<ComposeJob> {
    static COMPOSER: OnceLock<OneAtATime<ComposeJob>> = OnceLock::new();
    COMPOSER.get_or_init(|| {
        OneAtATime::new(|job: ComposeJob| {
            if job.tx.send(composed(&job.src, job.on)).is_ok() {
                job.ctx.request_repaint();
            }
        })
    })
}

/// The image `src` as drawn with the channels `on` (those it has): with all
/// of them, the one it has (not made again).
fn composed(src: &Decoded, on: [bool; 4]) -> Arc<ColorImage> {
    if on == src.every_channel() {
        return src.all.clone();
    }
    #[cfg(test)]
    composed_on().lock().unwrap().push((std::thread::current().id(), src.size[0] * src.size[1]));
    let px = |p: [u8; 4]| {
        let [r, g, b, a] = compose(p, on);
        Color32::from_rgba_unmultiplied(r, g, b, a)
    };
    let pixels = match &src.rgba {
        Some(rgba) => rgba.as_chunks::<4>().0.iter().map(|p| px(*p)).collect(),
        None => src.all.pixels.iter().map(|c| px(c.to_array())).collect(),
    };
    Arc::new(ColorImage { size: src.size, pixels })
}

/// An RGBA pixel showing the channels `on`: two or more of R, G and B in
/// their colors (the others at 0); one of them, or A alone, in gray. Opaque
/// unless A is on.
fn compose(px: [u8; 4], on: [bool; 4]) -> [u8; 4] {
    let a = if on[3] { px[3] } else { 255 };
    let mut colors = (0..3).filter(|&c| on[c]);
    match (colors.next(), colors.next()) {
        (None, _) => [px[3], px[3], px[3], 255],
        (Some(c), None) => [px[c], px[c], px[c], a],
        _ => [if on[0] { px[0] } else { 0 }, if on[1] { px[1] } else { 0 }, if on[2] { px[2] } else { 0 }, a],
    }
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

/// The threads the images were drawn on with other channels, and the
/// images' pixels.
#[cfg(test)]
pub fn composed_on() -> &'static std::sync::Mutex<Vec<(std::thread::ThreadId, usize)>> {
    static ON: OnceLock<std::sync::Mutex<Vec<(std::thread::ThreadId, usize)>>> = OnceLock::new();
    ON.get_or_init(Default::default)
}

/// Reads and decodes the image at `path`, as an inspector does.
#[cfg(test)]
fn decode_for_test(from: u64, path: &std::path::Path) -> (Receiver<Decode>, Arc<()>) {
    let view = crate::render::View { scale: 1.0, fit: None, part: None, cap: crate::render::PIXEL_CAP };
    let ext = path.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
    let shown = match ext.as_str() {
        "svg" | "svgz" => Shown::Svg(view),
        "pdf" | "ai" => Shown::Document(view),
        "psd" | "psb" => Shown::Psd(view),
        "mp4" | "mov" | "mkv" | "webm" | "wmv" | "avi" => Shown::Video(view),
        _ => Shown::Image,
    };
    let (rx, wanted, _) = ask_to_decode(from, path.to_path_buf(), 4096, shown, [true; 4], crate::render::MEMORY, 0, egui::Context::default());
    (rx, wanted)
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
        assert_eq!(d.all.pixels.len(), 128 * 43);
        let d = decoded(img, 300);
        assert_eq!(d.size, [300, 100], "one that fits stays as it is");
    }

    #[test]
    fn a_large_photo_is_shown_with_fewer_pixels() {
        let d = decoded(image::DynamicImage::new_rgb8(6000, 4000), 32768);
        assert_eq!(d.full, [6000, 4000], "its own size is kept");
        assert!(d.size[0] * d.size[1] <= 4096 * 4096, "shown with {:?}", d.size);
        assert_eq!(d.size, [5016, 3344], "in the same proportions");
        let d = decoded(image::DynamicImage::new_rgb8(4000, 3000), 32768);
        assert_eq!(d.size, [4000, 3000], "a photo of fewer pixels stays as it is");
    }

    #[test]
    fn a_thumbnail_is_made_for_the_scale_and_drawn_in_its_shape() {
        use super::{thumb_px, thumb_rect, THUMB_PT};
        use egui::{Pos2, Vec2};
        // Not drawn larger than made (256 px drawn in 307 px at 150 %).
        for ppp in [1.0, 1.25, 1.5, 2.0, 2.5, 3.0] {
            assert!(thumb_px(ppp) as f32 >= THUMB_PT * ppp, "at {ppp}");
        }
        // The same key as before (256) at 125 % and less.
        assert_eq!(crate::icons::thumb_bucket(thumb_px(1.0)), 256);
        assert_eq!(crate::icons::thumb_bucket(thumb_px(1.25)), 256);
        let c = Pos2::new(100.0, 100.0);
        assert_eq!(thumb_rect(c, 200.0, [256, 256]).size(), Vec2::splat(200.0));
        assert_eq!(thumb_rect(c, 200.0, [256, 144]).size(), Vec2::new(200.0, 112.5), "a video's, not stretched to a square");
        assert_eq!(thumb_rect(c, 200.0, [100, 400]).size(), Vec2::new(50.0, 200.0));
        assert_eq!(thumb_rect(c, 200.0, [256, 144]).center(), c);
    }

    const PX: [u8; 4] = [10, 20, 30, 40];

    #[test]
    fn channels_combine_in_color_and_alone_in_gray() {
        assert_eq!(compose(PX, [true; 4]), PX, "all channels: the image as it is");
        assert_eq!(compose(PX, [true, true, false, true]), [10, 20, 0, 40], "R and G in their colors");
        assert_eq!(compose(PX, [true, false, true, false]), [10, 0, 30, 255], "without A it is opaque");
        assert_eq!(compose(PX, [false, true, false, false]), [20, 20, 20, 255], "G alone in gray");
        assert_eq!(compose(PX, [false, false, true, true]), [30, 30, 30, 40], "B alone keeps A when A is on");
        assert_eq!(compose(PX, [false, false, false, true]), [40, 40, 40, 255], "A alone in gray");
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
    fn a_file_shown_is_asked_again_undrawn_and_told_only_once_written() {
        use super::{stamp_later, stamp_now, stamped, StampJob};
        use std::sync::Arc;
        use std::time::Duration;
        struct Remove(std::path::PathBuf);
        impl Drop for Remove {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Remove(std::env::temp_dir().join(format!("filer_insp_stamp_{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let file = dir.0.join("a.txt");
        std::fs::write(&file, "one").unwrap();
        let ctx = egui::Context::default();
        // The first frames of the window (a new one asks for two).
        let _ = ctx.run(egui::RawInput::default(), |_| {});
        for _ in 0..4 {
            if ctx.has_requested_repaint() {
                let _ = ctx.run(egui::RawInput::default(), |_| {});
            }
        }
        assert!(!ctx.has_requested_repaint());
        let asked = || stamped().lock().unwrap().iter().filter(|p| **p == file).count();
        let job = |tx, wanted: &Arc<()>| StampJob { path: file.clone(), known: stamp_now(&file), from: u64::MAX - 7, tx, ctx: ctx.clone(), wanted: Arc::downgrade(wanted) };
        // Shown, then left alone (nothing drawn): asked again each second,
        // nothing told and no frame asked for while it stays as it is.
        let (tx, rx) = std::sync::mpsc::channel();
        let wanted = Arc::new(());
        stamp_later(job(tx, &wanted));
        std::thread::sleep(Duration::from_millis(3500));
        assert!(asked() >= 2, "asked {} times in 3.5 s", asked());
        assert!(rx.try_recv().is_err(), "told though the same");
        assert!(!ctx.has_requested_repaint(), "a frame asked for though the same");
        // Written in place: told, and a frame asked for.
        std::fs::write(&file, "two, longer").unwrap();
        let told = rx.recv_timeout(Duration::from_secs(3)).expect("not told it was written");
        assert_eq!(told, (file.clone(), stamp_now(&file)));
        // The frame is asked for just after telling.
        let start = std::time::Instant::now();
        while !ctx.has_requested_repaint() && start.elapsed() < Duration::from_secs(1) {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(ctx.has_requested_repaint(), "told without a frame asked for");
        // No longer wanted (the inspector moved on): no longer asked.
        let (tx, _rx) = std::sync::mpsc::channel();
        let wanted = Arc::new(());
        stamp_later(job(tx, &wanted));
        drop(wanted);
        let before = asked();
        std::thread::sleep(Duration::from_millis(2500));
        assert_eq!(asked(), before, "asked though no longer wanted");
    }

    #[test]
    fn a_file_read_slowly_holds_up_no_other_on_its_drive() {
        use super::{ask_to_read, read_slowly, Content, ReadJob};
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("filer_insp_slow_lane_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (slow, quick) = (dir.join("slow.txt"), dir.join("quick.txt"));
        std::fs::write(&slow, "slow").unwrap();
        std::fs::write(&quick, "quick").unwrap();
        read_slowly(&slow, Duration::from_millis(3000));
        let job = |path: &std::path::Path| ReadJob { path: path.to_path_buf(), is_dir: false, ext: "txt".into(), ctx: egui::Context::default() };
        let slow_rx = ask_to_read(u64::MAX - 1, job(&slow));
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        let got = ask_to_read(u64::MAX - 2, job(&quick)).recv_timeout(Duration::from_secs(10)).unwrap();
        assert!(matches!(got, Content::Text { .. }));
        assert!(start.elapsed() < Duration::from_millis(1500), "waited {:?} for the slow one", start.elapsed());
        assert!(slow_rx.try_recv().is_err(), "the slow one is still being read");
        assert!(matches!(slow_rx.recv_timeout(Duration::from_secs(10)).unwrap(), Content::Text { .. }));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn channels_chosen_again_before_others_are_drawn_are_not_drawn_over() {
        use super::{decoded, Inspector};
        use std::sync::Arc;
        use std::time::{Duration, Instant};
        let ctx = egui::Context::default();
        let mut i = super::Inspector::new(false);
        i.source = Some(Arc::new(decoded(image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(7, 5, image::Rgb([10, 20, 30]))), 4096)));
        let drawn = |i: &Inspector| i.drawn.as_ref().map(|(on, img)| (*on, img.pixels[0].r()));
        let (r, g) = ([true, false, false, false], [false, true, false, false]);
        i.channels = g;
        let start = Instant::now();
        while drawn(&i) != Some((g, 20)) && start.elapsed() < Duration::from_secs(5) {
            i.upload(&ctx);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(drawn(&i), Some((g, 20)), "G alone is drawn");
        // R alone, then G alone again before R is drawn.
        i.channels = r;
        i.upload(&ctx);
        i.channels = g;
        for _ in 0..60 {
            i.upload(&ctx);
            assert_eq!(drawn(&i), Some((g, 20)), "R, no longer chosen, is drawn over G");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn an_image_grown_past_the_limit_is_not_read_whole() {
        use super::read_image;
        let dir = std::env::temp_dir().join(format!("filer_insp_grown_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("grown.png");
        std::fs::write(&file, [7u8; 10]).unwrap();
        assert_eq!(read_image(&file, 10).unwrap().map(|b| b.len()), Some(10), "up to the limit it is read");
        assert_eq!(read_image(&file, 9).unwrap(), None, "past it, it is not");
        assert!(read_image(&dir.join("gone.png"), 10).is_err(), "one that cannot be opened");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn an_image_read_slowly_holds_up_no_image_on_another_drive() {
        use super::{decode_for_test, read_slowly, Decode};
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("filer_insp_slow_image_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["slow.png", "quick.png"] {
            image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 40])).save(dir.join(name)).unwrap();
        }
        // Written with `\\?\` before it, the path is on another drive for
        // the lanes (as a server that does not answer is).
        let slow = std::path::PathBuf::from(format!(r"\\?\{}", dir.join("slow.png").display()));
        read_slowly(&slow, Duration::from_millis(3000));
        let (slow_rx, _slow) = decode_for_test(u64::MAX - 3, &slow);
        std::thread::sleep(Duration::from_millis(100));
        let start = Instant::now();
        let (quick_rx, _quick) = decode_for_test(u64::MAX - 4, &dir.join("quick.png"));
        assert!(matches!(quick_rx.recv_timeout(Duration::from_secs(10)).unwrap(), Decode::Image(..)));
        assert!(start.elapsed() < Duration::from_millis(1500), "waited {:?} for the slow one", start.elapsed());
        assert!(slow_rx.try_recv().is_err(), "the slow one is still being read");
        assert!(matches!(slow_rx.recv_timeout(Duration::from_secs(10)).unwrap(), Decode::Image(..)));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A heavy SVG being drawn holds up no image; no longer wanted (the
    /// cursor moved on), its worker is ended, and the next SVG is drawn at
    /// once, by a new one (#614).
    #[test]
    fn a_heavy_svg_holds_up_no_image_and_stops_once_passed_over() {
        use super::{decode_for_test, slow_paints, Decode};
        use std::sync::mpsc::RecvTimeoutError;
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("filer_insp_heavy_svg_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // Taking 30 s (waited for by the worker, not using a CPU).
        std::fs::write(dir.join("heavy.svg"), "<svg xmlns='http://www.w3.org/2000/svg' width='8' height='4'><rect width='8' height='4'/></svg>").unwrap();
        std::fs::write(dir.join("quick.svg"), "<svg xmlns='http://www.w3.org/2000/svg' width='3' height='2'><rect width='3' height='2'/></svg>").unwrap();
        image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 20, 30, 40])).save(dir.join("quick.png")).unwrap();
        slow_paints().lock().unwrap().push((dir.join("heavy.svg"), Duration::from_secs(30)));
        let (heavy_rx, heavy) = decode_for_test(u64::MAX - 8, &dir.join("heavy.svg"));
        std::thread::sleep(Duration::from_millis(300));
        let start = Instant::now();
        let (png_rx, _png) = decode_for_test(u64::MAX - 9, &dir.join("quick.png"));
        assert!(matches!(png_rx.recv_timeout(Duration::from_secs(10)).unwrap(), Decode::Image(..)));
        assert!(start.elapsed() < Duration::from_millis(1500), "waited {:?} for the SVG", start.elapsed());
        assert!(heavy_rx.try_recv().is_err(), "the SVG is still being drawn");
        drop(heavy);
        let start = Instant::now();
        let (svg_rx, _svg) = decode_for_test(u64::MAX - 10, &dir.join("quick.svg"));
        match svg_rx.recv_timeout(Duration::from_secs(10)).unwrap() {
            Decode::Image(d, _) => assert_eq!((d.full, d.alpha), ([3, 2], true)),
            _ => panic!("not drawn"),
        }
        assert!(start.elapsed() < Duration::from_secs(3), "waited {:?} for the SVG passed over", start.elapsed());
        assert_eq!(heavy_rx.recv_timeout(Duration::from_secs(1)).err(), Some(RecvTimeoutError::Disconnected), "the SVG passed over was drawn");
        std::fs::remove_dir_all(&dir).unwrap();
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
        assert!(matches!(read_result(&rx), Some(Content::Binary(None))), "shown as not shown, not loading");
        let (tx, rx) = channel();
        tx.send(Content::Empty).unwrap();
        assert!(matches!(read_result(&rx), Some(Content::Empty)), "what was read is shown");
    }

    /// A PDF, or an Illustrator file saved as one, is shown as its first
    /// page, opaque, its pages told; an Illustrator 8 file as the thumbnail
    /// it holds, said so. What is not drawn says why, or shows the
    /// thumbnail its metadata holds, saying why. What a file is is told by
    /// its first bytes, not by its name (#615).
    #[test]
    fn a_pdf_or_an_illustrator_file_is_shown_by_what_it_is() {
        use super::{decode_for_test, Decode};
        use crate::i18n::{tr, trf};
        use crate::pdf::tests::{ai7, ai8, jpeg, Made, RED_BLUE};
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("filer_insp_pdf_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let two = Made { pages: &[RED_BLUE, RED_BLUE], ..Default::default() }.bytes();
        let one = Made::default().bytes();
        let thumb = Some(jpeg(8, 4, [0, 0, 255]));
        let files: [(&str, Vec<u8>); 10] = [
            ("two.pdf", two.clone()),
            ("saved.ai", two),
            ("old.ai", ai8(&ai7(4, 2, &[[255, 0, 0], [0, 255, 0]], &[0xfd, 4, 0, 1, 1, 1, 1]), "\r\n")),
            ("bare.ai", ai8("", "\r\n")),
            ("named.pdf", ai8("", "\n")),
            ("named_thumb.pdf", ai8(&ai7(4, 2, &[[255, 0, 0], [0, 255, 0]], &[0xfd, 4, 0, 1, 1, 1, 1]), "\r\n")),
            ("html.pdf", b"<html><body>not a PDF</body></html>".to_vec()),
            ("enc.pdf", Made { encrypted: true, ..Default::default() }.bytes()),
            ("enc_thumb.ai", Made { encrypted: true, thumbnail: thumb, ..Default::default() }.bytes()),
            ("cut.pdf", one[..one.len() / 2].to_vec()),
        ];
        for (name, bytes) in &files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let decode = |k: u64, name: &str| decode_for_test(u64::MAX - 40 - k, &dir.join(name)).0.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|e| panic!("{name}: {e}"));
        for (k, name) in ["two.pdf", "saved.ai"].into_iter().enumerate() {
            match decode(k as u64, name) {
                Decode::Image(d, _) => {
                    assert_eq!((d.full, d.size, d.alpha, d.notes.len(), d.pages), ([200, 100], [200, 100], false, 0, Some(2)), "{name}");
                    assert_eq!(d.all.pixels[70 * 200 + 50], egui::Color32::from_rgb(255, 0, 0), "{name}");
                    assert!(d.part.is_some(), "{name}: not drawn again for its zoom");
                }
                _ => panic!("{name}: not drawn"),
            }
        }
        match decode(2, "old.ai") {
            Decode::Image(d, _) => {
                assert_eq!((d.full, &d.notes), ([4, 2], &vec![tr("inspector.thumbnail_ps")]));
                assert_eq!((d.all.pixels[0], d.all.pixels[4]), (egui::Color32::from_rgb(255, 0, 0), egui::Color32::from_rgb(0, 255, 0)));
                assert!(d.part.is_none(), "drawn again");
            }
            _ => panic!("old.ai: not shown"),
        }
        match decode(3, "enc_thumb.ai") {
            Decode::Image(d, _) => assert_eq!((d.full, &d.notes), ([8, 4], &vec![trf("inspector.thumbnail_for", &[("why", &tr("inspector.thumbnail_encrypted"))])])),
            _ => panic!("enc_thumb.ai: its thumbnail not shown"),
        }
        // Not named as an Illustrator file: said to be PostScript.
        match decode(10, "named_thumb.pdf") {
            Decode::Image(d, _) => assert_eq!((d.full, &d.notes), ([4, 2], &vec![tr("inspector.thumbnail_postscript")])),
            _ => panic!("named_thumb.pdf: not shown"),
        }
        let why = [
            ("bare.ai", "inspector.ps_no_thumbnail"),
            ("named.pdf", "inspector.postscript_no_thumbnail"),
            ("html.pdf", "inspector.not_pdf"),
            ("enc.pdf", "inspector.pdf_encrypted"),
            ("cut.pdf", "inspector.pdf_broken"),
        ];
        for (k, (name, key)) in why.into_iter().enumerate() {
            match decode(4 + k as u64, name) {
                Decode::NotDrawn(said, _) => assert_eq!(said, tr(key), "{name}"),
                _ => panic!("{name}: not said why"),
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A Photoshop file shows the image it holds merged, drawn again for
    /// its zoom, in color or in gray, transparent as it is, saying what it is
    /// shown as (a duotone in gray, CMYK without a profile). Saved without
    /// it, of channels that are no colors, or broken, it shows the thumbnail
    /// it holds, saying why; without one, why it is not shown. What it is is
    /// told by its first bytes (#636).
    #[test]
    fn a_photoshop_file_is_shown_as_its_image_merged_or_its_thumbnail() {
        use super::{decode_for_test, Decode};
        use crate::i18n::{tr, trf};
        use crate::psd::tests::{jpeg, plane8, Made};
        use std::time::Duration;
        let dir = std::env::temp_dir().join(format!("filer_insp_psd_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let color = |w, h| vec![plane8(w, h, |_, _| 200), plane8(w, h, |_, _| 100), plane8(w, h, |_, _| 50)];
        let a = Made { size: [20, 10], channels: color(20, 10), ..Default::default() };
        let thumb = Some((jpeg(16, 9), 1036));
        let with_thumb = Made { thumb: thumb.clone(), ..a.clone() }.bytes();
        let mut png = Vec::new();
        image::DynamicImage::new_rgb8(2, 2).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let mut clear = color(4, 2);
        clear.push(plane8(4, 2, |x, _| if x == 0 { 0 } else { 255 }));
        let files: Vec<(&str, Vec<u8>)> = vec![
            ("a.psd", a.bytes()),
            ("clear.psb", Made { psb: true, size: [4, 2], channels: clear, layers: Some(-2), ..Default::default() }.bytes()),
            ("gray.psd", Made { mode: 1, size: [3, 3], channels: vec![plane8(3, 3, |_, _| 90)], ..Default::default() }.bytes()),
            ("duo.psd", Made { mode: 8, size: [3, 3], channels: vec![plane8(3, 3, |_, _| 90)], ..Default::default() }.bytes()),
            ("cmyk.psd", Made { mode: 4, size: [3, 3], channels: vec![plane8(3, 3, |_, _| 255); 4], ..Default::default() }.bytes()),
            ("off.psd", Made { merged: Some(false), thumb: thumb.clone(), ..a.clone() }.bytes()),
            ("multi.psd", Made { mode: 7, thumb: thumb.clone(), ..a.clone() }.bytes()),
            ("cut_thumb.psd", with_thumb[..with_thumb.len() - 10].to_vec()),
            ("off_bare.psd", Made { merged: Some(false), ..a.clone() }.bytes()),
            ("multi_bare.psd", Made { mode: 7, ..a.clone() }.bytes()),
            ("unknown.psd", Made { packing: 9, ..a.clone() }.bytes()),
            ("png.psd", png),
            ("cut.psd", a.bytes()[..40].to_vec()),
        ];
        for (name, bytes) in &files {
            std::fs::write(dir.join(name), bytes).unwrap();
        }
        let decode = |k: u64, name: &str| decode_for_test(u64::MAX - 80 - k, &dir.join(name)).0.recv_timeout(Duration::from_secs(20)).unwrap_or_else(|e| panic!("{name}: {e}"));
        let drawn = |k: u64, name: &str| match decode(k, name) {
            Decode::Image(d, _) => d,
            _ => panic!("{name}: not shown"),
        };
        let d = drawn(0, "a.psd");
        assert_eq!((d.full, d.size, d.alpha, d.color, d.notes.len(), d.pages), ([20, 10], [20, 10], false, true, 0, None));
        assert_eq!(d.all.pixels[5 * 20 + 7], egui::Color32::from_rgb(200, 100, 50));
        assert!(d.part.is_some(), "not drawn again for its zoom");
        let d = drawn(1, "clear.psb");
        assert!(d.alpha && d.color, "not transparent");
        assert_eq!(d.rgba.as_ref().map(|p| (p[3], p[7])), Some((0, 255)));
        let d = drawn(2, "gray.psd");
        assert!(!d.color && d.notes.is_empty(), "{:?}", d.notes);
        assert_eq!(drawn(3, "duo.psd").notes, vec![tr("inspector.psd_duotone")]);
        assert_eq!(drawn(4, "cmyk.psd").notes, vec![tr("inspector.psd_cmyk_no_profile")]);
        for (k, (name, why)) in [("off.psd", "inspector.thumbnail_not_merged"), ("multi.psd", "inspector.thumbnail_multichannel"), ("cut_thumb.psd", "inspector.thumbnail_psd_broken")].into_iter().enumerate() {
            let d = drawn(5 + k as u64, name);
            assert_eq!((d.full, &d.notes), ([16, 9], &vec![trf("inspector.thumbnail_for", &[("why", &tr(why))])]), "{name}");
            assert!(d.part.is_none(), "{name}: drawn again");
        }
        let why = [
            ("off_bare.psd", "inspector.psd_not_merged"),
            ("multi_bare.psd", "inspector.psd_multichannel"),
            ("unknown.psd", "inspector.psd_unknown"),
            ("png.psd", "inspector.not_psd"),
            ("cut.psd", "inspector.psd_broken"),
        ];
        for (k, (name, key)) in why.into_iter().enumerate() {
            match decode(10 + k as u64, name) {
                Decode::NotDrawn(said, _) => assert_eq!(said, tr(key), "{name}"),
                _ => panic!("{name}: not said why"),
            }
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// A PDF not drawn for want of a worker, or as FileR was updated, shows
    /// the thumbnail it holds, saying why it is not drawn (#615, the third
    /// review's 8).
    #[test]
    fn a_thumbnail_shown_says_why_its_pdf_is_not_drawn() {
        use super::{failed_pdf, Decode, DecodeJob, Shown};
        use crate::i18n::{tr, trf};
        use crate::pdf::tests::{jpeg, Made};
        use crate::render::Failure;
        crate::i18n::init(None);
        let head = Made { thumbnail: Some(jpeg(8, 4, [0, 0, 255])), ..Default::default() }.bytes();
        let view = crate::render::View { scale: 1.0, fit: None, part: None, cap: crate::render::PIXEL_CAP };
        let (tx, _rx) = std::sync::mpsc::channel();
        let wanted = std::sync::Arc::new(());
        let job = DecodeJob { serial: 0, path: "a.pdf".into(), max_side: 4096, shown: Shown::Document(view), on: [true; 4], memory: crate::render::MEMORY, page: 0, tx, ctx: egui::Context::default(), wanted: std::sync::Arc::downgrade(&wanted) };
        let notes = |why: Failure| match failed_pdf(&job, Some(&head), &why) {
            Decode::Image(d, _) => d.notes.clone(),
            _ => panic!("{why:?}: its thumbnail not shown"),
        };
        let said = notes(Failure::NoWorker("access is denied".into())).join("  ");
        assert!(said.contains("access is denied"), "{said}");
        assert_eq!(notes(Failure::OtherVersion), vec![trf("inspector.thumbnail_for", &[("why", &tr("inspector.thumbnail_after_restart"))])]);
    }

    /// A PDF not drawn with the memory given (its worker refused memory,
    /// what it drew lacking what it was refused) is not shown: the
    /// thumbnail it holds is, saying the memory was not enough; without
    /// one, why, and where to give more. Either tells the memory it was
    /// short of, to be read again with more; another failure does not
    /// (#623).
    #[test]
    fn a_pdf_short_of_memory_shows_its_thumbnail_or_says_why() {
        use super::{failed_pdf, Decode, DecodeJob, Shown};
        use crate::i18n::trf;
        use crate::pdf::tests::{jpeg, Made};
        use crate::render::Failure;
        crate::i18n::init(None);
        let with = Made { thumbnail: Some(jpeg(8, 4, [0, 0, 255])), ..Default::default() }.bytes();
        let without = Made::default().bytes();
        let view = crate::render::View { scale: 1.0, fit: None, part: None, cap: crate::render::PIXEL_CAP };
        let (tx, _rx) = std::sync::mpsc::channel();
        let wanted = std::sync::Arc::new(());
        let job = DecodeJob { serial: 0, path: "a.pdf".into(), max_side: 4096, shown: Shown::Document(view), on: [true; 4], memory: 2 << 30, page: 0, tx, ctx: egui::Context::default(), wanted: std::sync::Arc::downgrade(&wanted) };
        match failed_pdf(&job, Some(&with), &Failure::OutOfMemory) {
            Decode::Image(d, _) => {
                let short = trf("inspector.thumbnail_out_of_memory", &[("limit", &"2 GiB")]);
                assert_eq!(d.notes, vec![trf("inspector.thumbnail_for", &[("why", &short)])]);
                assert_eq!((d.full, d.short_of), ([8, 4], Some(2 << 30)));
            }
            _ => panic!("its thumbnail not shown"),
        }
        match failed_pdf(&job, Some(&without), &Failure::OutOfMemory) {
            Decode::NotDrawn(said, short_of) => assert_eq!((said, short_of), (trf("inspector.picture_out_of_memory", &[("limit", &"2 GiB")]), Some(2 << 30))),
            _ => panic!("not said why"),
        }
        assert!(matches!(failed_pdf(&job, Some(&without), &Failure::TooSlow), Decode::NotDrawn(_, None)), "taken for short of memory");
        assert!(matches!(failed_pdf(&job, Some(&with), &Failure::TooHeavy), Decode::Image(d, _) if d.short_of.is_none()), "taken for short of memory");
    }

    /// Given more memory than the picture shown was short of, the
    /// inspector reads it again; given less, or the same, it does not. A
    /// drawing at a zoom short of it is asked again; one that failed
    /// otherwise is not. The memory is taken within the options' bounds
    /// (#623).
    #[test]
    fn more_memory_reads_again_what_was_short_of_it() {
        let mut i = super::Inspector::new(false);
        i.path = Some("a.pdf".into());
        i.short_of = Some(1 << 30);
        i.set_preview_memory(1024);
        assert!(!i.read_again, "the same");
        i.set_preview_memory(512);
        assert!(!i.read_again, "less");
        i.set_preview_memory(2048);
        assert!(i.read_again && i.short_of.is_none(), "more");
        i.redraw_failed = Some((2.0, "short".into(), Some(2 << 30)));
        i.set_preview_memory(4096);
        assert!(i.redraw_failed.is_none(), "a drawing at a zoom not asked again");
        i.redraw_failed = Some((2.0, "too slow".into(), None));
        i.set_preview_memory(8192);
        assert!(i.redraw_failed.is_some(), "one failed otherwise asked again");
        i.set_preview_memory(1);
        assert_eq!(i.memory, 512 << 20);
        i.set_preview_memory(u32::MAX);
        assert_eq!(i.memory, 16 << 30);
        // Short of less than it has now (raised again while it was read
        // with less), it is read again, the memory staying the same.
        i.set_preview_memory(4096);
        i.read_again = false;
        i.short_of = Some(2 << 30);
        i.set_preview_memory(4096);
        assert!(i.read_again && i.short_of.is_none(), "short of 2 GiB, given 4 GiB: not read again");
        // Being read with less, it is asked again with more; with as much,
        // or as an image not drawn, it is not.
        for (asked, more) in [(2usize << 30, true), (4 << 30, false), (usize::MAX, false)] {
            i.read_again = false;
            let (_tx, rx) = std::sync::mpsc::channel();
            i.image_rx = Some((rx, std::sync::Arc::new(()), u64::MAX));
            i.asked_memory = asked;
            i.set_preview_memory(4096);
            assert_eq!((i.read_again, i.image_rx.is_none()), (more, more), "asked with {asked}");
        }
        // Drawn again with less, it is asked again (by `redraw`).
        for (asked, more) in [(2usize << 30, true), (4 << 30, false)] {
            let (_tx, rx) = std::sync::mpsc::channel();
            let view = crate::render::View { scale: 2.0, fit: None, part: None, cap: crate::render::PIXEL_CAP };
            i.redraw_rx = Some((rx, std::sync::Arc::new(()), u64::MAX, view));
            i.redraw_memory = asked;
            i.set_preview_memory(4096);
            assert_eq!(i.redraw_rx.is_none(), more, "drawn again with {asked}");
        }
    }

    /// A PDF drawn on a drive ends the workers of the other drives' PDFs not
    /// drawing (each may take up to the memory given): no more of
    /// them are kept than draw (#615, the fourth review's 5). The drives
    /// are folders taken for drives of their own (`render::own_drives`),
    /// drawn by painters of their own (not those of the other tests).
    #[test]
    fn a_pdf_drawn_on_a_drive_ends_the_idle_workers_of_the_others() {
        use super::{Decode, DecodeJob, PaintSource, Painters, Shown};
        use crate::pdf::tests::Made;
        use std::time::Duration;
        use windows_sys::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
        use windows_sys::Win32::System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE};
        let dir = std::env::temp_dir().join(format!("filer_insp_pdf_idle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let drives = ["one", "two"].map(|d| dir.join(d));
        for drive in &drives {
            std::fs::create_dir_all(drive).unwrap();
            std::fs::write(drive.join("a.pdf"), Made::default().bytes()).unwrap();
            crate::render::own_drives().lock().unwrap().push(drive.clone());
        }
        let painters: &'static Painters = Box::leak(Box::new(Painters { lanes: Default::default() }));
        let draw = |k: u64, drive: &std::path::Path| {
            let path = drive.join("a.pdf");
            let file = std::fs::File::open(&path).unwrap();
            let doc = crate::render::Doc::of_file(crate::render::Kind::Pdf, path.clone(), &file, 0).unwrap();
            let view = crate::render::View { scale: 1.0, fit: None, part: None, cap: crate::render::PIXEL_CAP };
            let (tx, rx) = std::sync::mpsc::channel();
            let wanted = std::sync::Arc::new(());
            let job = DecodeJob { serial: k, path, max_side: 4096, shown: Shown::Document(view), on: [true; 4], memory: crate::render::MEMORY, page: 0, tx, ctx: egui::Context::default(), wanted: std::sync::Arc::downgrade(&wanted) };
            painters.ask(k, job, PaintSource::Pdf(doc, Vec::new()));
            assert!(matches!(rx.recv_timeout(Duration::from_secs(20)), Ok(Decode::Image(..))), "{}: not drawn", drive.display());
        };
        let lane = crate::render::drive_of(&drives[0].join("a.pdf"));
        draw(1, &drives[0]);
        let pid = painters.pid(&lane).expect("no worker");
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        assert!(!process.is_null(), "{}", std::io::Error::last_os_error());
        draw(2, &drives[1]);
        assert_eq!(painters.pid(&lane), None, "kept");
        let ended = unsafe { WaitForSingleObject(process, 10_000) } == WAIT_OBJECT_0;
        unsafe { CloseHandle(process) };
        assert!(ended, "not ended");
        painters.stop();
        crate::render::own_drives().lock().unwrap().retain(|d| !d.starts_with(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A PDF on a drive slow to answer holds up that drive's only: an SVG,
    /// and a PDF on another drive, are drawn while it has not answered
    /// (#615, the third review's 2). The drives are folders taken for
    /// drives of their own (`render::own_drives`).
    #[test]
    fn a_pdf_on_a_slow_drive_holds_up_no_other_drive() {
        use super::{decode_for_test, Decode};
        use crate::pdf::tests::Made;
        use std::time::{Duration, Instant};
        let dir = std::env::temp_dir().join(format!("filer_insp_pdf_lanes_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let [slow_drive, quick_drive] = ["slow", "quick"].map(|d| dir.join(d));
        let pdf = Made::default().bytes();
        for drive in [&slow_drive, &quick_drive] {
            std::fs::create_dir_all(drive).unwrap();
            std::fs::write(drive.join("a.pdf"), &pdf).unwrap();
            crate::render::own_drives().lock().unwrap().push(drive.clone());
        }
        std::fs::write(dir.join("a.svg"), "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'><rect width='30' height='20' fill='#f00'/></svg>").unwrap();
        let slow = slow_drive.join("a.pdf");
        // Its drive answers once the test is over (or in a minute).
        crate::render::slow_feeds().lock().unwrap().push((slow.clone(), Duration::from_secs(60)));
        let slowed = || crate::render::slowed().lock().unwrap().iter().any(|(p, _)| *p == slow);
        let (_slow_rx, slow_wanted) = decode_for_test(u64::MAX - 70, &slow);
        let start = Instant::now();
        while !slowed() && start.elapsed() < Duration::from_secs(30) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(slowed(), "the slow PDF not read");
        let (svg_rx, _svg) = decode_for_test(u64::MAX - 71, &dir.join("a.svg"));
        let (pdf_rx, _pdf) = decode_for_test(u64::MAX - 72, &quick_drive.join("a.pdf"));
        for (what, rx) in [("the SVG", svg_rx), ("the PDF", pdf_rx)] {
            match rx.recv_timeout(Duration::from_secs(30)) {
                Ok(Decode::Image(..)) => {}
                _ => panic!("{what} not drawn"),
            }
        }
        drop(slow_wanted);
        crate::render::slow_feeds().lock().unwrap().retain(|(p, _)| *p != slow);
        crate::render::own_drives().lock().unwrap().retain(|d| !d.starts_with(&dir));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
