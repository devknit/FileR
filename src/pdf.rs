//! PDF files, and Illustrator's (`.ai`), drawn into pixels for the inspector
//! (#615).
//!
//! FileR reads the first bytes of the file (`HEAD`) and tells by them what
//! it is (`sniff`), not by its extension: a PDF (an `.ai` saved as one, as
//! Illustrator does by default) is drawn by a worker process (`render`)
//! with Windows' own renderer (`Windows.Data.Pdf`, through
//! `IPdfRendererNative` into Direct2D on WARP); an `.ai` of Illustrator 8 or
//! before (PostScript, which nothing in Windows draws) is shown as the
//! thumbnail it holds (`%AI7_Thumbnail`). The worker is not sent the file:
//! it asks FileR for the bytes it reads (`render::fetch`), which FileR
//! reads on a thread of the file's drive, so that neither FileR nor the
//! worker holds the whole of a file of hundreds of megabytes, and the worker
//! never waits on a drive (it can always be ended).
//!
//! A PDF whose pages cannot be drawn may hold a thumbnail of them in its
//! XMP metadata (`xmpGImg:image`, a JPEG of 256 pixels at most, as
//! Illustrator writes it near the start): it is shown in their place.

use crate::render::{Flaw, Placed};

/// How much of the start of the file is read to tell what it is, and to
/// find the thumbnails it holds: Illustrator writes its XMP metadata (with
/// the thumbnail) and the `%AI7_Thumbnail` of a PostScript `.ai` within the
/// first 40 KB (the files tried for #615).
pub const HEAD: usize = 256 << 10;

/// What the start of a file says it is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A PDF (`%PDF-` within its first kilobyte, as readers take it).
    Pdf,
    /// PostScript (`%!PS-Adobe`): an `.ai` of Illustrator 8 or before.
    PostScript,
    Other,
}

pub fn sniff(head: &[u8]) -> Kind {
    if find(&head[..head.len().min(1024)], b"%PDF-").is_some() {
        Kind::Pdf
    } else if head.starts_with(b"%!PS-Adobe") {
        Kind::PostScript
    } else {
        Kind::Other
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// The most pixels across or down a thumbnail held by a file is taken
/// with: Illustrator writes them 128 (`%AI7_Thumbnail`) or 256 (XMP)
/// pixels long.
const THUMB_SIDE: u32 = 1024;

/// The `%AI7_Thumbnail` of a PostScript `.ai` (or of a PDF one of
/// Illustrator 9 and 10) in `head`: none if it has none, or it is not
/// whole in `head`, or not as Illustrator writes it.
///
/// `%AI7_Thumbnail: <width> <height> 8` is followed by `%%BeginData: <n> Hex
/// Bytes` and lines of hexadecimal digits after a `%`, up to `%%EndData`.
/// They are 256 colors (red, green and blue), `RLE`, then the pixels, left
/// to right and top to bottom, one byte each (a color of the 256); `FD n v`
/// stands for `n` pixels of `v`. (As the files of Illustrator 8 tried for
/// #615 hold it: their colors are those of a palette Illustrator fixes, the
/// last one white.)
pub fn ai7_thumbnail(head: &[u8]) -> Option<image::RgbImage> {
    let at = find(head, b"%AI7_Thumbnail:")?;
    // Its lines ended as a PC's, a Mac's or Unix's.
    let mut lines = head[at..].split(|&b| b == b'\n' || b == b'\r').filter(|l| !l.is_empty());
    let first = std::str::from_utf8(lines.next()?).ok()?;
    let mut fields = first["%AI7_Thumbnail:".len()..].split_whitespace().map(|f| f.parse::<u32>().ok());
    let (w, h, bits) = (fields.next()??, fields.next()??, fields.next()??);
    if bits != 8 || w == 0 || h == 0 || w > THUMB_SIDE || h > THUMB_SIDE {
        return None;
    }
    if !lines.next()?.starts_with(b"%%BeginData") {
        return None;
    }
    let mut data = Vec::new();
    let mut half: Option<u8> = None;
    let mut ended = false;
    for line in lines {
        if line.starts_with(b"%%EndData") {
            ended = true;
            break;
        }
        for &c in line.strip_prefix(b"%").unwrap_or(line) {
            let v = match c {
                b'0'..=b'9' => c - b'0',
                b'a'..=b'f' => c - b'a' + 10,
                b'A'..=b'F' => c - b'A' + 10,
                b' ' | b'\t' => continue,
                _ => return None,
            };
            match half.take() {
                Some(hi) => data.push(hi << 4 | v),
                None => half = Some(v),
            }
        }
    }
    if !ended || data.len() < 768 + 3 || &data[768..771] != b"RLE" {
        return None;
    }
    let (colors, runs) = (&data[..768], &data[771..]);
    let n = (w * h) as usize;
    let mut px = Vec::with_capacity(n);
    let mut k = 0;
    while k < runs.len() && px.len() < n {
        if runs[k] == 0xfd {
            let (count, v) = (*runs.get(k + 1)? as usize, *runs.get(k + 2)?);
            px.extend(std::iter::repeat_n(v, count.min(n - px.len())));
            k += 3;
        } else {
            px.push(runs[k]);
            k += 1;
        }
    }
    if px.len() < n {
        return None;
    }
    let rgb = px.iter().flat_map(|&v| colors[v as usize * 3..v as usize * 3 + 3].iter().copied()).collect();
    image::RgbImage::from_raw(w, h, rgb)
}

/// The JPEG of the thumbnail the XMP metadata in `head` holds
/// (`<xmpGImg:image>`, in base64, its lines ended by `&#xA;`): none if it
/// has none, or it is not whole in `head`.
pub fn xmp_thumbnail(head: &[u8]) -> Option<Vec<u8>> {
    const OPEN: &[u8] = b"<xmpGImg:image>";
    let from = find(head, OPEN)? + OPEN.len();
    let len = find(&head[from..], b"</xmpGImg:image>")?;
    let text = &head[from..from + len];
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let (mut acc, mut bits) = (0u32, 0u32);
    let mut k = 0;
    while k < text.len() {
        let c = text[k];
        k += 1;
        let v = match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            b'=' => break,
            // A line break written as an entity (`&#xA;`, `&#10;`).
            b'&' => {
                let end = text[k..].iter().position(|&b| b == b';')?;
                k += end + 1;
                continue;
            }
            b' ' | b'\t' | b'\r' | b'\n' => continue,
            _ => return None,
        };
        acc = acc << 6 | u32::from(v);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
        }
    }
    out.starts_with(&[0xff, 0xd8]).then_some(out)
}

/// The thumbnail `head` holds, as an image: the XMP one (larger), else the
/// `%AI7_Thumbnail`. None if it holds none that is whole and sound.
pub fn thumbnail(head: &[u8]) -> Option<image::DynamicImage> {
    let xmp = xmp_thumbnail(head).and_then(|jpeg| {
        let mut reader = image::ImageReader::with_format(std::io::Cursor::new(jpeg), image::ImageFormat::Jpeg);
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(THUMB_SIDE);
        limits.max_image_height = Some(THUMB_SIDE);
        limits.max_alloc = Some(16 << 20);
        reader.limits(limits);
        reader.decode().ok()
    });
    xmp.or_else(|| ai7_thumbnail(head).map(image::DynamicImage::ImageRgb8))
}

/// A PDF opened by the worker, to draw a page of it (again, at other
/// zooms).
pub struct Document {
    _doc: windows::Data::Pdf::PdfDocument,
    page: windows::Data::Pdf::PdfPage,
    pages: u32,
    /// The page's size, in points (as Illustrator and PDF readers give it):
    /// Windows gives it in DIPs, 96 to the inch.
    size: [f32; 2],
}

/// Points (72 to the inch) to DIPs (96).
const DIPS: f32 = 96.0 / 72.0;

/// Opens in this thread's apartment the PDF of `len` bytes FileR serves
/// (see `render::fetch`), to draw its page `page` (from 0; past its last,
/// broken). In the worker.
pub fn open(len: u64, page: u32) -> Result<Document, Flaw> {
    use windows::Win32::System::WinRT::{CreateRandomAccessStreamOverStream, BSOS_DEFAULT};
    use windows::Storage::Streams::IRandomAccessStream;
    winrt();
    let stream = served(len);
    let stream: IRandomAccessStream = unsafe { CreateRandomAccessStreamOverStream(&stream, BSOS_DEFAULT) }.map_err(|e| flaw(&e))?;
    let doc = windows::Data::Pdf::PdfDocument::LoadFromStreamAsync(&stream).and_then(|op| op.get()).map_err(|e| flaw(&e))?;
    let pages = doc.PageCount().map_err(|e| flaw(&e))?;
    if page >= pages {
        return Err(Flaw::Broken);
    }
    let page = doc.GetPage(page).map_err(|e| flaw(&e))?;
    let size = page.Size().map_err(|e| flaw(&e))?;
    // To a thousandth of a point (as PDFs give it): a page of 200 points is
    // of 200, not of 200.00002 (as its DIPs, an `f32`, make it).
    let size = [size.Width, size.Height].map(|v| (f64::from(v) * 0.75 * 1000.0).round() as f32 / 1000.0);
    if !size.iter().all(|v| v.is_finite() && *v > 0.0) {
        return Err(Flaw::Broken);
    }
    Ok(Document { _doc: doc, page, pages, size })
}

impl Document {
    pub fn size(&self) -> [f32; 2] {
        self.size
    }

    pub fn pages(&self) -> u32 {
        self.pages
    }
}

/// Why it is not drawn: a password, else broken. Out of memory, the worker
/// ends as it does out of memory elsewhere (FileR says it is too heavy).
fn flaw(e: &windows::core::Error) -> Flaw {
    use windows::Win32::Foundation::{ERROR_WRONG_PASSWORD, E_OUTOFMEMORY};
    let code = e.code();
    if code == E_OUTOFMEMORY {
        crate::render::out_of_memory();
    }
    if code == ERROR_WRONG_PASSWORD.to_hresult() {
        Flaw::Encrypted
    } else {
        Flaw::Broken
    }
}

/// Joins this thread to the multithreaded apartment, once: the PDF's
/// objects are used from it, and its bytes are read by Windows' threads.
fn winrt() {
    thread_local! {
        static JOINED: () = unsafe {
            let _ = windows::Win32::System::WinRT::RoInitialize(windows::Win32::System::WinRT::RO_INIT_MULTITHREADED);
        };
    }
    JOINED.with(|_| {});
}

/// Draws the page of `doc` as `at` places it (its units points): its
/// pixels, RGBA, on white (as a page is shown), opaque. None if it could
/// not be. In the worker.
pub fn draw(doc: &Document, at: &Placed) -> Option<Vec<u8>> {
    RENDERER.with(|cell| {
        let mut cell = cell.borrow_mut();
        if cell.is_none() {
            *cell = Renderer::new().ok();
        }
        let r = cell.as_ref()?;
        match r.draw(doc, at) {
            Ok(rgba) => Some(rgba),
            Err(e) => {
                if e.code() == windows::Win32::Foundation::E_OUTOFMEMORY {
                    crate::render::out_of_memory();
                }
                // Made again for the next one (its device may be lost).
                *cell = None;
                None
            }
        }
    })
}

thread_local! {
    /// What the pages are drawn with, made the first time one is drawn
    /// (about 20 ms) and kept by the worker.
    static RENDERER: std::cell::RefCell<Option<Renderer>> = const { std::cell::RefCell::new(None) };
}

/// Windows' renderer of PDF pages, drawing into a Direct2D bitmap.
///
/// On WARP (Direct3D on the CPU): of the ways tried for #615, the quickest
/// to start and to draw, and the one taking the least memory (a file of
/// 0.43 MB drawn 1000 pixels long in 41 ms, against 129 ms as a BMP from
/// `RenderToStreamAsync` and 189 ms as a PNG; one of 323 MB in 2.4 GB at its
/// peak, against 3.7 GB), with no graphics driver in the worker. The
/// factory is multithreaded: the renderer draws from threads of its own
/// (single-threaded, a page holding large images fell over).
struct Renderer {
    pdf: windows::Win32::System::WinRT::Pdf::IPdfRendererNative,
    dc: windows::Win32::Graphics::Direct2D::ID2D1DeviceContext,
}

const WHITE: windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F = windows::Win32::Graphics::Direct2D::Common::D2D1_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 };

impl Renderer {
    fn new() -> windows::core::Result<Renderer> {
        use windows::core::Interface;
        use windows::Win32::Foundation::{E_FAIL, HMODULE};
        use windows::Win32::Graphics::Direct2D::*;
        use windows::Win32::Graphics::Direct3D::D3D_DRIVER_TYPE_WARP;
        use windows::Win32::Graphics::Direct3D11::*;
        use windows::Win32::Graphics::Dxgi::IDXGIDevice;
        let mut device = None;
        unsafe { D3D11CreateDevice(None, D3D_DRIVER_TYPE_WARP, HMODULE::default(), D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION, Some(&mut device), None, None)? };
        let dxgi: IDXGIDevice = device.ok_or_else(|| windows::core::Error::from(E_FAIL))?.cast()?;
        let pdf = unsafe { windows::Win32::System::WinRT::Pdf::PdfCreateRenderer(&dxgi)? };
        let factory: ID2D1Factory1 = unsafe { D2D1CreateFactory(D2D1_FACTORY_TYPE_MULTI_THREADED, None)? };
        let dc = unsafe { factory.CreateDevice(&dxgi)?.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)? };
        Ok(Renderer { pdf, dc })
    }

    fn draw(&self, doc: &Document, at: &Placed) -> windows::core::Result<Vec<u8>> {
        use windows::Win32::Foundation::BOOLEAN;
        use windows::Win32::Graphics::Direct2D::Common::*;
        use windows::Win32::Graphics::Direct2D::*;
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        use windows::Win32::System::WinRT::Pdf::PDF_RENDER_PARAMS;
        let [w, h] = at.size;
        let size = D2D_SIZE_U { width: w, height: h };
        let props = |options| D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: options,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        // The part of the page, in DIPs: the pixels `at` places, at its
        // scale (pixels for each point).
        let (s, [x, y]) = (at.scale, at.at.map(|v| v as f32));
        let source = D2D_RECT_F { left: x / s * DIPS, top: y / s * DIPS, right: (x + w as f32) / s * DIPS, bottom: (y + h as f32) / s * DIPS };
        let params = PDF_RENDER_PARAMS { SourceRect: source, DestinationWidth: w, DestinationHeight: h, BackgroundColor: D2D_COLOR_F { r: 1.0, g: 1.0, b: 1.0, a: 1.0 }, IgnoreHighContrast: BOOLEAN(1) };
        let read = unsafe {
            let target = self.dc.CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_TARGET))?;
            self.dc.SetTarget(&target);
            self.dc.BeginDraw();
            // The renderer leaves what the page does not cover as it is.
            self.dc.Clear(Some(&WHITE));
            let drawn = self.pdf.RenderPageToDeviceContext(&doc.page, &self.dc, Some(&params));
            let ended = self.dc.EndDraw(None, None);
            self.dc.SetTarget(None);
            drawn?;
            ended?;
            let read = self.dc.CreateBitmap(size, None, 0, &props(D2D1_BITMAP_OPTIONS_CPU_READ | D2D1_BITMAP_OPTIONS_CANNOT_DRAW))?;
            read.CopyFromBitmap(None, &target, None)?;
            read
        };
        let map = unsafe { read.Map(D2D1_MAP_OPTIONS_READ)? };
        let mut rgba = Vec::with_capacity(w as usize * h as usize * 4);
        for row in 0..h as usize {
            let line = unsafe { std::slice::from_raw_parts(map.bits.add(row * map.pitch as usize), w as usize * 4) };
            rgba.extend(line.chunks_exact(4).flat_map(|p| unmultiplied([p[2], p[1], p[0], p[3]])));
        }
        unsafe { read.Unmap()? };
        Ok(rgba)
    }
}

/// A pixel multiplied by its alpha taken apart again (on white, all are
/// opaque but where a page's blending leaves them not).
fn unmultiplied(p: [u8; 4]) -> [u8; 4] {
    match p[3] {
        255 => p,
        0 => [0, 0, 0, 0],
        a => {
            let un = |c: u8| ((u32::from(c) * 255 + u32::from(a) / 2) / u32::from(a)).min(255) as u8;
            [un(p[0]), un(p[1]), un(p[2]), a]
        }
    }
}

/// The stream of the file of `len` bytes FileR serves (see `render::fetch`).
pub(crate) fn served(len: u64) -> windows::Win32::System::Com::IStream {
    served_by(len, crate::render::fetch)
}

/// A file of `len` bytes, read from FileR by `fetch` (see `served`): a
/// video played's (`render::play::fetch`).
pub(crate) fn served_by(len: u64, fetch: fn(u64, &mut [u8]) -> std::io::Result<usize>) -> windows::Win32::System::Com::IStream {
    Fed { len, pos: std::sync::Mutex::new(0), fetch }.into()
}

/// The stream of a file served, its bytes asked of FileR as they are read
/// (see `render::fetch`): `Windows.Data.Pdf` reads a PDF's through
/// `CreateRandomAccessStreamOverStream`, Media Foundation a video's through
/// `MFCreateMFByteStreamOnStream`.
#[windows::core::implement(windows::Win32::System::Com::IStream)]
struct Fed {
    len: u64,
    pos: std::sync::Mutex<u64>,
    fetch: fn(u64, &mut [u8]) -> std::io::Result<usize>,
}

impl windows::Win32::System::Com::ISequentialStream_Impl for Fed_Impl {
    fn Read(&self, pv: *mut core::ffi::c_void, cb: u32, pcbread: *mut u32) -> windows::core::HRESULT {
        use windows::Win32::Foundation::{STG_E_INVALIDPOINTER, STG_E_READFAULT, S_FALSE, S_OK};
        if pv.is_null() {
            return STG_E_INVALIDPOINTER;
        }
        let mut pos = self.pos.lock().unwrap_or_else(|e| e.into_inner());
        let want = u64::from(cb).min(self.len.saturating_sub(*pos)) as usize;
        let buf = unsafe { std::slice::from_raw_parts_mut(pv as *mut u8, want) };
        let got = match want {
            0 => 0,
            _ => match (self.fetch)(*pos, buf) {
                Ok(n) => n,
                Err(_) => return STG_E_READFAULT,
            },
        };
        *pos += got as u64;
        if !pcbread.is_null() {
            unsafe { *pcbread = got as u32 };
        }
        if got < cb as usize {
            S_FALSE
        } else {
            S_OK
        }
    }

    fn Write(&self, _: *const core::ffi::c_void, _: u32, _: *mut u32) -> windows::core::HRESULT {
        windows::Win32::Foundation::STG_E_ACCESSDENIED
    }
}

impl windows::Win32::System::Com::IStream_Impl for Fed_Impl {
    fn Seek(&self, dlibmove: i64, dworigin: windows::Win32::System::Com::STREAM_SEEK, plibnewposition: *mut u64) -> windows::core::Result<()> {
        use windows::Win32::Foundation::STG_E_INVALIDFUNCTION;
        use windows::Win32::System::Com::{STREAM_SEEK_CUR, STREAM_SEEK_END, STREAM_SEEK_SET};
        let mut pos = self.pos.lock().unwrap_or_else(|e| e.into_inner());
        let from = match dworigin {
            STREAM_SEEK_SET => 0,
            STREAM_SEEK_CUR => *pos as i64,
            STREAM_SEEK_END => self.len as i64,
            _ => return Err(STG_E_INVALIDFUNCTION.into()),
        };
        let to = from.checked_add(dlibmove).filter(|v| *v >= 0).ok_or_else(|| windows::core::Error::from(STG_E_INVALIDFUNCTION))?;
        *pos = to as u64;
        if !plibnewposition.is_null() {
            unsafe { *plibnewposition = to as u64 };
        }
        Ok(())
    }

    fn SetSize(&self, _: u64) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::STG_E_ACCESSDENIED.into())
    }

    fn CopyTo(&self, _: Option<&windows::Win32::System::Com::IStream>, _: u64, _: *mut u64, _: *mut u64) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn Commit(&self, _: &windows::Win32::System::Com::STGC) -> windows::core::Result<()> {
        Ok(())
    }

    fn Revert(&self) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }

    fn LockRegion(&self, _: u64, _: u64, _: &windows::Win32::System::Com::LOCKTYPE) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::STG_E_INVALIDFUNCTION.into())
    }

    fn UnlockRegion(&self, _: u64, _: u64, _: u32) -> windows::core::Result<()> {
        Err(windows::Win32::Foundation::STG_E_INVALIDFUNCTION.into())
    }

    fn Stat(&self, pstatstg: *mut windows::Win32::System::Com::STATSTG, _: &windows::Win32::System::Com::STATFLAG) -> windows::core::Result<()> {
        if pstatstg.is_null() {
            return Err(windows::Win32::Foundation::STG_E_INVALIDPOINTER.into());
        }
        unsafe {
            *pstatstg = std::mem::zeroed();
            (*pstatstg).cbSize = self.len;
            (*pstatstg).r#type = windows::Win32::System::Com::STGTY_STREAM.0 as u32;
        }
        Ok(())
    }

    fn Clone(&self) -> windows::core::Result<windows::Win32::System::Com::IStream> {
        Err(windows::Win32::Foundation::E_NOTIMPL.into())
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::svg::tests::base64;

    /// A red and a blue rectangle on a page of 200 × 100 points, drawn from
    /// its bottom left (as PDFs are): as it is shown (from the top left), the
    /// red one from (10, 50) to (90, 90), the blue one from (120, 20) to
    /// (180, 50).
    pub const RED_BLUE: &str = "1 0 0 rg 10 10 80 40 re f 0 0 1 rg 120 50 60 30 re f";

    /// A PDF made for a test.
    pub struct Made<'a> {
        /// Its pages' size, in points.
        pub size: [u32; 2],
        /// What each page draws (PDF's operators).
        pub pages: &'a [&'a str],
        /// Protected by a password (not the empty one: it is not opened).
        pub encrypted: bool,
        /// This many bytes in an object of their own nothing uses, before
        /// its pages (as the images of other pages).
        pub filler: usize,
        /// The JPEG of the thumbnail its XMP metadata holds, as Illustrator
        /// writes it.
        pub thumbnail: Option<Vec<u8>>,
        /// What its pages' resources hold (as `/Font << ... >>`), if any.
        pub resources: &'a str,
    }

    impl Default for Made<'_> {
        fn default() -> Self {
            Made { size: [200, 100], pages: &[RED_BLUE], encrypted: false, filler: 0, thumbnail: None, resources: "" }
        }
    }

    impl Made<'_> {
        pub fn bytes(&self) -> Vec<u8> {
            let stream = |dict: &str, data: &[u8]| [format!("<< {dict} /Length {} >>\nstream\n", data.len()).as_bytes(), data, b"\nendstream"].concat();
            // 1 the catalog, 2 the pages, 3 the metadata, 4 the filler, then
            // each page and what it draws.
            let first_page = 5;
            let kids: Vec<String> = (0..self.pages.len()).map(|k| format!("{} 0 R", first_page + 2 * k)).collect();
            let mut objs: Vec<Vec<u8>> = vec![
                format!("<< /Type /Catalog /Pages 2 0 R{} >>", if self.thumbnail.is_some() { " /Metadata 3 0 R" } else { "" }).into_bytes(),
                format!("<< /Type /Pages /Kids [{}] /Count {} >>", kids.join(" "), kids.len()).into_bytes(),
                match &self.thumbnail {
                    Some(jpeg) => stream("/Type /Metadata /Subtype /XML", &xmp(jpeg)),
                    None => b"null".to_vec(),
                },
                match self.filler {
                    0 => b"null".to_vec(),
                    n => stream("", &vec![b'x'; n]),
                },
            ];
            for (k, content) in self.pages.iter().enumerate() {
                let [w, h] = self.size;
                let resources = if self.resources.is_empty() { String::new() } else { format!(" /Resources << {} >>", self.resources) };
                objs.push(format!("<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {w} {h}]{resources} /Contents {} 0 R >>", first_page + 2 * k + 1).into_bytes());
                objs.push(stream("", content.as_bytes()));
            }
            let mut trailer = format!("/Size {} /Root 1 0 R", objs.len() + 1 + usize::from(self.encrypted));
            if self.encrypted {
                objs.push(format!("<< /Filter /Standard /V 1 /R 2 /O <{}> /U <{}> /P -44 >>", "4f".repeat(32), "55".repeat(32)).into_bytes());
                trailer += &format!(" /Encrypt {} 0 R /ID [<{id}> <{id}>]", objs.len(), id = "11".repeat(16));
            }
            let mut out = b"%PDF-1.4\n%\xe2\xe3\xcf\xd3\n".to_vec();
            let mut offsets = Vec::new();
            for (k, obj) in objs.iter().enumerate() {
                offsets.push(out.len());
                out.extend(format!("{} 0 obj\n", k + 1).as_bytes());
                out.extend(obj);
                out.extend(b"\nendobj\n");
            }
            let xref = out.len();
            out.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
            for o in offsets {
                out.extend(format!("{o:010} 00000 n \n").as_bytes());
            }
            out.extend(format!("trailer\n<< {trailer} >>\nstartxref\n{xref}\n%%EOF\n").as_bytes());
            out
        }
    }

    /// XMP metadata holding the thumbnail `jpeg`, as Illustrator writes it
    /// (its base64 in lines ended by `&#xA;`).
    pub fn xmp(jpeg: &[u8]) -> Vec<u8> {
        let b64 = base64(jpeg);
        let lines: Vec<&str> = b64.as_bytes().chunks(76).map(|c| std::str::from_utf8(c).unwrap()).collect();
        format!(
            "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n<x:xmpmeta xmlns:x=\"adobe:ns:meta/\"><rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\"><rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\" xmlns:xmpGImg=\"http://ns.adobe.com/xap/1.0/g/img/\"><xmp:Thumbnails><rdf:Alt><rdf:li rdf:parseType=\"Resource\"><xmpGImg:width>8</xmpGImg:width><xmpGImg:height>4</xmpGImg:height><xmpGImg:format>JPEG</xmpGImg:format><xmpGImg:image>{}</xmpGImg:image></rdf:li></rdf:Alt></xmp:Thumbnails></rdf:Description></rdf:RDF></x:xmpmeta>\n<?xpacket end=\"w\"?>",
            lines.join("&#xA;")
        )
        .into_bytes()
    }

    /// A JPEG of `w` × `h` pixels of `rgb`.
    pub fn jpeg(w: u32, h: u32, rgb: [u8; 3]) -> Vec<u8> {
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 95).encode_image(&image::RgbImage::from_pixel(w, h, image::Rgb(rgb))).unwrap();
        out
    }

    /// The `%AI7_Thumbnail` of `w` × `h` pixels of `runs` (`FD n v`: `n` of
    /// `v`), of the colors `colors` by number (the others white), its lines
    /// ended by `\n`.
    pub fn ai7(w: u32, h: u32, colors: &[[u8; 3]], runs: &[u8]) -> String {
        let mut data: Vec<u8> = (0..256).flat_map(|k| colors.get(k).copied().unwrap_or([255; 3])).collect();
        data.extend(b"RLE");
        data.extend(runs);
        let hex: String = data.iter().map(|b| format!("{b:02x}")).collect();
        let lines: Vec<String> = hex.as_bytes().chunks(64).map(|c| format!("%{}", std::str::from_utf8(c).unwrap())).collect();
        format!("%AI7_Thumbnail: {w} {h} 8\n%%BeginData: {} Hex Bytes\n{}\n%%EndData\n", hex.len(), lines.join("\n"))
    }

    /// An Illustrator file of version 8 (PostScript) holding `thumbnail`
    /// (none if empty), its lines ended by `eol`.
    pub fn ai8(thumbnail: &str, eol: &str) -> Vec<u8> {
        let text = format!("%!PS-Adobe-3.0 \n%%Creator: Adobe Illustrator(R) 8.0\n%%BoundingBox: 0 0 100 50\n%%EndComments\n{thumbnail}%%BeginProlog\n%%EndProlog\n%%Trailer\n%%EOF\n");
        text.replace('\n', eol).into_bytes()
    }

    /// What a file is is told by its first bytes, not by its name.
    #[test]
    fn what_a_file_is_is_told_by_its_first_bytes() {
        assert_eq!(sniff(&Made::default().bytes()), Kind::Pdf);
        let late = [vec![b' '; 1000], b"%PDF-1.4\n".to_vec()].concat();
        assert_eq!(sniff(&late), Kind::Pdf, "within its first kilobyte");
        let past = [vec![b' '; 1100], b"%PDF-1.4\n".to_vec()].concat();
        assert_eq!(sniff(&past), Kind::Other, "past it");
        assert_eq!(sniff(&ai8("", "\r\n")), Kind::PostScript);
        assert_eq!(sniff(b"<html><body>not a PDF</body></html>"), Kind::Other);
        assert_eq!(sniff(b""), Kind::Other);
    }

    /// The thumbnail of an Illustrator 8 file is read whatever its lines
    /// end with; not whole, or not as Illustrator writes it, it is not.
    #[test]
    fn the_thumbnail_of_an_illustrator_8_file_is_read() {
        let colors = [[255, 0, 0], [0, 255, 0]];
        // A row of red as a run, a row of green one by one.
        let thumb = ai7(4, 2, &colors, &[0xfd, 4, 0, 1, 1, 1, 1]);
        for eol in ["\r\n", "\r", "\n"] {
            let img = ai7_thumbnail(&ai8(&thumb, eol)).unwrap_or_else(|| panic!("not read with {eol:?}"));
            assert_eq!(img.dimensions(), (4, 2));
            assert_eq!((img.get_pixel(3, 0).0, img.get_pixel(0, 1).0), ([255, 0, 0], [0, 255, 0]), "{eol:?}");
        }
        assert!(thumbnail(&ai8(&thumb, "\n")).is_some_and(|i| i.width() == 4), "not taken as a thumbnail");
        let whole = ai8(&thumb, "\r\n");
        assert!(ai7_thumbnail(&whole[..find(&whole, b"%%EndData").unwrap()]).is_none(), "cut short");
        assert!(ai7_thumbnail(&ai8(&ai7(4, 2, &colors, &[0xfd, 7, 0]), "\n")).is_none(), "fewer pixels than it says");
        assert!(ai7_thumbnail(&ai8(&thumb.replace("Thumbnail: 4 2 8", "Thumbnail: 4 2 1"), "\n")).is_none(), "1 bit a pixel");
        assert!(ai7_thumbnail(&ai8(&thumb.replace("Thumbnail: 4 2 8", "Thumbnail: 4000 2 8"), "\n")).is_none(), "4000 pixels wide");
        assert!(ai7_thumbnail(&ai8(&thumb.replace("%ff00", "%zz00"), "\n")).is_none(), "not hexadecimal");
        assert!(ai7_thumbnail(&ai8("", "\n")).is_none());
    }

    /// The thumbnail the XMP metadata of a PDF holds is read (a JPEG, its
    /// base64 in lines ended by `&#xA;`); not whole, it is not.
    #[test]
    fn the_thumbnail_in_xmp_metadata_is_read() {
        let jpeg = jpeg(8, 4, [0, 0, 255]);
        let file = Made { thumbnail: Some(jpeg.clone()), ..Default::default() }.bytes();
        assert_eq!(xmp_thumbnail(&file).as_deref(), Some(jpeg.as_slice()));
        let img = thumbnail(&file).expect("not decoded").to_rgb8();
        assert_eq!(img.dimensions(), (8, 4));
        let [r, g, b] = img.get_pixel(4, 2).0;
        assert!(r < 40 && g < 40 && b > 200, "{:?}", [r, g, b]);
        let end = find(&file, b"</xmpGImg:image>").unwrap();
        assert_eq!(xmp_thumbnail(&file[..end - 10]), None, "cut short");
        assert!(thumbnail(&Made::default().bytes()).is_none());
    }

    /// The bitmaps a page is drawn into (Direct2D's, on WARP) may be as
    /// long as a texture of FileR's (32,768 pixels at most with the
    /// graphics cards there are), past a Direct3D 11 texture's 16,384: a
    /// page is drawn as long as the texture it is shown with (#615, the
    /// third review's 6).
    #[test]
    fn a_page_is_drawn_as_long_as_a_texture_may_be() {
        use windows::Win32::Graphics::Direct2D::Common::{D2D1_ALPHA_MODE_PREMULTIPLIED, D2D1_PIXEL_FORMAT, D2D_SIZE_U};
        use windows::Win32::Graphics::Direct2D::{D2D1_BITMAP_OPTIONS_TARGET, D2D1_BITMAP_PROPERTIES1};
        use windows::Win32::Graphics::Dxgi::Common::DXGI_FORMAT_B8G8R8A8_UNORM;
        super::winrt();
        let r = super::Renderer::new().unwrap();
        let most = unsafe { r.dc.GetMaximumBitmapSize() };
        assert!(most >= 32768, "{most}");
        let props = D2D1_BITMAP_PROPERTIES1 {
            pixelFormat: D2D1_PIXEL_FORMAT { format: DXGI_FORMAT_B8G8R8A8_UNORM, alphaMode: D2D1_ALPHA_MODE_PREMULTIPLIED },
            dpiX: 96.0,
            dpiY: 96.0,
            bitmapOptions: D2D1_BITMAP_OPTIONS_TARGET,
            colorContext: std::mem::ManuallyDrop::new(None),
        };
        assert!(unsafe { r.dc.CreateBitmap(D2D_SIZE_U { width: 4, height: 32768 }, None, 0, &props) }.is_ok());
    }
}
