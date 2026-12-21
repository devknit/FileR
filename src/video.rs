//! Videos, shown in the inspector by their first frame (#640), or one
//! further in if it shows nothing (a video fading in from black): as they
//! are shown when played (their pixels' shape and their turning taken), at
//! the size asked for. Read by Windows' Media Foundation, with the codecs
//! Windows has (FileR brings none), in the worker (see `render`): their
//! bytes asked of FileR as they are read (see `render::fetch`).
//!
//! A video's reader is kept from its opening to its first drawing only:
//! Media Foundation reads ahead on threads of its own, and the bytes of a
//! file served are only read while a request is answered. Drawn again (at
//! another zoom), it is opened again; between drawings, the worker holds
//! no decoder.

use crate::render::{Flaw, Media, Placed};
use windows::core::{Interface, GUID, PCWSTR};
use windows::Win32::Media::MediaFoundation::*;

/// A video opened to be drawn: what is known of its first video stream.
pub struct Video {
    /// The bytes of its file.
    len: u64,
    /// The reader it was opened with, for its first drawing.
    reader: std::cell::RefCell<Option<Reader>>,
    /// Its frames' pixels, as they are read (RGB32).
    frame: [u32; 2],
    /// Its pixels' shape: their width over their height.
    par: [u32; 2],
    /// How it is turned clockwise as it is shown: 0, 90, 180 or 270.
    turned: u32,
    /// Its size as it is shown, in its rows (its pixels as wide as shown).
    size: [f32; 2],
    media: Media,
    /// The frame drawn, once it was drawn: drawn again, the same.
    shown: std::cell::Cell<Option<Shown>>,
}

/// Which frame of a video is shown (see `shown_frame`): the one read after
/// `skipped` others, from `at` (in 100 ns: the key frame there, or the one
/// before; from its start if none).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Shown {
    at: u64,
    skipped: u32,
}

impl Shown {
    const FIRST: Shown = Shown { at: 0, skipped: 0 };
}

/// Opens the video of `len` bytes FileR serves (see `render::fetch`): not
/// one Windows reads (or has the codec of), `Flaw::Unsupported`. In the
/// worker.
pub fn open(len: u64) -> Result<Video, Flaw> {
    let (reader, read) = Reader::open(len)?;
    let Read { frame, par, turned, media } = read;
    let wide = f64::from(frame[0]) * f64::from(par[0]) / f64::from(par[1]);
    let size = if turned % 180 == 90 { [f64::from(frame[1]), wide] } else { [wide, f64::from(frame[1])] };
    let size = size.map(|v| v as f32);
    if !size.iter().all(|v| v.is_finite() && *v >= 1.0) {
        return Err(Flaw::Broken);
    }
    Ok(Video { len, reader: Some(reader).into(), frame, par, turned, size, media, shown: None.into() })
}

impl Video {
    pub fn size(&self) -> [f32; 2] {
        self.size
    }

    pub fn media(&self) -> Media {
        self.media
    }
}

/// Draws the frame of `video` shown (see `shown_frame`) as `at` places it
/// (its units its rows): RGBA, opaque. None if it could not be. In the
/// worker.
pub fn draw(video: &Video, at: &Placed) -> Option<Vec<u8>> {
    let taken = video.reader.borrow_mut().take();
    let reader = match taken {
        Some(reader) => reader,
        None => Reader::open(video.len).ok()?.0,
    };
    let px = match shown_frame(&reader, video) {
        Looked::Found(frame) => frame.pixels(video, at),
        Looked::Nothing => return None,
        // Its first, read again, opened again (sought, its decoder would
        // take as much memory as it does decoding every frame).
        Looked::Past => {
            drop(reader);
            let reader = Reader::open(video.len).ok()?.0;
            let frame = first_frame(&reader.reader)?;
            let px = frame.pixels(video, at);
            drop(frame);
            drop(reader);
            return Some(px);
        }
    };
    // Let go of (its decoder with it) before the answer, while what it
    // reads ahead can still be read.
    drop(reader);
    Some(px)
}

/// Where a frame is looked for past a first one showing nothing (see
/// `shown_frame`), its decoder decoding every frame: at these hundredths
/// of how long it plays (the key frame there, or the one before). Decoding
/// key frames only, the next key frames, as many: not sought, as its
/// decoder would then take as much memory as it does decoding every frame
/// (450 MB, not 170, for 4500 × 3000).
const LOOKED_AT: [u64; 3] = [10, 30, 50];

/// A frame looked for (see `shown_frame`).
enum Looked {
    Found(Frame),
    /// None could be read.
    Nothing,
    /// Its end was read looking further in than its first frame (which
    /// is shown, read again).
    Past,
}

/// The frame of `video` shown, read from `reader` (just opened): its first,
/// or, if it shows nothing (all of a color, a video fading in from black),
/// the first found further in (`LOOKED_AT`) showing something; if none
/// does, the last looked at (as Windows' thumbnail of a video fading in to
/// a color shows the color). Drawn again, the one drawn.
fn shown_frame(reader: &Reader, video: &Video) -> Looked {
    let found = |frame: Option<Frame>| frame.map_or(Looked::Nothing, Looked::Found);
    if let Some(shown) = video.shown.get() {
        return found(frame_of(&reader.reader, shown));
    }
    let Some(first) = first_frame(&reader.reader) else { return Looked::Nothing };
    video.shown.set(Some(Shown::FIRST));
    if !first.blank() || video.media.duration == 0 {
        return Looked::Found(first);
    }
    // Let go of before the next is read (the reader's frames may be few).
    drop(first);
    for (i, hundredths) in (1..).zip(LOOKED_AT) {
        let (shown, frame) = match reader.keys_only {
            true => (Shown { at: 0, skipped: i }, first_frame(&reader.reader)),
            false => {
                let at = video.media.duration / 100 * hundredths;
                (Shown { at, skipped: 0 }, frame_at(&reader.reader, at))
            }
        };
        let Some(frame) = frame else { return Looked::Past };
        if !frame.blank() || i == LOOKED_AT.len() as u32 {
            video.shown.set(Some(shown));
            return Looked::Found(frame);
        }
    }
    Looked::Nothing
}

/// The frame `shown` read from `reader` (just opened).
fn frame_of(reader: &IMFSourceReader, shown: Shown) -> Option<Frame> {
    let mut frame = match shown.at {
        0 => first_frame(reader),
        at => frame_at(reader, at),
    };
    for _ in 0..shown.skipped {
        drop(frame);
        frame = first_frame(reader);
    }
    frame
}

/// The first frame read from `reader` from `at` (in 100 ns): the key frame
/// there, or the one before.
fn frame_at(reader: &IMFSourceReader, at: u64) -> Option<Frame> {
    let at = windows::core::PROPVARIANT::from(i64::try_from(at).ok()?);
    unsafe { reader.SetCurrentPosition(&GUID::zeroed(), &at) }.map_err(|e| flaw(&e)).ok()?;
    first_frame(reader)
}

/// How many readings a first frame is looked for in (each may tell of no
/// frame: a stream's gap).
const READINGS: usize = 64;

/// The first frame read from `reader`: None if there is none.
fn first_frame(reader: &IMFSourceReader) -> Option<Frame> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    for _ in 0..READINGS {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        if let Err(e) = unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)) } {
            flaw(&e);
            return None;
        }
        if flags & (MF_SOURCE_READERF_ERROR.0 | MF_SOURCE_READERF_ENDOFSTREAM.0) as u32 != 0 {
            return None;
        }
        let Some(sample) = sample else { continue };
        // Its size as decoded, told again as the first frame is read: of
        // the blocks it is coded in (1920 × 1088 for 1080 rows), what is
        // shown of it in them told by its aperture. And how far each row
        // is from the one before.
        let decoded = unsafe { reader.GetCurrentMediaType(stream) }.ok()?;
        let frame = size_of(&decoded)?;
        let area = aperture(&decoded, frame).unwrap_or([0, 0, frame[0], frame[1]]);
        let stride = unsafe { decoded.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.map_or(frame[0] as i32 * 4, |s| s as i32);
        let buffer = unsafe { sample.ConvertToContiguousBuffer() }.map_err(|e| flaw(&e)).ok()?;
        return Frame::lock(buffer, frame, area, stride);
    }
    None
}

/// The part of the frames of `size` pixels a media type says is shown (its
/// minimum display aperture): x, y, width and height. None if it says none
/// within them.
fn aperture(t: &IMFMediaType, size: [u32; 2]) -> Option<[u32; 4]> {
    let mut area = MFVideoArea::default();
    let blob = unsafe { std::slice::from_raw_parts_mut(&mut area as *mut MFVideoArea as *mut u8, std::mem::size_of::<MFVideoArea>()) };
    unsafe { t.GetBlob(&MF_MT_MINIMUM_DISPLAY_APERTURE, blob, None) }.ok()?;
    let at = [area.OffsetX.value, area.OffsetY.value].map(|v| u32::try_from(v).ok());
    let [Some(x), Some(y)] = at else { return None };
    let [w, h] = [area.Area.cx, area.Area.cy].map(|v| u32::try_from(v).unwrap_or(0));
    (w > 0 && h > 0 && x + w <= size[0] && y + h <= size[1]).then_some([x, y, w, h])
}

/// A frame's pixels, locked in their buffer (RGB32: B, G, R and a byte
/// unused).
struct Frame {
    buffer: IMFMediaBuffer,
    /// Locked as a 2D buffer (else as a buffer).
    two: Option<IMF2DBuffer>,
    /// Its first row, and how far each is from the one before (less than
    /// none, from the bottom up).
    first: *const u8,
    pitch: isize,
    /// The part of it shown (see `aperture`).
    area: [u32; 4],
}

impl Frame {
    /// Locks the frame of `size` pixels in `buffer`, its rows `stride`
    /// bytes apart (from the bottom up, less than none) if it does not
    /// tell, to read its part `area`.
    fn lock(buffer: IMFMediaBuffer, size: [u32; 2], area: [u32; 4], stride: i32) -> Option<Frame> {
        let row = size[0] as usize * 4;
        // Its rows, `pitch` apart from `first`, within the `len` bytes
        // from `start`.
        let within = |start: *mut u8, len: u32, first: *mut u8, pitch: i32| {
            let (start, first) = (start as usize, first as usize);
            let last = first as isize + pitch as isize * (size[1] as isize - 1);
            let (low, high) = (first.min(last as usize), first.max(last as usize));
            start != 0 && pitch.unsigned_abs() as usize >= row && last >= 0 && low >= start && high + row <= start + len as usize
        };
        if let Ok(two) = buffer.cast::<IMF2DBuffer2>() {
            let (mut first, mut pitch, mut start, mut len) = (std::ptr::null_mut(), 0i32, std::ptr::null_mut(), 0u32);
            if unsafe { two.Lock2DSize(MF2DBuffer_LockFlags_Read, &mut first, &mut pitch, &mut start, &mut len) }.is_ok() {
                if !within(start, len, first, pitch) {
                    let _ = unsafe { two.Unlock2D() };
                    return None;
                }
                return Some(Frame { buffer, two: Some(two.into()), first, pitch: pitch as isize, area });
            }
        }
        let mut start = std::ptr::null_mut();
        let mut len = 0u32;
        unsafe { buffer.Lock(&mut start, None, Some(&mut len)) }.ok()?;
        let first = match stride < 0 {
            true => start.wrapping_add(stride.unsigned_abs() as usize * (size[1] as usize - 1)),
            false => start,
        };
        if !within(start, len, first, stride) {
            let _ = unsafe { buffer.Unlock() };
            return None;
        }
        Some(Frame { buffer, two: None, first, pitch: stride as isize, area })
    }

    /// Whether it shows nothing: its pixels, looked at here and there (16
    /// × 16 of them), all near the same light.
    fn blank(&self) -> bool {
        let [_, _, w, h] = self.area;
        let (mut darkest, mut lightest) = (u32::MAX, 0);
        for j in 0..16 {
            let row = self.row((h - 1) * j / 15);
            for i in 0..16 {
                let x = ((w - 1) * i / 15) as usize * 4;
                let light = (u32::from(row[x + 2]) * 2 + u32::from(row[x + 1]) * 5 + u32::from(row[x])) / 8;
                darkest = darkest.min(light);
                lightest = lightest.max(light);
            }
        }
        lightest - darkest <= BLANK
    }

    /// The row `y` of the part of it shown.
    fn row(&self, y: u32) -> &[u8] {
        let [x0, y0, w, _] = self.area;
        unsafe { std::slice::from_raw_parts(self.first.offset((y0 + y) as isize * self.pitch).add(x0 as usize * 4), w as usize * 4) }
    }

    /// Its pixels as `at` places them of `video` shown: each the mean of
    /// those it covers (smaller), or the one under its middle (larger).
    fn pixels(&self, video: &Video, at: &Placed) -> Vec<u8> {
        let [_, _, fw, fh] = self.area;
        let scale = f64::from(at.scale);
        let wide = f64::from(video.par[0]) / f64::from(video.par[1]);
        // Each frame's size may differ from the first known (as it is
        // decoded): its rows and columns spread over the size shown.
        let stretch = [f64::from(video.frame[0]) / f64::from(fw), f64::from(video.frame[1]) / f64::from(fh)];
        let sideways = video.turned % 180 == 90;
        // Along what is shown across, the frame's rows (turned) or its
        // columns; and backwards, as it is turned.
        let (x_side, x_scale) = if sideways { (fh, scale * stretch[1]) } else { (fw, scale * wide * stretch[0]) };
        let (y_side, y_scale) = if sideways { (fw, scale * wide * stretch[0]) } else { (fh, scale * stretch[1]) };
        let (x_back, y_back) = match video.turned {
            90 => (true, false),
            180 => (true, true),
            270 => (false, true),
            _ => (false, false),
        };
        let back = |spans: Vec<(u32, u32)>, side: u32, back: bool| -> Vec<(u32, u32)> {
            if back {
                spans.into_iter().map(|(a, b)| (side - b, side - a)).collect()
            } else {
                spans
            }
        };
        let xs = back(crate::psd::spans(at.at[0], at.size[0] as usize, x_side, x_scale), x_side, x_back);
        let ys = back(crate::psd::spans(at.at[1], at.size[1] as usize, y_side, y_scale), y_side, y_back);
        let mut out = Vec::with_capacity(xs.len() * ys.len() * 4);
        for &(ya, yb) in &ys {
            for &(xa, xb) in &xs {
                let ((ra, rb), (ca, cb)) = if sideways { ((xa, xb), (ya, yb)) } else { ((ya, yb), (xa, xb)) };
                let mut sum = [0u64; 3];
                for r in ra..rb {
                    let row = self.row(r);
                    for px in row[ca as usize * 4..cb as usize * 4].chunks_exact(4) {
                        sum[0] += u64::from(px[2]);
                        sum[1] += u64::from(px[1]);
                        sum[2] += u64::from(px[0]);
                    }
                }
                let n = u64::from(rb - ra) * u64::from(cb - ca);
                out.extend(sum.map(|s| ((s + n / 2) / n) as u8));
                out.push(255);
            }
        }
        out
    }
}

impl Drop for Frame {
    fn drop(&mut self) {
        unsafe {
            let _ = match &self.two {
                Some(two) => two.Unlock2D(),
                None => self.buffer.Unlock(),
            };
        }
    }
}

/// How far apart in light (of 255) the pixels of a frame showing nothing
/// are at most (see `Frame::blank`).
const BLANK: u32 = 16;

/// What is read of a video opened (see `Video`).
struct Read {
    frame: [u32; 2],
    par: [u32; 2],
    turned: u32,
    media: Media,
}

/// Media Foundation's reader of a video served.
struct Reader {
    reader: IMFSourceReader,
    /// Its decoder decodes key frames only (see `thumbnails_only`).
    keys_only: bool,
}

impl Reader {
    /// Opens the video of `len` bytes FileR serves, to read its first
    /// video stream as RGB32 frames (only it: no sound is decoded).
    fn open(len: u64) -> Result<(Reader, Read), Flaw> {
        if !started() {
            return Err(Flaw::Unsupported);
        }
        let stream = crate::pdf::served(len);
        unsafe {
            let bytes = MFCreateMFByteStreamOnStream(&stream).map_err(|e| flaw(&e))?;
            let resolver = MFCreateSourceResolver().map_err(|e| flaw(&e))?;
            let mut kind = MF_OBJECT_INVALID;
            let mut object = None;
            // What it is told by its bytes (not by its name: none is given).
            let flags = MF_RESOLUTION_MEDIASOURCE.0 | MF_RESOLUTION_READ.0 | MF_RESOLUTION_CONTENT_DOES_NOT_HAVE_TO_MATCH_EXTENSION_OR_MIME_TYPE.0;
            resolver
                .CreateObjectFromByteStream(&bytes, PCWSTR::null(), flags as u32, None::<&windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore>, &mut kind, &mut object)
                .map_err(|e| flaw(&e))?;
            let source: IMFMediaSource = object.ok_or(Flaw::Broken)?.cast().map_err(|e| flaw(&e))?;
            let duration = source.CreatePresentationDescriptor().ok().and_then(|pd| pd.GetUINT64(&MF_PD_DURATION).ok()).unwrap_or(0);
            let mut attributes = None;
            MFCreateAttributes(&mut attributes, 1).map_err(|e| flaw(&e))?;
            let attributes = attributes.ok_or(Flaw::Broken)?;
            // Its frames turned into RGB32 by the reader.
            attributes.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1).map_err(|e| flaw(&e))?;
            // Shut down with it (it is the reader's).
            let reader = match MFCreateSourceReaderFromMediaSource(&source, &attributes) {
                Ok(reader) => reader,
                Err(e) => {
                    let _ = source.Shutdown();
                    return Err(flaw(&e));
                }
            };
            let video = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
            let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);
            // None: no picture in it.
            reader.SetStreamSelection(video, true).map_err(|e| flaw(&e))?;
            let native = reader.GetNativeMediaType(video, 0).map_err(|e| flaw(&e))?;
            let codec = native.GetGUID(&MF_MT_SUBTYPE).map(|g| codec_of(&g)).unwrap_or(0);
            let par = native.GetUINT64(&MF_MT_PIXEL_ASPECT_RATIO).ok().map(|v| [(v >> 32) as u32, v as u32]).filter(|[n, d]| {
                let r = f64::from(*n) / f64::from(*d);
                r.is_finite() && (1.0 / 16.0..=16.0).contains(&r)
            });
            let turned = native.GetUINT32(&MF_MT_VIDEO_ROTATION).ok().filter(|r| [90, 180, 270].contains(r)).unwrap_or(0);
            let rgb = MFCreateMediaType().map_err(|e| flaw(&e))?;
            rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| flaw(&e))?;
            rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(|e| flaw(&e))?;
            // No decoder for it (or none turning it into RGB32): a codec
            // Windows does not have.
            reader.SetCurrentMediaType(video, None, &rgb).map_err(|e| match e.code() {
                MF_E_TOPO_CODEC_NOT_FOUND | MF_E_INVALIDMEDIATYPE | MF_E_UNSUPPORTED_FORMAT | MF_E_NO_MORE_TYPES => Flaw::Unsupported,
                _ => flaw(&e),
            })?;
            let frame = reader.GetCurrentMediaType(video).ok().and_then(|t| size_of(&t)).ok_or(Flaw::Broken)?;
            let keys_only = thumbnails_only(&reader, video);
            Ok((Reader { reader, keys_only }, Read { frame, par: par.unwrap_or([1, 1]), turned, media: Media { duration, codec } }))
        }
    }
}

/// The frames' size a media type tells: None if it tells none.
fn size_of(t: &IMFMediaType) -> Option<[u32; 2]> {
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    let size = [(v >> 32) as u32, v as u32];
    (size[0] > 0 && size[1] > 0).then_some(size)
}

/// Has the decoder of `stream` decode its key frames only, as for a
/// thumbnail (if it can: whether it does): the decoder holds none of the
/// frames it would decode from them (a video of 4500 × 3000 decoded in 170
/// MB, not 1.4 GB). H.264's can; VP9's and HEVC's cannot (they take little
/// as they are).
fn thumbnails_only(reader: &IMFSourceReader, stream: u32) -> bool {
    let Ok(ex) = reader.cast::<IMFSourceReaderEx>() else { return false };
    let mut decoder = None;
    if unsafe { ex.GetTransformForStream(stream, 0, None, &mut decoder) }.is_err() {
        return false;
    }
    let Some(api) = decoder.and_then(|d| d.cast::<ICodecAPI>().ok()) else { return false };
    unsafe { api.SetValue(&CODECAPI_AVDecVideoThumbnailGenerationMode, &windows::core::VARIANT::from(1u32)) }.is_ok()
}

/// The FourCC of a video's codec told by `subtype` (MPEG-2's, `MPG2`): 0
/// for one not told so.
fn codec_of(subtype: &GUID) -> u32 {
    if *subtype == MFVideoFormat_MPEG2 {
        return u32::from_le_bytes(*b"MPG2");
    }
    // FourCCs are told as a GUID of this base.
    let base = GUID::from_u128(0x00000000_0000_0010_8000_00aa00389b71);
    if subtype.data2 == base.data2 && subtype.data3 == base.data3 && subtype.data4 == base.data4 {
        subtype.data1
    } else {
        0
    }
}

/// The name a codec is known by (its FourCC, see `codec_of`): None for
/// none.
pub fn codec_name(codec: u32) -> Option<String> {
    let four = codec.to_le_bytes();
    let mut upper = four;
    upper.make_ascii_uppercase();
    let known = match &upper {
        b"H264" | b"AVC1" | b"X264" => "H.264",
        b"HEVC" | b"H265" | b"HVC1" | b"HEV1" => "HEVC",
        b"VP80" => "VP8",
        b"VP90" => "VP9",
        b"AV01" => "AV1",
        b"WMV1" | b"WMV2" | b"WMV3" => "WMV",
        b"WVC1" => "VC-1",
        b"MP4V" | b"MP4S" | b"M4S2" | b"MP43" | b"XVID" | b"DIVX" | b"DX50" => "MPEG-4",
        b"MPG2" => "MPEG-2",
        b"MPG1" => "MPEG-1",
        b"MJPG" => "Motion JPEG",
        b"DVSD" | b"DVHD" | b"DVSL" | b"DV25" | b"DV50" => "DV",
        b"H263" => "H.263",
        _ => "",
    };
    if !known.is_empty() {
        return Some(known.into());
    }
    let shown = String::from_utf8_lossy(&four).trim_end().to_string();
    (codec != 0 && four.iter().all(|c| c.is_ascii_alphanumeric() || *c == b' ') && !shown.is_empty()).then_some(shown)
}

/// How long a video plays, `duration` in 100 ns, as it is told: m:ss
/// (h:mm:ss from an hour), to the second nearest (a second for less).
pub fn duration_shown(duration: u64) -> String {
    let s = ((duration + 5_000_000) / 10_000_000).max(u64::from(duration > 0));
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// Why it is not drawn: broken (or no picture in it), or not of a form
/// Windows reads. Out of memory, the worker ends as it does out of memory
/// elsewhere (FileR says it is too heavy).
fn flaw(e: &windows::core::Error) -> Flaw {
    let code = e.code();
    if code == windows::Win32::Foundation::E_OUTOFMEMORY {
        crate::render::out_of_memory();
    }
    if code == MF_E_UNSUPPORTED_BYTESTREAM_TYPE || code == MF_E_UNSUPPORTED_FORMAT {
        Flaw::Unsupported
    } else {
        Flaw::Broken
    }
}

/// Joins this thread to the multithreaded apartment (once), and starts
/// Media Foundation (once in the process, never shut down): false if
/// Windows has none. Its DLLs are loaded as they are used (see `build.rs`):
/// loaded first here, from System32 only, they are found loaded (not
/// looked for elsewhere, nor called if they are not there).
pub(crate) fn started() -> bool {
    thread_local! {
        static JOINED: () = unsafe {
            let _ = windows::Win32::System::Com::CoInitializeEx(None, windows::Win32::System::Com::COINIT_MULTITHREADED);
        };
    }
    JOINED.with(|_| {});
    static STARTED: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *STARTED.get_or_init(|| {
        use windows_sys::Win32::System::LibraryLoader::{LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32};
        let loaded = ["mfplat.dll", "mfreadwrite.dll"].iter().all(|dll| {
            let name: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
            !unsafe { LoadLibraryExW(name.as_ptr(), std::ptr::null_mut(), LOAD_LIBRARY_SEARCH_SYSTEM32) }.is_null()
        });
        loaded && unsafe { MFStartup(MF_VERSION, MFSTARTUP_LITE) }.is_ok()
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// The colors of the quarters of the frames `made` writes: its top
    /// left, top right, bottom left and bottom right.
    pub const QUARTERS: [[u8; 3]; 4] = [[220, 30, 30], [30, 200, 30], [30, 30, 220], [230, 230, 230]];

    /// Whether `px` (RGBA) is near `rgb` (as a video's codec keeps it).
    pub fn near(px: [u8; 4], rgb: [u8; 3]) -> bool {
        px[3] == 255 && (0..3).all(|c| px[c].abs_diff(rgb[c]) <= 40)
    }

    /// Writes to `path` a video (MP4, H.264) of 15 frames at 30 a second,
    /// each of `size` pixels of the shape `par`, turned `turned` as it is
    /// shown, and of four quarters (`QUARTERS`). False where Windows cannot
    /// write one, in GitHub's CI (`CI`; a Windows Server may lack Media
    /// Foundation): the test is skipped there, not elsewhere.
    pub fn made(path: &std::path::Path, size: [u32; 2], par: [u32; 2], turned: u32) -> bool {
        written(write(path, size, par, turned, 15, 0, &MFVideoFormat_H264))
    }

    /// Writes to `path` a video as `made` does, of `size` pixels, of 30
    /// frames, the first 12 black (fading in), a key frame every 5.
    pub fn made_fading(path: &std::path::Path, size: [u32; 2]) -> bool {
        written(write(path, size, [1, 1], 0, 30, 12, &MFVideoFormat_H264))
    }

    /// Writes to `path` a video as `made_fading` does, in HEVC (its
    /// decoder decodes every frame: a frame further in is sought). False
    /// where Windows has no HEVC encoder (one of the Store's), there and
    /// in CI.
    pub fn made_fading_hevc(path: &std::path::Path, size: [u32; 2]) -> bool {
        match write(path, size, [1, 1], 0, 30, 12, &MFVideoFormat_HEVC) {
            Ok(()) => true,
            Err(e) => {
                eprintln!("skipped: no HEVC video written ({e})");
                false
            }
        }
    }

    /// Whether a video was written (see `made`).
    fn written(done: windows::core::Result<()>) -> bool {
        match done {
            Ok(()) => true,
            Err(e) if std::env::var_os("CI").is_some() => {
                eprintln!("skipped: no video written ({e})");
                false
            }
            Err(e) => panic!("no video written: {e}"),
        }
    }

    /// Writes `frames` frames in `codec`, the first `black` black, with a
    /// key frame every 5 if any are.
    fn write(path: &std::path::Path, [w, h]: [u32; 2], [pn, pd]: [u32; 2], turned: u32, frames: i64, black: i64, codec: &GUID) -> windows::core::Result<()> {
        if !started() {
            return Err(windows::core::Error::new(windows::Win32::Foundation::E_NOTIMPL, "no Media Foundation"));
        }
        let _ = std::fs::remove_file(path);
        let url = windows::core::HSTRING::from(path);
        let size = (u64::from(w) << 32) | u64::from(h);
        let par = (u64::from(pn) << 32) | u64::from(pd);
        let rate = (30u64 << 32) | 1;
        unsafe {
            let writer = MFCreateSinkWriterFromURL(&url, None, None)?;
            let out = MFCreateMediaType()?;
            out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            out.SetGUID(&MF_MT_SUBTYPE, codec)?;
            out.SetUINT32(&MF_MT_AVG_BITRATE, 2_000_000)?;
            out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            out.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            out.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            out.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, par)?;
            if turned != 0 {
                out.SetUINT32(&MF_MT_VIDEO_ROTATION, turned)?;
            }
            let stream = writer.AddStream(&out)?;
            let input = MFCreateMediaType()?;
            input.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
            input.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
            input.SetUINT32(&MF_MT_INTERLACE_MODE, MFVideoInterlace_Progressive.0 as u32)?;
            input.SetUINT64(&MF_MT_FRAME_SIZE, size)?;
            input.SetUINT64(&MF_MT_FRAME_RATE, rate)?;
            input.SetUINT64(&MF_MT_PIXEL_ASPECT_RATIO, par)?;
            input.SetUINT32(&MF_MT_DEFAULT_STRIDE, w * 4)?;
            // A key frame every 5, told the encoder as it is made (the
            // media type's spacing is not taken).
            let mut encoding = None;
            MFCreateAttributes(&mut encoding, 1)?;
            let encoding = encoding.ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
            if black > 0 {
                encoding.SetUINT32(&CODECAPI_AVEncMPVGOPSize, 5)?;
            }
            writer.SetInputMediaType(stream, &input, &encoding)?;
            writer.BeginWriting()?;
            let len = w * h * 4;
            for f in 0..frames {
                let buffer = MFCreateMemoryBuffer(len)?;
                let mut p = std::ptr::null_mut();
                buffer.Lock(&mut p, None, None)?;
                let px = std::slice::from_raw_parts_mut(p, len as usize);
                for y in 0..h {
                    for x in 0..w {
                        let [r, g, b] = if f < black { [0, 0, 0] } else { QUARTERS[usize::from(y >= h / 2) * 2 + usize::from(x >= w / 2)] };
                        let o = ((y * w + x) * 4) as usize;
                        px[o..o + 4].copy_from_slice(&[b, g, r, 255]);
                    }
                }
                buffer.Unlock()?;
                buffer.SetCurrentLength(len)?;
                let sample = MFCreateSample()?;
                sample.AddBuffer(&buffer)?;
                sample.SetSampleTime(f * 333_333)?;
                sample.SetSampleDuration(333_333)?;
                writer.WriteSample(stream, &sample)?;
            }
            writer.Finalize()
        }
    }

    #[test]
    fn a_codec_is_named_by_its_fourcc() {
        let four = |s: &[u8; 4]| u32::from_le_bytes(*s);
        assert_eq!(codec_name(four(b"H264")).as_deref(), Some("H.264"));
        assert_eq!(codec_name(four(b"hevc")).as_deref(), Some("HEVC"));
        assert_eq!(codec_name(four(b"VP90")).as_deref(), Some("VP9"));
        assert_eq!(codec_name(four(b"MPG2")).as_deref(), Some("MPEG-2"));
        assert_eq!(codec_name(four(b"ABCD")).as_deref(), Some("ABCD"), "one not known, as it is");
        assert_eq!(codec_name(0), None);
        assert_eq!(codec_name(u32::from_le_bytes([1, 2, 3, 4])), None, "not letters");
        assert_eq!(codec_of(&MFVideoFormat_H264), four(b"H264"));
        assert_eq!(codec_of(&MFVideoFormat_MPEG2), four(b"MPG2"));
        assert_eq!(codec_of(&GUID::from_u128(0x12345678_0000_0000_0000_000000000000)), 0);
    }

    #[test]
    fn a_duration_is_shown_to_the_second() {
        let s = |secs: f64| duration_shown((secs * 1e7) as u64);
        assert_eq!(s(0.0), "0:00");
        assert_eq!(s(0.2), "0:01", "less than a second, a second");
        assert_eq!(s(4.06), "0:04");
        assert_eq!(s(59.5), "1:00");
        assert_eq!(s(754.4), "12:34");
        assert_eq!(s(3600.0 + 62.0), "1:01:02");
    }
}
