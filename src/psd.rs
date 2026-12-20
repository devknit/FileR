//! Photoshop's files (PSD, and PSB, its large documents) drawn into pixels
//! for the inspector (#636).
//!
//! What is drawn is the image a file holds merged (its image data), as
//! Photoshop saves it with "Maximize PSD and PSB File Compatibility": its
//! layers are not merged by FileR (their blending, effects, adjustments and
//! smart objects are Photoshop's). A file saved without it holds no such
//! image (its version info says so): the thumbnail it holds is shown in its
//! place, read by FileR (`thumbnail`). Read as Adobe's specification of the
//! format (Adobe Photoshop File Formats Specification) says, by FileR's own
//! code.
//!
//! FileR reads the head of the file (`Head::read`) to tell what it holds; a
//! worker process (`render`) draws it, its bytes served by FileR as it reads
//! them (as a PDF's, see `render::fetch`). The image is stored a channel
//! after another, row after row: of each channel, the worker reads only the
//! rows of the part it draws, and adds each row up into the pixels it falls
//! in as it reads it. Neither holds the image whole: the worker takes the
//! memory of the pixels it draws, however large the file (its layers, most
//! of it, are not read at all).

use crate::render::{Flaw, Placed};
use std::io::{self, Read, Seek, SeekFrom};

/// The color modes (as the header numbers them).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Bitmap,
    Gray,
    Indexed,
    Rgb,
    Cmyk,
    Multichannel,
    Duotone,
    Lab,
}

impl Mode {
    fn of(n: u16) -> Option<Mode> {
        Some(match n {
            0 => Mode::Bitmap,
            1 => Mode::Gray,
            2 => Mode::Indexed,
            3 => Mode::Rgb,
            4 => Mode::Cmyk,
            7 => Mode::Multichannel,
            8 => Mode::Duotone,
            9 => Mode::Lab,
            _ => return None,
        })
    }

    /// The channels its colors take: the one after them, if any, may be
    /// the transparency of the image merged.
    fn colors(self) -> u16 {
        match self {
            Mode::Rgb | Mode::Lab => 3,
            Mode::Cmyk => 4,
            _ => 1,
        }
    }

    /// Whether it is shown in color (else in gray).
    pub fn color(self) -> bool {
        !matches!(self, Mode::Bitmap | Mode::Gray | Mode::Duotone)
    }
}

/// How the rows of the image data are stored (its compression).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Packing {
    Raw,
    /// PackBits, each row on its own.
    Rle,
    /// One zlib stream of every row, of every channel; each row predicted
    /// from its start (the differences stored) if `true`.
    Zip(bool),
}

impl Packing {
    fn of(n: u16) -> Option<Packing> {
        Some(match n {
            0 => Packing::Raw,
            1 => Packing::Rle,
            2 => Packing::Zip(false),
            3 => Packing::Zip(true),
            _ => return None,
        })
    }
}

/// The thumbnail a file holds: where its JPEG is, its length, and whether
/// its colors are in the order Photoshop 4 wrote them (blue first).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Thumb {
    at: u64,
    len: u32,
    bgr: bool,
}

/// What the start of a file (up to its image data) says of it.
#[derive(Debug)]
pub struct Head {
    /// A large document (PSB): some lengths are of 8 bytes, the rows'
    /// lengths of 4.
    psb: bool,
    channels: u16,
    /// Its width and height, in pixels.
    pub size: [u32; 2],
    pub depth: u16,
    pub mode: Mode,
    /// The colors of an indexed image: 256 reds, 256 greens, 256 blues.
    palette: Option<Box<[u8; 768]>>,
    /// The color of an indexed image that is transparent.
    transparent: Option<u8>,
    /// Where its ICC profile is, and its length.
    icc: Option<(u64, u32)>,
    pub thumb: Option<Thumb>,
    /// It holds the image merged: its version info says so (one without it,
    /// older than Photoshop 6, holds it).
    pub merged: bool,
    /// The channel after its colors is the transparency of the image
    /// merged (its layers count said negative, or it says it saved it).
    pub alpha: bool,
    packing: Option<Packing>,
    /// Where its image data is (after its compression).
    data: u64,
}

/// Why a file's image is not drawn, though it is one of Photoshop's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Undrawn {
    /// Saved without its image merged ("Maximize Compatibility" off).
    NotMerged,
    /// Of channels that are no colors (as Photoshop shows them, ink by ink).
    Multichannel,
    /// Of a mode, a depth or a compression FileR does not draw (nor
    /// Photoshop saves: a CMYK image of 32 bits).
    Unknown,
}

/// The most blocks of image resources, or of tagged data, looked through
/// (a file holds dozens).
const BLOCKS: usize = 4096;

/// The longest ICC profile taken (Photoshop's are of a few kilobytes, some
/// CMYK ones of a megabyte or two).
const ICC_LIMIT: u32 = 16 << 20;

/// The largest thumbnail read (Photoshop's are of 160 pixels at most, a few
/// kilobytes).
const THUMB_LIMIT: u32 = 4 << 20;

/// The most pixels across or down a thumbnail is taken with.
const THUMB_SIDE: u32 = 1024;

/// The keys of tagged data whose length is of 8 bytes in a PSB.
const LONG_KEYS: [&[u8; 4]; 13] = [b"LMsk", b"Lr16", b"Lr32", b"Layr", b"Mt16", b"Mt32", b"Mtrn", b"Alph", b"FMsk", b"lnk2", b"FEid", b"FXid", b"PxSD"];

fn broken(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

fn get<const N: usize>(r: &mut impl Read) -> io::Result<[u8; N]> {
    let mut b = [0; N];
    r.read_exact(&mut b)?;
    Ok(b)
}

fn get_u16(r: &mut impl Read) -> io::Result<u16> {
    get(r).map(u16::from_be_bytes)
}

fn get_u32(r: &mut impl Read) -> io::Result<u32> {
    get(r).map(u32::from_be_bytes)
}

/// A length of 4 bytes, or of 8 if `long`.
fn get_len(r: &mut impl Read, long: bool) -> io::Result<u64> {
    if long {
        get(r).map(u64::from_be_bytes)
    } else {
        get_u32(r).map(u64::from)
    }
}

/// `at` + `n`, within `end`.
fn within(at: u64, n: u64, end: u64) -> io::Result<u64> {
    at.checked_add(n).filter(|&e| e <= end).ok_or_else(|| broken("past its end"))
}

impl Head {
    /// Reads the head of the file `r` of `len` bytes: none (`InvalidData`)
    /// if it is not one of Photoshop's, or broken.
    pub fn read(r: &mut (impl Read + Seek), len: u64) -> io::Result<Head> {
        r.seek(SeekFrom::Start(0))?;
        let h: [u8; 26] = get(r)?;
        let be16 = |i: usize| u16::from_be_bytes([h[i], h[i + 1]]);
        let be32 = |i: usize| u32::from_be_bytes([h[i], h[i + 1], h[i + 2], h[i + 3]]);
        if &h[..4] != b"8BPS" {
            return Err(broken("not a Photoshop file"));
        }
        let psb = match be16(4) {
            1 => false,
            2 => true,
            _ => return Err(broken("version")),
        };
        let (channels, height, width, depth) = (be16(12), be32(14), be32(18), be16(22));
        let mode = Mode::of(be16(24)).ok_or_else(|| broken("mode"))?;
        let most = if psb { 300_000 } else { 30_000 };
        if !(1..=56).contains(&channels) || !(1..=most).contains(&width) || !(1..=most).contains(&height) || ![1, 8, 16, 32].contains(&depth) {
            return Err(broken("header"));
        }
        // The color mode data: an indexed image's colors.
        let modes = u64::from(get_u32(r)?);
        let resources = within(30, modes, len)?;
        let palette = match mode {
            Mode::Indexed if modes >= 768 => Some(Box::new(get::<768>(r)?)),
            _ => None,
        };
        r.seek(SeekFrom::Start(resources))?;
        let res_len = u64::from(get_u32(r)?);
        let res_end = within(resources + 4, res_len, len)?;
        let mut head = Head { psb, channels, size: [width, height], depth, mode, palette, transparent: None, icc: None, thumb: None, merged: true, alpha: false, packing: None, data: 0 };
        head.read_resources(r, resources + 4, res_end)?;
        // The layers and masks: only whether the image merged is
        // transparent is read of them.
        r.seek(SeekFrom::Start(res_end))?;
        let lm_len = get_len(r, psb)?;
        let lm_start = res_end + if psb { 8 } else { 4 };
        let lm_end = within(lm_start, lm_len, len)?;
        if lm_len > 0 {
            head.read_layers(r, lm_start, lm_end)?;
        }
        r.seek(SeekFrom::Start(lm_end))?;
        head.packing = match lm_end + 2 <= len {
            true => Packing::of(get_u16(r)?),
            false => None,
        };
        head.data = lm_end + 2;
        Ok(head)
    }

    /// Reads the image resources from `at` to `end`: the thumbnail, the ICC
    /// profile, the version info, an indexed image's transparent color.
    fn read_resources(&mut self, r: &mut (impl Read + Seek), mut at: u64, end: u64) -> io::Result<()> {
        for _ in 0..BLOCKS {
            if at + 12 > end {
                break;
            }
            r.seek(SeekFrom::Start(at))?;
            // Its signature (8BIM), its id, its name (a Pascal string,
            // padded to an even length), its length, its data (padded so).
            let b: [u8; 7] = get(r)?;
            let id = u16::from_be_bytes([b[4], b[5]]);
            let name = (u64::from(b[6]) + 2) & !1;
            r.seek(SeekFrom::Start(at + 6 + name))?;
            let size = get_u32(r)?;
            let data = at + 10 + name;
            if within(data, u64::from(size), end).is_err() {
                break;
            }
            match id {
                // A JPEG (format 1), after 28 bytes of what it is; 1036
                // takes the place of 1033 (Photoshop 4's, blue first).
                1033 | 1036 if size > 28 && (id == 1036 || self.thumb.is_none()) => {
                    if get_u32(r)? == 1 {
                        self.thumb = Some(Thumb { at: data + 28, len: size - 28, bgr: id == 1033 });
                    }
                }
                1039 if size > 0 => self.icc = Some((data, size)),
                // Its version (4 bytes), then whether it holds the image merged.
                1057 if size >= 5 => {
                    let v: [u8; 5] = get(r)?;
                    self.merged = v[4] != 0;
                }
                1047 if size >= 2 => self.transparent = u8::try_from(get_u16(r)?).ok(),
                _ => {}
            }
            at = data + u64::from(size) + u64::from(size & 1);
        }
        Ok(())
    }

    /// Reads of the layers and masks (from `start` to `end`) whether the
    /// image merged is transparent: the layers counted negative (in the
    /// layers info, or in that of 16 or 32 bits, `Lr16` / `Lr32`), or
    /// tagged data saying so (`Mtrn`, `Mt16`, `Mt32`).
    fn read_layers(&mut self, r: &mut (impl Read + Seek), start: u64, end: u64) -> io::Result<()> {
        let psb = self.psb;
        r.seek(SeekFrom::Start(start))?;
        let li_len = get_len(r, psb)?;
        let li_start = start + if psb { 8 } else { 4 };
        let Ok(li_end) = within(li_start, li_len, end) else { return Ok(()) };
        if li_len >= 2 {
            self.alpha |= (get_u16(r)? as i16) < 0;
        }
        // The global layer mask info, then tagged data to the end.
        let mut at = li_end;
        if at + 4 <= end {
            r.seek(SeekFrom::Start(at))?;
            let n = u64::from(get_u32(r)?);
            at = match within(at + 4, n, end) {
                Ok(at) => at,
                Err(_) => return Ok(()),
            };
        }
        for _ in 0..BLOCKS {
            // Some writers pad each to 4 bytes, the length not saying so.
            let Some(sig) = signature_near(r, at, end)? else { break };
            r.seek(SeekFrom::Start(sig + 4))?;
            let key: [u8; 4] = get(r)?;
            let long = psb && LONG_KEYS.contains(&&key);
            let size = get_len(r, long)?;
            let data = sig + 8 + if long { 8 } else { 4 };
            let Ok(next) = within(data, size, end) else { break };
            match &key {
                b"Lr16" | b"Lr32" if size >= 2 => {
                    // The layers info, with its length or without (as it
                    // is said, or as some write it).
                    let first: [u8; 2] = get(r)?;
                    let count = if size >= 6 {
                        let rest: [u8; 2] = get(r)?;
                        let n = u64::from(u32::from_be_bytes([first[0], first[1], rest[0], rest[1]]));
                        if n + 4 <= size && n + 4 + 3 >= size {
                            get_u16(r)? as i16
                        } else {
                            i16::from_be_bytes(first)
                        }
                    } else {
                        i16::from_be_bytes(first)
                    };
                    self.alpha |= count < 0;
                }
                b"Mtrn" | b"Mt16" | b"Mt32" => self.alpha = true,
                _ => {}
            }
            at = next;
        }
        Ok(())
    }

    /// Why its image is not drawn, if it is not.
    pub fn undrawn(&self) -> Option<Undrawn> {
        if !self.merged {
            return Some(Undrawn::NotMerged);
        }
        if self.mode == Mode::Multichannel {
            return Some(Undrawn::Multichannel);
        }
        let depths: &[u16] = match self.mode {
            Mode::Bitmap => &[1],
            Mode::Indexed => &[8],
            Mode::Rgb | Mode::Gray | Mode::Duotone => &[8, 16, 32],
            _ => &[8, 16],
        };
        let packing = match self.packing {
            Some(Packing::Zip(true)) => self.depth != 1,
            Some(_) => true,
            None => false,
        };
        (!depths.contains(&self.depth) || self.channels < self.mode.colors() || !packing).then_some(Undrawn::Unknown)
    }

    /// Whether it holds an ICC profile (CMYK is drawn with Windows' own
    /// without one).
    pub fn has_icc(&self) -> bool {
        self.icc.is_some()
    }

    /// Whether the image drawn is transparent (of its own channel, or an
    /// indexed image's color).
    pub fn has_alpha(&self) -> bool {
        self.used() > self.mode.colors() || (self.mode == Mode::Indexed && self.transparent.is_some())
    }

    /// The channels drawn: its colors, and its transparency (an indexed
    /// image's is one of its colors).
    fn used(&self) -> u16 {
        let colors = self.mode.colors();
        let alpha = self.alpha && self.channels > colors && !matches!(self.mode, Mode::Indexed | Mode::Bitmap);
        colors + u16::from(alpha)
    }

    /// The bytes of a row of a channel.
    fn row_bytes(&self) -> usize {
        (self.size[0] as usize * usize::from(self.depth)).div_ceil(8)
    }
}

/// Where tagged data starts at `at` (`8BIM` or `8B64`), or up to 3 bytes
/// after: none past `end`, or if none does.
fn signature_near(r: &mut (impl Read + Seek), at: u64, end: u64) -> io::Result<Option<u64>> {
    for at in at..at + 4 {
        if at + 12 > end {
            return Ok(None);
        }
        r.seek(SeekFrom::Start(at))?;
        let sig: [u8; 4] = get(r)?;
        if &sig == b"8BIM" || &sig == b"8B64" {
            return Ok(Some(at));
        }
    }
    Ok(None)
}

/// The JPEG of the thumbnail a file holds, read (decoded only if it is
/// shown).
pub struct ThumbRead {
    jpeg: Vec<u8>,
    bgr: bool,
}

/// Reads the thumbnail `head` says the file `r` holds: none if it has
/// none, or it is longer than `THUMB_LIMIT`. Read by FileR.
pub fn read_thumbnail(r: &mut (impl Read + Seek), head: &Head) -> Option<ThumbRead> {
    let t = head.thumb.filter(|t| t.len <= THUMB_LIMIT)?;
    r.seek(SeekFrom::Start(t.at)).ok()?;
    let mut jpeg = vec![0; t.len as usize];
    r.read_exact(&mut jpeg).ok()?;
    Some(ThumbRead { jpeg, bgr: t.bgr })
}

impl ThumbRead {
    /// The thumbnail decoded: none if it is not a JPEG of `THUMB_SIDE`
    /// pixels at most.
    pub fn decode(&self) -> Option<image::DynamicImage> {
        let mut reader = image::ImageReader::with_format(io::Cursor::new(&self.jpeg), image::ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(THUMB_SIDE);
        limits.max_image_height = Some(THUMB_SIDE);
        limits.max_alloc = Some(16 << 20);
        reader.limits(limits);
        let img = reader.decode().ok()?;
        if !self.bgr {
            return Some(img);
        }
        let mut rgb = img.into_rgb8();
        for px in rgb.pixels_mut() {
            px.0.swap(0, 2);
        }
        Some(image::DynamicImage::ImageRgb8(rgb))
    }
}

/// A file opened by the worker, to draw the image it holds (again, at
/// other zooms).
pub struct Picture {
    head: Head,
    rows: Rows,
    /// Its ICC profile (a CMYK image's only).
    icc: Option<Vec<u8>>,
    /// The length of its file.
    len: u64,
}

/// Where the rows of the channels drawn are.
enum Rows {
    /// From there, each of `Head::row_bytes`.
    Raw(u64),
    /// Where each channel's rows start, and the length of each row (packed),
    /// channel after channel.
    Rle(Vec<u64>, Vec<u32>),
    /// From there, one stream (predicted, or not).
    Zip(u64, bool),
}

impl Picture {
    /// Reads of the file `r` of `len` bytes what it is drawn from.
    fn read(r: &mut (impl Read + Seek), len: u64) -> Result<Picture, Flaw> {
        let head = Head::read(r, len).map_err(|_| Flaw::Broken)?;
        if head.undrawn().is_some() {
            return Err(Flaw::Broken);
        }
        let h = u64::from(head.size[1]);
        let rows = match head.packing {
            Some(Packing::Raw) => {
                within(head.data, u64::from(head.used()) * h * head.row_bytes() as u64, len).map_err(|_| Flaw::Broken)?;
                Rows::Raw(head.data)
            }
            Some(Packing::Rle) => {
                let (starts, lens) = rle_rows(r, &head, len).map_err(|_| Flaw::Broken)?;
                Rows::Rle(starts, lens)
            }
            Some(Packing::Zip(predicted)) => Rows::Zip(head.data, predicted),
            None => return Err(Flaw::Broken),
        };
        let icc = match (head.mode, head.icc) {
            (Mode::Cmyk, Some((at, n))) if n <= ICC_LIMIT => {
                let mut icc = vec![0; n as usize];
                r.seek(SeekFrom::Start(at)).and_then(|_| r.read_exact(&mut icc)).map_err(|_| Flaw::Broken)?;
                Some(icc)
            }
            _ => None,
        };
        Ok(Picture { head, rows, icc, len })
    }

    /// Its size, in pixels (its units).
    pub fn size(&self) -> [f32; 2] {
        self.head.size.map(|v| v as f32)
    }
}

/// The rows of the channels drawn of a file packed with PackBits: where
/// each channel's start, and their lengths (a table of them comes first,
/// of every row of every channel, of 2 bytes each, of 4 in a PSB).
fn rle_rows(r: &mut (impl Read + Seek), head: &Head, len: u64) -> io::Result<(Vec<u64>, Vec<u32>)> {
    let h = head.size[1] as usize;
    let each = if head.psb { 4 } else { 2 };
    let table = u64::from(head.channels) * h as u64 * each;
    let first = within(head.data, table, len)?;
    let used = usize::from(head.used());
    // PackBits makes a row at most a byte longer for each 128 of it; one
    // packed by another writer badly, twice as long.
    let most = 2 * head.row_bytes() as u64 + 16;
    r.seek(SeekFrom::Start(head.data))?;
    let mut table = io::BufReader::with_capacity(64 << 10, &mut *r);
    let mut lens = Vec::with_capacity(used * h);
    let (mut starts, mut at) = (Vec::with_capacity(used), first);
    for _ in 0..used {
        starts.push(at);
        for _ in 0..h {
            let n = if head.psb { get_u32(&mut table)? } else { u32::from(get_u16(&mut table)?) };
            if u64::from(n) > most {
                return Err(broken("row too long"));
            }
            at += u64::from(n);
            lens.push(n);
        }
    }
    within(at, 0, len)?;
    Ok((starts, lens))
}

/// Opens the file of `len` bytes FileR serves (see `render::fetch`), to
/// draw it. In the worker.
pub fn open(len: u64) -> Result<Picture, Flaw> {
    Picture::read(&mut Fed::new(len), len)
}

/// Draws `pic` as `at` places it: its pixels, RGBA not multiplied by
/// alpha. None if they could not be read. In the worker.
pub fn draw(pic: &Picture, at: &Placed) -> Option<Vec<u8>> {
    draw_from(pic, &mut Fed::new(pic.len), at).ok()
}

/// The file served to the worker, read as `render::fetch` gives it: a
/// little after a seek (the head is read here and there), more and more as
/// it is read on (rows), up to a megabyte at a time.
struct Fed {
    len: u64,
    pos: u64,
    buf: Vec<u8>,
    /// Where the bytes in `buf` are from.
    at: u64,
    /// How many are read next (once `buf` is read through).
    next: usize,
}

impl Fed {
    fn new(len: u64) -> Fed {
        Fed { len, pos: 0, buf: Vec::new(), at: 0, next: FED_FIRST }
    }
}

/// The most read at once of the file served.
const FED: usize = 1 << 20;

/// How much is read of it first after a seek.
const FED_FIRST: usize = 64 << 10;

impl Read for Fed {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.pos >= self.len || out.is_empty() {
            return Ok(0);
        }
        if self.pos < self.at || self.pos >= self.at + self.buf.len() as u64 {
            let on = !self.buf.is_empty() && self.pos == self.at + self.buf.len() as u64;
            self.next = if on { (self.next * 2).min(FED) } else { FED_FIRST };
            let want = (self.len - self.pos).min(self.next as u64) as usize;
            self.buf.resize(want, 0);
            let got = crate::render::fetch(self.pos, &mut self.buf)?;
            self.buf.truncate(got);
            self.at = self.pos;
            if got == 0 {
                return Ok(0);
            }
        }
        let from = (self.pos - self.at) as usize;
        let n = out.len().min(self.buf.len() - from);
        out[..n].copy_from_slice(&self.buf[from..from + n]);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Seek for Fed {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let pos = match to {
            SeekFrom::Start(p) => Some(p),
            SeekFrom::Current(d) => self.pos.checked_add_signed(d),
            SeekFrom::End(d) => self.len.checked_add_signed(d),
        };
        self.pos = pos.ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
        Ok(self.pos)
    }
}

/// The source pixels each of `n` pixels drawn from `from` covers, of a side
/// of `side` pixels drawn at `scale`: smaller, those it covers (added up);
/// larger, the one under its middle.
pub(crate) fn spans(from: u32, n: usize, side: u32, scale: f64) -> Vec<(u32, u32)> {
    let last = f64::from(side) - 1.0;
    (0..n)
        .map(|i| {
            let g = f64::from(from) + i as f64;
            let (a, b) = if scale < 1.0 {
                ((g / scale).floor(), ((g + 1.0) / scale).floor())
            } else {
                let a = ((g + 0.5) / scale).floor();
                (a, a + 1.0)
            };
            let a = a.clamp(0.0, last) as u32;
            (a, (b.min(f64::from(side)) as u32).max(a + 1))
        })
        .collect()
}

/// Reads the rows of the channels drawn, in the order they are stored
/// (channel after channel, row after row), skipping those not drawn.
enum Source<'a, R: Read + Seek> {
    /// Rows found where they are (raw, or packed each on its own): the
    /// channel and the row read next.
    Seek { r: &'a mut R, next: Option<(usize, u32)>, packed: Vec<u8> },
    /// One stream, the rows of every channel read up to the one drawn: how
    /// many were read.
    Zip { z: flate2::read::ZlibDecoder<io::BufReader<&'a mut R>>, read: usize, predicted: bool, scratch: Vec<u8> },
}

impl<'a, R: Read + Seek> Source<'a, R> {
    fn new(pic: &Picture, r: &'a mut R) -> io::Result<Source<'a, R>> {
        Ok(match pic.rows {
            Rows::Zip(at, predicted) => {
                r.seek(SeekFrom::Start(at))?;
                Source::Zip { z: flate2::read::ZlibDecoder::new(io::BufReader::with_capacity(64 << 10, r)), read: 0, predicted, scratch: Vec::new() }
            }
            _ => Source::Seek { r, next: None, packed: Vec::new() },
        })
    }

    /// Reads the row `y` of the channel `c` into `row`: not one before the
    /// last read.
    fn row(&mut self, pic: &Picture, c: usize, y: u32, row: &mut [u8]) -> io::Result<()> {
        let h = pic.head.size[1] as usize;
        let row_bytes = pic.head.row_bytes() as u64;
        match self {
            Source::Seek { r, next, packed } => {
                let first = c * h;
                match (*next, &pic.rows) {
                    (Some((nc, ny)), Rows::Raw(_)) if nc == c && ny <= y => {
                        r.seek(SeekFrom::Current((u64::from(y - ny) * row_bytes) as i64))?;
                    }
                    (Some((nc, ny)), Rows::Rle(_, lens)) if nc == c && ny <= y => {
                        let n: u64 = lens[first + ny as usize..first + y as usize].iter().map(|&n| u64::from(n)).sum();
                        r.seek(SeekFrom::Current(n as i64))?;
                    }
                    (_, Rows::Raw(at)) => {
                        r.seek(SeekFrom::Start(at + (first as u64 + u64::from(y)) * row_bytes))?;
                    }
                    (_, Rows::Rle(starts, lens)) => {
                        let n: u64 = lens[first..first + y as usize].iter().map(|&n| u64::from(n)).sum();
                        r.seek(SeekFrom::Start(starts[c] + n))?;
                    }
                    (_, Rows::Zip(..)) => return Err(broken("not a stream")),
                }
                match &pic.rows {
                    Rows::Rle(_, lens) => {
                        packed.resize(lens[first + y as usize] as usize, 0);
                        r.read_exact(packed)?;
                        unpack(packed, row);
                    }
                    _ => r.read_exact(row)?,
                }
                *next = Some((c, y + 1));
            }
            Source::Zip { z, read, predicted, scratch } => {
                let want = c * h + y as usize;
                if want < *read {
                    return Err(broken("read back"));
                }
                while *read <= want {
                    z.read_exact(row)?;
                    *read += 1;
                }
                if *predicted {
                    unpredict(row, pic.head.depth, scratch);
                }
            }
        }
        Ok(())
    }
}

/// Unpacks a row packed with PackBits into `row`: what it lacks is left
/// black (0), what it has past it is left out.
fn unpack(src: &[u8], row: &mut [u8]) {
    let (mut i, mut o) = (0, 0);
    while i < src.len() && o < row.len() {
        let n = src[i] as i8;
        i += 1;
        if n >= 0 {
            let k = (n as usize + 1).min(src.len() - i).min(row.len() - o);
            row[o..o + k].copy_from_slice(&src[i..i + k]);
            i += n as usize + 1;
            o += k;
        } else if n != -128 && i < src.len() {
            let k = (1 - isize::from(n)) as usize;
            let k = k.min(row.len() - o);
            row[o..o + k].fill(src[i]);
            i += 1;
            o += k;
        }
    }
    row[o..].fill(0);
}

/// Undoes the prediction of a row of `depth` bits of a stream (each value
/// stored as its difference from the one before it): one of 32 bits has
/// its bytes apart (the first of each value, then the second...), the
/// differences taken of them in that order.
fn unpredict(row: &mut [u8], depth: u16, scratch: &mut Vec<u8>) {
    match depth {
        8 => {
            for i in 1..row.len() {
                row[i] = row[i].wrapping_add(row[i - 1]);
            }
        }
        16 => {
            let mut last = 0u16;
            for v in row.chunks_exact_mut(2) {
                last = last.wrapping_add(u16::from_be_bytes([v[0], v[1]]));
                v.copy_from_slice(&last.to_be_bytes());
            }
        }
        32 => {
            for i in 1..row.len() {
                row[i] = row[i].wrapping_add(row[i - 1]);
            }
            let w = row.len() / 4;
            scratch.clear();
            scratch.extend_from_slice(row);
            for x in 0..w {
                for k in 0..4 {
                    row[x * 4 + k] = scratch[k * w + x];
                }
            }
        }
        _ => {}
    }
}

/// The planes a channel's rows are added up into: the colors of an
/// indexed image (and its transparency), or the channel itself.
fn planes_of(head: &Head) -> usize {
    match head.mode {
        Mode::Indexed => 3 + usize::from(head.transparent.is_some()),
        _ => 1,
    }
}

/// The values of the row `row` from `x0` to `x1`, of its plane `plane`:
/// from 0 to 255 (of 32 bits, as they are: light, from 0 to 1).
fn values(head: &Head, row: &[u8], plane: usize, x0: usize, x1: usize, out: &mut Vec<f64>) {
    out.clear();
    match (head.mode, head.depth) {
        (Mode::Indexed, _) => {
            let pal = head.palette.as_deref();
            out.extend(row[x0..x1].iter().map(|&i| match plane {
                3 => f64::from(if Some(i) == head.transparent { 0 } else { 255 }),
                p => f64::from(pal.map_or(i, |pal| pal[p * 256 + usize::from(i)])),
            }));
        }
        (_, 1) => out.extend((x0..x1).map(|x| if row[x >> 3] >> (7 - (x & 7)) & 1 == 1 { 0.0 } else { 255.0 })),
        (_, 8) => out.extend(row[x0..x1].iter().map(|&v| f64::from(v))),
        (_, 16) => out.extend(row[x0 * 2..x1 * 2].chunks_exact(2).map(|v| f64::from(u16::from_be_bytes([v[0], v[1]])) / 257.0)),
        _ => out.extend(row[x0 * 4..x1 * 4].chunks_exact(4).map(|v| {
            let f = f32::from_be_bytes([v[0], v[1], v[2], v[3]]);
            if f.is_finite() {
                f64::from(f).clamp(0.0, 1.0)
            } else {
                0.0
            }
        })),
    }
}

/// Where each plane drawn goes: a byte of each pixel's four (`rgba`), or
/// the fifth plane (`extra`, a CMYK image's transparency).
fn slot_of(head: &Head, channel: usize, plane: usize) -> usize {
    match head.mode {
        Mode::Indexed => plane,
        Mode::Rgb | Mode::Lab => channel,
        Mode::Cmyk => channel,
        // Gray: its transparency in the fourth.
        _ => channel * 3,
    }
}

/// Draws `pic` from the file `r` as `at` places it (see `draw`).
fn draw_from(pic: &Picture, r: &mut (impl Read + Seek), at: &Placed) -> io::Result<Vec<u8>> {
    let head = &pic.head;
    let [w, h] = head.size;
    let scale = f64::from(at.scale);
    let (cw, ch) = (at.size[0] as usize, at.size[1] as usize);
    if cw == 0 || ch == 0 {
        return Err(broken("no pixels"));
    }
    let cols = spans(at.at[0], cw, w, scale);
    let rows = spans(at.at[1], ch, h, scale);
    let (x0, x1) = (cols[0].0 as usize, cols[cw - 1].1 as usize);
    let float = head.depth == 32;
    let colors = usize::from(head.mode.colors());
    let mut rgba = vec![0u8; cw * ch * 4];
    // A CMYK image's transparency (its four bytes are its inks).
    let mut extra = (head.mode == Mode::Cmyk && head.used() > 4).then(|| vec![0u8; cw * ch]);
    let mut source = Source::new(pic, r)?;
    let mut row = vec![0u8; head.row_bytes()];
    let mut vals = Vec::new();
    let planes = planes_of(head);
    for c in 0..usize::from(head.used()) {
        // Of each plane, the sums of the row read from its first pixel
        // drawn: what a pixel drawn covers of it is told by two of them.
        let mut prefix = vec![vec![0.0f64; x1 - x0 + 1]; planes];
        let mut acc = vec![vec![0.0f64; cw]; planes];
        let mut last: Option<u32> = None;
        for (y, &(ya, yb)) in rows.iter().enumerate() {
            acc.iter_mut().for_each(|a| a.fill(0.0));
            for sy in ya..yb {
                if last != Some(sy) {
                    source.row(pic, c, sy, &mut row)?;
                    last = Some(sy);
                    for (p, pre) in prefix.iter_mut().enumerate() {
                        values(head, &row, p, x0, x1, &mut vals);
                        let mut sum = 0.0;
                        for (i, v) in vals.iter().enumerate() {
                            pre[i] = sum;
                            sum += v;
                        }
                        pre[vals.len()] = sum;
                    }
                }
                for (a, pre) in acc.iter_mut().zip(&prefix) {
                    for (x, &(a0, a1)) in cols.iter().enumerate() {
                        a[x] += pre[a1 as usize - x0] - pre[a0 as usize - x0];
                    }
                }
            }
            let rows_in = f64::from(yb - ya);
            for (p, a) in acc.iter().enumerate() {
                let alpha = if head.mode == Mode::Indexed { p == 3 } else { c >= colors };
                let slot = slot_of(head, c, p);
                for (x, &(a0, a1)) in cols.iter().enumerate() {
                    let v = a[x] / (rows_in * f64::from(a1 - a0));
                    let v = match (float, alpha) {
                        (true, false) => srgb(v),
                        (true, true) => v * 255.0,
                        _ => v,
                    };
                    let v = v.round().clamp(0.0, 255.0) as u8;
                    match (&mut extra, slot) {
                        (Some(e), 4) => e[y * cw + x] = v,
                        _ => rgba[(y * cw + x) * 4 + slot.min(3)] = v,
                    }
                }
            }
        }
    }
    finish(pic, &mut rgba, extra.as_deref());
    Ok(rgba)
}

/// Light (from 0 to 1) as sRGB shows it, from 0 to 255.
fn srgb(v: f64) -> f64 {
    let v = v.clamp(0.0, 1.0);
    255.0 * if v <= 0.0031308 { v * 12.92 } else { 1.055 * v.powf(1.0 / 2.4) - 0.055 }
}

/// A value of the image merged on white, with the transparency `a` (from 0
/// to 255), as it is without it: Photoshop saves it on white (`white` of
/// the channel).
fn unmatte(v: u8, a: u8, white: f64) -> u8 {
    if a == 0 {
        return 0;
    }
    let a = f64::from(a) / 255.0;
    ((f64::from(v) - white * (1.0 - a)) / a).round().clamp(0.0, 255.0) as u8
}

/// Turns the planes drawn into RGBA: their colors into RGB, their
/// transparency into alpha (opaque without one).
fn finish(pic: &Picture, rgba: &mut [u8], extra: Option<&[u8]>) {
    let head = &pic.head;
    let alpha = head.used() > head.mode.colors();
    match head.mode {
        Mode::Rgb => {
            for px in rgba.chunks_exact_mut(4) {
                if alpha {
                    for k in 0..3 {
                        px[k] = unmatte(px[k], px[3], 255.0);
                    }
                } else {
                    px[3] = 255;
                }
            }
        }
        Mode::Indexed => {
            if head.transparent.is_none() {
                rgba.chunks_exact_mut(4).for_each(|px| px[3] = 255);
            }
        }
        Mode::Lab => {
            for px in rgba.chunks_exact_mut(4) {
                let (l, a, b) = match alpha {
                    true => (unmatte(px[0], px[3], 255.0), unmatte(px[1], px[3], 128.0), unmatte(px[2], px[3], 128.0)),
                    false => (px[0], px[1], px[2]),
                };
                px[..3].copy_from_slice(&lab(l, a, b));
                if !alpha {
                    px[3] = 255;
                }
            }
        }
        Mode::Cmyk => cmyk(pic.icc.as_deref(), rgba, extra),
        // Gray (bitmap, duotone): its value in the first byte, its
        // transparency in the fourth.
        _ => {
            for px in rgba.chunks_exact_mut(4) {
                let g = if alpha { unmatte(px[0], px[3], 255.0) } else { px[0] };
                px[..3].fill(g);
                if !alpha {
                    px[3] = 255;
                }
            }
        }
    }
}

/// The sRGB color of the Lab color `l`, `a`, `b` (as Photoshop stores them:
/// lightness from 0 to 255, a and b from 0 to 255 about 128), seen under
/// D50 (as ICC profiles take Lab).
fn lab(l: u8, a: u8, b: u8) -> [u8; 3] {
    let l = f64::from(l) * 100.0 / 255.0;
    let (a, b) = (f64::from(a) - 128.0, f64::from(b) - 128.0);
    let fy = (l + 16.0) / 116.0;
    let (fx, fz) = (fy + a / 500.0, fy - b / 200.0);
    let d = 6.0 / 29.0;
    let inv = |t: f64| if t > d { t * t * t } else { 3.0 * d * d * (t - 4.0 / 29.0) };
    let (x, y, z) = (0.96422 * inv(fx), inv(fy), 0.82521 * inv(fz));
    // XYZ (D50) to linear sRGB, adapted to D65 (Bradford).
    let r = 3.1338561 * x - 1.6168667 * y - 0.4906146 * z;
    let g = -0.9787684 * x + 1.9161415 * y + 0.0334540 * z;
    let bl = 0.0719453 * x - 0.2289914 * y + 1.4052427 * z;
    [r, g, bl].map(|v| srgb(v).round() as u8)
}

/// Turns the inks of a CMYK image (as Photoshop stores them, 255 for none)
/// in the four bytes of each pixel into RGB, with its transparency
/// (`extra`; opaque without): with its ICC profile, else Windows' own CMYK
/// profile (U.S. Web Coated SWOP), by Windows' color management; failing
/// that, as the inks would be if they were pure.
fn cmyk(icc: Option<&[u8]>, rgba: &mut [u8], extra: Option<&[u8]>) {
    if let Some(alpha) = extra {
        for (px, &a) in rgba.chunks_exact_mut(4).zip(alpha) {
            for v in px.iter_mut() {
                *v = unmatte(*v, a, 255.0);
            }
        }
    }
    // Inks, as Windows takes them (255 for all of it).
    rgba.iter_mut().for_each(|v| *v = 255 - *v);
    let turned = icm::cmyk_to_rgb(icc, rgba);
    if turned < rgba.len() {
        for px in rgba[turned..].chunks_exact_mut(4) {
            let k = 255 - u32::from(px[3]);
            for v in &mut px[..3] {
                *v = ((255 - u32::from(*v)) * k / 255) as u8;
            }
        }
    }
    match extra {
        Some(alpha) => rgba.chunks_exact_mut(4).zip(alpha).for_each(|(px, &a)| px[3] = a),
        None => rgba.chunks_exact_mut(4).for_each(|px| px[3] = 255),
    }
}

/// Windows' color management (ICM).
mod icm {
    use windows_sys::Win32::UI::ColorSystem::{
        CloseColorProfile, CreateMultiProfileTransform, DeleteColorTransform, OpenColorProfileW, TranslateBitmapBits, BEST_MODE, BM_BGRTRIPLETS, BM_KYMCQUADS, INTENT_PERCEPTUAL, PROFILE, PROFILE_FILENAME,
        PROFILE_MEMBUFFER, PROFILE_READ,
    };

    /// A profile opened, closed when dropped.
    struct Profile(isize);

    impl Drop for Profile {
        fn drop(&mut self) {
            unsafe { CloseColorProfile(self.0) };
        }
    }

    /// Opens the profile of `bytes`.
    fn of_bytes(bytes: &[u8]) -> Option<Profile> {
        let p = PROFILE { dwType: PROFILE_MEMBUFFER, pProfileData: bytes.as_ptr() as *mut _, cbDataSize: u32::try_from(bytes.len()).ok()? };
        open(&p)
    }

    /// Opens the profile named `name` (in Windows' folder of them).
    fn of_name(name: &str) -> Option<Profile> {
        let mut wide: Vec<u16> = name.encode_utf16().chain([0]).collect();
        let p = PROFILE { dwType: PROFILE_FILENAME, pProfileData: wide.as_mut_ptr() as *mut _, cbDataSize: (wide.len() * 2) as u32 };
        open(&p)
    }

    fn open(p: &PROFILE) -> Option<Profile> {
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, OPEN_EXISTING};
        let h = unsafe { OpenColorProfileW(p, PROFILE_READ, FILE_SHARE_READ, OPEN_EXISTING) };
        (h != 0).then_some(Profile(h))
    }

    /// Turns the CMYK of the four bytes of each pixel of `px` into the RGB
    /// of its first three (sRGB), with the profile of `icc` (else Windows'
    /// CMYK one): how many of its bytes it turned (from the first; none if
    /// it could not).
    pub fn cmyk_to_rgb(icc: Option<&[u8]>, px: &mut [u8]) -> usize {
        let source = icc.and_then(of_bytes).or_else(|| of_name("RSWOP.icm"));
        let (Some(source), Some(srgb)) = (source, of_name("sRGB Color Space Profile.icm")) else { return 0 };
        let profiles = [source.0, srgb.0];
        let intent = [INTENT_PERCEPTUAL];
        let t = unsafe { CreateMultiProfileTransform(profiles.as_ptr(), 2, intent.as_ptr(), 1, BEST_MODE, 0) };
        if t == 0 {
            return 0;
        }
        // A thousand pixels at a time, each into its own: what is turned is
        // not held twice. Its formats are named as their bytes are read
        // from a number (the last first): KYMC is C, M, Y, K in memory,
        // BGR is R, G, B (CMYK would read K first, RGB give B first).
        let mut rgb = vec![0u8; 3 * 1024];
        let mut turned = 0;
        for run in px.chunks_mut(4 * 1024) {
            let n = run.len() / 4;
            let ok = unsafe { TranslateBitmapBits(t, run.as_ptr() as *const _, BM_KYMCQUADS, n as u32, 1, (n * 4) as u32, rgb.as_mut_ptr() as *mut _, BM_BGRTRIPLETS, (n * 3) as u32, None, 0) } != 0;
            if !ok {
                break;
            }
            for (p, c) in run.chunks_exact_mut(4).zip(rgb.chunks_exact(3)) {
                p[..3].copy_from_slice(c);
            }
            turned += run.len();
        }
        unsafe { DeleteColorTransform(t) };
        turned
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::render::{placed, View, MAX_CAP};

    /// A Photoshop file made for the tests.
    #[derive(Clone)]
    pub struct Made {
        pub psb: bool,
        pub mode: u16,
        pub depth: u16,
        /// Width and height.
        pub size: [u32; 2],
        /// Each channel's rows, as they are stored (unpacked: big-endian).
        pub channels: Vec<Vec<u8>>,
        /// Its compression (0 raw, 1 PackBits, 2 zip, 3 zip predicted).
        pub packing: u16,
        /// Its layers counted, in its layers info (none: no layers info).
        pub layers: Option<i16>,
        /// What its version info says of the image merged (none: it has none).
        pub merged: Option<bool>,
        /// A JPEG thumbnail, and its resource (1036, or 1033: blue first).
        pub thumb: Option<(Vec<u8>, u16)>,
        pub icc: Option<Vec<u8>>,
        /// An indexed image's colors (768 bytes).
        pub palette: Option<Vec<u8>>,
        /// An indexed image's transparent color.
        pub transparent: Option<u16>,
        /// Tagged data after the layers.
        pub tagged: Vec<(&'static [u8; 4], Vec<u8>)>,
        /// This many bytes in the layers info (as the layers' pixels).
        pub filler: usize,
    }

    impl Default for Made {
        fn default() -> Self {
            Made { psb: false, mode: 3, depth: 8, size: [1, 1], channels: Vec::new(), packing: 1, layers: None, merged: None, thumb: None, icc: None, palette: None, transparent: None, tagged: Vec::new(), filler: 0 }
        }
    }

    fn put_len(b: &mut Vec<u8>, n: usize, long: bool) {
        if long {
            b.extend((n as u64).to_be_bytes());
        } else {
            b.extend((n as u32).to_be_bytes());
        }
    }

    /// `row` packed with PackBits.
    pub fn pack(row: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut i = 0;
        while i < row.len() {
            let mut run = 1;
            while i + run < row.len() && run < 128 && row[i + run] == row[i] {
                run += 1;
            }
            if run >= 2 {
                out.push((1 - run as i32) as i8 as u8);
                out.push(row[i]);
                i += run;
                continue;
            }
            let start = i;
            while i < row.len() && i - start < 128 && !(i + 1 < row.len() && row[i] == row[i + 1]) {
                i += 1;
            }
            let i_end = i.max(start + 1);
            i = i_end;
            out.push((i_end - start - 1) as u8);
            out.extend_from_slice(&row[start..i_end]);
        }
        out
    }

    /// `row` (of values of `depth` bits) as a predicted stream stores it.
    fn predict(row: &[u8], depth: u16) -> Vec<u8> {
        let deltas = |b: &[u8]| -> Vec<u8> { (0..b.len()).map(|i| if i == 0 { b[0] } else { b[i].wrapping_sub(b[i - 1]) }).collect() };
        match depth {
            16 => {
                let vs: Vec<u16> = row.chunks_exact(2).map(|v| u16::from_be_bytes([v[0], v[1]])).collect();
                (0..vs.len()).flat_map(|i| (if i == 0 { vs[0] } else { vs[i].wrapping_sub(vs[i - 1]) }).to_be_bytes()).collect()
            }
            32 => {
                let w = row.len() / 4;
                let apart: Vec<u8> = (0..4).flat_map(|k| (0..w).map(move |x| (k, x))).map(|(k, x)| row[x * 4 + k]).collect();
                deltas(&apart)
            }
            _ => deltas(row),
        }
    }

    impl Made {
        fn row_bytes(&self) -> usize {
            (self.size[0] as usize * usize::from(self.depth)).div_ceil(8)
        }

        pub fn bytes(&self) -> Vec<u8> {
            let mut b = b"8BPS".to_vec();
            b.extend((if self.psb { 2u16 } else { 1 }).to_be_bytes());
            b.extend([0; 6]);
            b.extend((self.channels.len() as u16).to_be_bytes());
            b.extend(self.size[1].to_be_bytes());
            b.extend(self.size[0].to_be_bytes());
            b.extend(self.depth.to_be_bytes());
            b.extend(self.mode.to_be_bytes());
            match &self.palette {
                Some(p) => {
                    b.extend((p.len() as u32).to_be_bytes());
                    b.extend(p);
                }
                None => b.extend(0u32.to_be_bytes()),
            }
            let mut res = Vec::new();
            let block = |res: &mut Vec<u8>, id: u16, data: &[u8]| {
                res.extend(b"8BIM");
                res.extend(id.to_be_bytes());
                res.extend([0, 0]);
                res.extend((data.len() as u32).to_be_bytes());
                res.extend(data);
                if data.len() % 2 == 1 {
                    res.push(0);
                }
            };
            if let Some(m) = self.merged {
                let mut d = vec![0, 0, 0, 1, u8::from(m)];
                d.extend([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
                block(&mut res, 1057, &d);
            }
            if let Some((jpeg, id)) = &self.thumb {
                let mut d = Vec::new();
                for v in [1u32, 0, 0, 0, 0, jpeg.len() as u32] {
                    d.extend(v.to_be_bytes());
                }
                d.extend(24u16.to_be_bytes());
                d.extend(1u16.to_be_bytes());
                d.extend(jpeg);
                block(&mut res, *id, &d);
            }
            if let Some(icc) = &self.icc {
                block(&mut res, 1039, icc);
            }
            if let Some(t) = self.transparent {
                block(&mut res, 1047, &t.to_be_bytes());
            }
            b.extend((res.len() as u32).to_be_bytes());
            b.extend(res);
            let mut lm = Vec::new();
            if self.layers.is_some() || !self.tagged.is_empty() || self.filler > 0 {
                let mut li = self.layers.map_or_else(Vec::new, |n| n.to_be_bytes().to_vec());
                li.extend(vec![0x5a; self.filler]);
                if li.len() % 2 == 1 {
                    li.push(0);
                }
                put_len(&mut lm, li.len(), self.psb);
                lm.extend(li);
                lm.extend(0u32.to_be_bytes());
                for (key, data) in &self.tagged {
                    lm.extend(b"8BIM");
                    lm.extend(*key);
                    put_len(&mut lm, data.len(), self.psb && LONG_KEYS.contains(key));
                    lm.extend(data);
                }
            }
            put_len(&mut b, lm.len(), self.psb);
            b.extend(lm);
            b.extend(self.packing.to_be_bytes());
            let rb = self.row_bytes();
            let rows = || self.channels.iter().flat_map(move |c| c.chunks(rb));
            match self.packing {
                0 => self.channels.iter().for_each(|c| b.extend(c)),
                1 => {
                    let packed: Vec<Vec<u8>> = rows().map(pack).collect();
                    for p in &packed {
                        match self.psb {
                            true => b.extend((p.len() as u32).to_be_bytes()),
                            false => b.extend((p.len() as u16).to_be_bytes()),
                        }
                    }
                    packed.iter().for_each(|p| b.extend(p));
                }
                n => {
                    use std::io::Write;
                    let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
                    for row in rows() {
                        let row = if n == 3 { predict(row, self.depth) } else { row.to_vec() };
                        z.write_all(&row).unwrap();
                    }
                    b.extend(z.finish().unwrap());
                }
            }
            b
        }
    }

    /// A channel of `w` × `h` of 8 bits, each value `f(x, y)`.
    pub fn plane8(w: u32, h: u32, f: impl Fn(u32, u32) -> u8) -> Vec<u8> {
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).map(|(x, y)| f(x, y)).collect()
    }

    /// A channel of 16 bits.
    fn plane16(w: u32, h: u32, f: impl Fn(u32, u32) -> u16) -> Vec<u8> {
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| f(x, y).to_be_bytes()).collect()
    }

    /// A channel of 32 bits (light, from 0 to 1).
    fn plane32(w: u32, h: u32, f: impl Fn(u32, u32) -> f32) -> Vec<u8> {
        (0..h).flat_map(|y| (0..w).map(move |x| (x, y))).flat_map(|(x, y)| f(x, y).to_be_bytes()).collect()
    }

    /// A reader counting the bytes read of it.
    struct Counted {
        r: io::Cursor<Vec<u8>>,
        read: u64,
    }

    impl Read for Counted {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.r.read(buf)?;
            self.read += n as u64;
            Ok(n)
        }
    }

    impl Seek for Counted {
        fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
            self.r.seek(to)
        }
    }

    fn view(scale: f32, part: Option<[f32; 4]>) -> View {
        View { scale, fit: None, part, cap: MAX_CAP }
    }

    /// `bytes` drawn as `view` says: where, and its pixels; and the bytes
    /// read to draw it.
    fn drawn_read(bytes: &[u8], view: View) -> (Placed, Vec<u8>, u64) {
        let mut r = Counted { r: io::Cursor::new(bytes.to_vec()), read: 0 };
        let pic = Picture::read(&mut r, bytes.len() as u64).unwrap_or_else(|f| panic!("not read: {f:?}"));
        let at = placed(pic.size(), &view, 16384).unwrap();
        r.read = 0;
        let px = draw_from(&pic, &mut r, &at).unwrap();
        assert_eq!(px.len(), at.size[0] as usize * at.size[1] as usize * 4);
        (at, px, r.read)
    }

    fn drawn(made: &Made, scale: f32) -> Vec<u8> {
        drawn_read(&made.bytes(), view(scale, None)).1
    }

    fn px(rgba: &[u8], w: usize, x: usize, y: usize) -> [u8; 4] {
        let i = (y * w + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3]]
    }

    /// An RGB image of `w` × `h`: red rising across, green down, blue the
    /// two.
    fn rgb(w: u32, h: u32) -> Vec<Vec<u8>> {
        vec![plane8(w, h, |x, _| (x * 255 / w.max(2).saturating_sub(1).max(1)) as u8), plane8(w, h, |_, y| (y * 37 % 256) as u8), plane8(w, h, |x, y| ((x * 7 + y * 13) % 256) as u8)]
    }

    /// An image is drawn at 100 % as it is stored, opaque; drawn smaller,
    /// each pixel the mean of those it covers.
    #[test]
    fn an_image_is_drawn_as_it_is_stored_and_smaller_as_the_mean_of_its_pixels() {
        let made = Made { size: [4, 3], channels: rgb(4, 3), ..Default::default() };
        let d = drawn(&made, 1.0);
        for y in 0..3 {
            for x in 0..4 {
                let i = (y * 4 + x) as usize;
                assert_eq!(px(&d, 4, x as usize, y as usize), [made.channels[0][i], made.channels[1][i], made.channels[2][i], 255], "({x}, {y})");
            }
        }
        let made = Made { size: [4, 4], channels: vec![plane8(4, 4, |x, y| (x * 10 + y * 50) as u8); 3], ..Default::default() };
        let d = drawn(&made, 0.5);
        assert_eq!(d.len(), 2 * 2 * 4);
        // The first of the four: (0 + 10 + 50 + 60) / 4.
        assert_eq!(px(&d, 2, 0, 0), [30, 30, 30, 255]);
        // The last: (120 + 130 + 170 + 180) / 4.
        assert_eq!(px(&d, 2, 1, 1), [150, 150, 150, 255]);
    }

    /// Of 8, 16 and 32 bits, raw, packed (PackBits) or zipped (predicted
    /// or not), a PSD or a PSB: drawn alike, whole or smaller.
    #[test]
    fn every_depth_and_compression_draws_alike_in_a_psd_or_a_psb() {
        let (w, h) = (37, 11);
        let eight = rgb(w, h);
        // Of 16 bits, the same values (each byte twice: 257 times them).
        let sixteen: Vec<Vec<u8>> = eight.iter().map(|c| c.iter().flat_map(|&v| (u16::from(v) * 257).to_be_bytes()).collect()).collect();
        for scale in [1.0, 0.37] {
            let want = drawn(&Made { size: [w, h], channels: eight.clone(), packing: 0, ..Default::default() }, scale);
            for (depth, channels) in [(8, &eight), (16, &sixteen)] {
                for packing in 0..4 {
                    for psb in [false, true] {
                        let made = Made { psb, depth, size: [w, h], channels: channels.clone(), packing, ..Default::default() };
                        assert_eq!(drawn(&made, scale), want, "{depth} bits, packed {packing}, psb {psb}, at {scale}");
                    }
                }
            }
        }
        // Of 32 bits: light, shown as sRGB (a half of it, 188).
        let gray = |v: f32| vec![plane32(3, 2, move |_, _| v)];
        for packing in 0..4 {
            let made = Made { mode: 1, depth: 32, size: [3, 2], channels: gray(0.5), packing, ..Default::default() };
            assert_eq!(px(&drawn(&made, 1.0), 3, 2, 1), [188, 188, 188, 255], "packed {packing}");
            let made = Made { mode: 1, depth: 32, size: [3, 2], channels: gray(1.0), packing, ..Default::default() };
            assert_eq!(px(&drawn(&made, 1.0), 3, 0, 0), [255, 255, 255, 255], "packed {packing}");
        }
    }

    /// A part is drawn as it is in the whole, at any scale; larger than
    /// its pixels, each is drawn as the one under it.
    #[test]
    fn a_part_is_drawn_as_it_is_in_the_whole() {
        let (w, h) = (64, 48);
        for packing in [0, 1, 3] {
            let bytes = Made { size: [w, h], channels: rgb(w, h), packing, ..Default::default() }.bytes();
            for scale in [1.0, 0.5, 0.3, 3.0] {
                let (whole, all, _) = drawn_read(&bytes, view(scale, None));
                let (at, part, _) = drawn_read(&bytes, view(scale, Some([10.0, 7.0, 30.0, 20.0])));
                let ww = whole.size[0] as usize;
                for y in 0..at.size[1] as usize {
                    for x in 0..at.size[0] as usize {
                        let (gx, gy) = (x + at.at[0] as usize, y + at.at[1] as usize);
                        assert_eq!(px(&part, at.size[0] as usize, x, y), px(&all, ww, gx, gy), "({gx}, {gy}) at {scale}, packed {packing}");
                    }
                }
            }
        }
        let bytes = Made { size: [2, 1], channels: vec![vec![10, 200]; 3], ..Default::default() }.bytes();
        let (at, d, _) = drawn_read(&bytes, view(3.0, None));
        assert_eq!(at.size, [6, 3]);
        assert_eq!((0..6).map(|x| px(&d, 6, x, 2)[0]).collect::<Vec<_>>(), [10, 10, 10, 200, 200, 200]);
    }

    /// Of a large file, the rows of the part drawn are read (packed or not),
    /// not the layers, nor the other rows: drawn whole, its layers only are
    /// left unread.
    #[test]
    fn of_a_file_only_the_rows_drawn_are_read() {
        let (w, h) = (200, 400);
        for packing in [0, 1] {
            let made = Made { size: [w, h], channels: rgb(w, h), packing, layers: Some(3), filler: 4 << 20, ..Default::default() };
            let bytes = made.bytes();
            let image = (w * h * 3) as u64;
            let (_, _, whole) = drawn_read(&bytes, view(1.0, None));
            assert!(whole <= image + (8 << 10) && whole >= image / 4, "read {whole} bytes of {} drawn whole", bytes.len());
            let (at, _, part) = drawn_read(&bytes, view(1.0, Some([0.0, 100.0, 200.0, 20.0])));
            assert_eq!(at.size, [200, 20]);
            assert!(part <= 3 * 20 * u64::from(w) + (8 << 10), "read {part} bytes for 20 rows, packed {packing}");
        }
    }

    /// Gray, bitmap (1 for black), indexed (its colors, and the one that is
    /// transparent) and Lab images are drawn in their colors.
    #[test]
    fn gray_bitmap_indexed_and_lab_images_are_drawn_in_their_colors() {
        let gray = Made { mode: 1, size: [2, 1], channels: vec![vec![0, 100]], ..Default::default() };
        assert_eq!(drawn(&gray, 1.0), [0, 0, 0, 255, 100, 100, 100, 255]);
        let gray16 = Made { mode: 1, depth: 16, size: [2, 1], channels: vec![plane16(2, 1, |x, _| if x == 0 { 0 } else { 0x6464 })], ..Default::default() };
        assert_eq!(drawn(&gray16, 1.0), [0, 0, 0, 255, 100, 100, 100, 255]);
        let duotone = Made { mode: 8, ..gray.clone() };
        assert_eq!(drawn(&duotone, 1.0), [0, 0, 0, 255, 100, 100, 100, 255]);
        let bitmap = Made { mode: 0, depth: 1, size: [10, 1], channels: vec![vec![0b1010_0000, 0b0100_0000]], ..Default::default() };
        let d = drawn(&bitmap, 1.0);
        let shades: Vec<u8> = d.chunks(4).map(|p| p[0]).collect();
        assert_eq!(shades, [0, 255, 0, 255, 255, 255, 255, 255, 255, 0]);
        let mut palette = vec![0u8; 768];
        palette[1] = 200;
        palette[256 + 1] = 100;
        palette[512 + 1] = 50;
        palette[2 + 512] = 255;
        let indexed = Made { mode: 2, size: [3, 1], channels: vec![vec![1, 2, 0]], palette: Some(palette.clone()), ..Default::default() };
        assert_eq!(drawn(&indexed, 1.0), [200, 100, 50, 255, 0, 0, 255, 255, 0, 0, 0, 255]);
        let clear = Made { transparent: Some(2), ..indexed.clone() };
        assert_eq!(drawn(&clear, 1.0)[4..8][3], 0, "the transparent color is not transparent");
        assert_eq!(drawn(&clear, 1.0)[3], 255);
        // White, black, and a red (a positive).
        let lab = Made { mode: 9, size: [3, 1], channels: vec![vec![255, 0, 135], vec![128, 128, 208], vec![128, 128, 190]], ..Default::default() };
        let d = drawn(&lab, 1.0);
        assert_eq!(px(&d, 3, 0, 0), [255, 255, 255, 255]);
        assert_eq!(px(&d, 3, 1, 0), [0, 0, 0, 255]);
        let red = px(&d, 3, 2, 0);
        assert!(red[0] > 200 && red[1] < 60 && red[2] < 80, "{red:?}");
    }

    /// The ICC profile Windows has for CMYK (U.S. Web Coated SWOP).
    pub fn rswop() -> Vec<u8> {
        let root = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        std::fs::read(std::path::Path::new(&root).join(r"System32\spool\drivers\color\RSWOP.icm")).expect("Windows has no RSWOP.icm")
    }

    /// CMYK (its inks stored inverted, 255 for none) is drawn through its
    /// profile, else Windows' own: paper white, black, cyan and red as they
    /// are printed. A profile that is none is passed over.
    #[test]
    fn cmyk_is_drawn_through_its_profile() {
        // Paper, black (K), cyan (C), red (M and Y).
        let inks = [[0, 0, 0, 0], [0, 0, 0, 255], [255, 0, 0, 0], [0, 255, 255, 0]];
        let channels: Vec<Vec<u8>> = (0..4).map(|k| inks.iter().map(|i| 255 - i[k]).collect()).collect();
        for icc in [None, Some(rswop()), Some(b"not a profile".to_vec())] {
            let made = Made { mode: 4, size: [4, 1], channels: channels.clone(), icc: icc.clone(), ..Default::default() };
            let d = drawn(&made, 1.0);
            let name = icc.as_ref().map_or(0, |i| i.len());
            let [paper, black, cyan, red] = [0, 1, 2, 3].map(|x| px(&d, 4, x, 0));
            assert!(paper[..3].iter().all(|&v| v >= 235), "paper {paper:?} ({name})");
            assert!(black[..3].iter().all(|&v| v <= 70), "black {black:?} ({name})");
            assert!(cyan[0] < 80 && cyan[2] > 180 && cyan[1] > 120, "cyan {cyan:?} ({name})");
            assert!(red[0] > 180 && red[1] < 80 && red[2] < 90, "red {red:?} ({name})");
            assert!(d.chunks(4).all(|p| p[3] == 255));
        }
        // Without Windows' color management (as the inks would be pure).
        let mut px4 = vec![0u8, 0, 0, 0, 0, 0, 0, 255, 255, 0, 0, 0];
        let n = px4.len();
        for p in px4.chunks_exact_mut(4) {
            let k = 255 - u32::from(p[3]);
            for v in &mut p[..3] {
                *v = ((255 - u32::from(*v)) * k / 255) as u8;
            }
        }
        assert_eq!((&px4[..3], &px4[4..7], &px4[8..11], n), (&[255u8, 255, 255][..], &[0u8, 0, 0][..], &[0u8, 255, 255][..], 12));
    }

    /// The channel after the colors is the transparency of the image merged
    /// when the layers are counted negative (in the layers info, or in that
    /// of 16 bits), or tagged data says so; else it is not (a channel saved
    /// of a selection). The colors, saved on white, are drawn as they are.
    #[test]
    fn the_transparency_of_the_image_merged_is_taken_when_it_is_said() {
        // Red, half transparent (on white: 255, 127, 127), and clear.
        let channels = vec![vec![255, 255], vec![127, 255], vec![127, 255], vec![128, 0]];
        let alpha = |made: Made| {
            let bytes = made.bytes();
            let head = Head::read(&mut io::Cursor::new(&bytes), bytes.len() as u64).unwrap();
            (head.has_alpha(), drawn_read(&bytes, view(1.0, None)).1)
        };
        let base = Made { size: [2, 1], channels, ..Default::default() };
        let (a, d) = alpha(Made { layers: Some(-1), ..base.clone() });
        assert!(a);
        assert_eq!(px(&d, 2, 0, 0), [255, 0, 0, 128]);
        assert_eq!(px(&d, 2, 1, 0)[3], 0);
        for (made, said) in [
            (Made { layers: Some(2), ..base.clone() }, false),
            (base.clone(), false),
            (Made { tagged: vec![(b"Mtrn", Vec::new())], ..base.clone() }, true),
            (Made { layers: Some(0), tagged: vec![(b"Lr16", (-3i16).to_be_bytes().to_vec())], ..base.clone() }, true),
            (Made { layers: Some(0), tagged: vec![(b"Lr16", [6u32.to_be_bytes().to_vec(), (-3i16).to_be_bytes().to_vec(), vec![0; 4]].concat())], ..base.clone() }, true),
            (Made { psb: true, layers: Some(0), tagged: vec![(b"Mt16", Vec::new())], ..base.clone() }, true),
        ] {
            let (a, d) = alpha(made.clone());
            assert_eq!(a, said, "{:?} {:?}", made.layers, made.tagged.iter().map(|t| t.0).collect::<Vec<_>>());
            if !said {
                assert_eq!(px(&d, 2, 0, 0), [255, 127, 127, 255], "not drawn as it is");
            }
        }
    }

    /// A small JPEG, red, of `w` × `h`.
    pub fn jpeg(w: u32, h: u32) -> Vec<u8> {
        let mut out = Vec::new();
        image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(w, h, image::Rgb([230, 20, 10]))).write_to(&mut io::Cursor::new(&mut out), image::ImageFormat::Jpeg).unwrap();
        out
    }

    /// Saved without its image merged, a file is not drawn: the thumbnail
    /// it holds is read (Photoshop 4's blue first). One of channels that
    /// are no colors, or of a form not drawn, is not either.
    #[test]
    fn a_file_saved_without_its_image_merged_shows_its_thumbnail() {
        let base = Made { size: [2, 2], channels: rgb(2, 2), ..Default::default() };
        let head = |made: &Made| {
            let bytes = made.bytes();
            let mut r = io::Cursor::new(bytes.clone());
            let head = Head::read(&mut r, bytes.len() as u64).unwrap();
            let thumb = read_thumbnail(&mut r, &head).and_then(|t| t.decode());
            (head.undrawn(), thumb, Picture::read(&mut r, bytes.len() as u64).is_ok())
        };
        assert_eq!(head(&Made { merged: Some(true), ..base.clone() }).0, None);
        let (why, thumb, read) = head(&Made { merged: Some(false), thumb: Some((jpeg(16, 9), 1036)), ..base.clone() });
        assert_eq!((why, read), (Some(Undrawn::NotMerged), false));
        let thumb = thumb.expect("no thumbnail").into_rgb8();
        assert_eq!(thumb.dimensions(), (16, 9));
        let p = thumb.get_pixel(8, 4).0;
        assert!(p[0] > 200 && p[2] < 40, "{p:?}");
        let (_, thumb, _) = head(&Made { merged: Some(false), thumb: Some((jpeg(16, 9), 1033)), ..base.clone() });
        let p = thumb.expect("no thumbnail").into_rgb8().get_pixel(8, 4).0;
        assert!(p[2] > 200 && p[0] < 40, "not blue first {p:?}");
        assert_eq!(head(&Made { merged: Some(false), ..base.clone() }).1.map(|_| ()), None);
        assert_eq!(head(&Made { mode: 7, ..base.clone() }).0, Some(Undrawn::Multichannel));
        assert_eq!(head(&Made { mode: 4, depth: 32, channels: vec![vec![0; 16]; 4], ..base.clone() }).0, Some(Undrawn::Unknown));
        assert_eq!(head(&Made { packing: 9, ..base.clone() }).0, Some(Undrawn::Unknown));
        assert_eq!(head(&Made { channels: rgb(2, 2)[..2].to_vec(), packing: 0, ..base.clone() }).0, Some(Undrawn::Unknown));
    }

    /// What is not a Photoshop file, or is cut short or broken anywhere,
    /// is told so (no panic, no memory taken for what it says).
    #[test]
    fn a_file_broken_anywhere_is_told_so() {
        let bytes = Made { size: [5, 4], channels: rgb(5, 4), layers: Some(1), thumb: Some((jpeg(4, 4), 1036)), ..Default::default() }.bytes();
        assert!(Head::read(&mut io::Cursor::new(b"8BPX"), 4).is_err());
        for n in 0..bytes.len() {
            let cut = &bytes[..n];
            let mut r = io::Cursor::new(cut);
            if let Ok(pic) = Picture::read(&mut r, n as u64) {
                let at = placed(pic.size(), &view(1.0, None), 4096).unwrap();
                assert!(draw_from(&pic, &mut r, &at).is_err(), "drawn cut at {n}");
            }
        }
        for i in 0..bytes.len() {
            for v in [0u8, 0x7f, 0xff] {
                let mut b = bytes.clone();
                b[i] = v;
                let mut r = io::Cursor::new(&b);
                if let Ok(pic) = Picture::read(&mut r, b.len() as u64) {
                    if let Some(at) = placed(pic.size(), &view(1.0, None), 4096) {
                        let _ = draw_from(&pic, &mut r, &at);
                    }
                }
            }
        }
        // As large as it may be, a PSB of no rows: nothing taken for them.
        let mut b = Made { psb: true, size: [1, 1], channels: rgb(1, 1), ..Default::default() }.bytes();
        b[14..22].copy_from_slice(&[0, 4, 147, 224, 0, 4, 147, 224]);
        assert!(Picture::read(&mut io::Cursor::new(&b), b.len() as u64).is_err());
    }
}
