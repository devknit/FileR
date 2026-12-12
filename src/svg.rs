//! SVG and SVGZ files drawn into pixels for the inspector (#614).
//!
//! FileR reads the file and unpacks an SVGZ (`text`); a worker process
//! (`render`) parses and draws it, as resvg draws it whole. What a file
//! made to be heavy could take (memory, stack, time) is not weighed here:
//! it is bounded by the worker's process, and ends that process, not
//! FileR. It reads no other file: an `<image>` naming one (a path, a share,
//! `file:`) is left out, one it holds (`data:`) is drawn.

use crate::render::Placed;
use resvg::tiny_skia::{self, Transform};
use resvg::usvg;
use std::sync::OnceLock;

/// The largest SVG or SVGZ file drawn (a larger one is shown as its text).
pub const FILE_LIMIT: u64 = 16 * 1024 * 1024;

/// The most text an SVGZ is unpacked to: a few kilobytes may unpack to
/// gigabytes.
pub const TEXT_LIMIT: u64 = 16 * 1024 * 1024;

/// The text of the SVG or SVGZ file of `bytes`, unpacked if it is gzip
/// (SVGZ): no more than `TEXT_LIMIT`. Done by FileR, not the worker (it
/// is sent no more than that).
pub fn text(bytes: Vec<u8>) -> Result<Vec<u8>, ()> {
    use std::io::Read;
    if !bytes.starts_with(&[0x1f, 0x8b]) {
        return if bytes.len() as u64 <= TEXT_LIMIT { Ok(bytes) } else { Err(()) };
    }
    let mut text = Vec::new();
    flate2::read::GzDecoder::new(&bytes[..]).take(TEXT_LIMIT + 1).read_to_end(&mut text).map_err(|_| ())?;
    if text.len() as u64 > TEXT_LIMIT {
        return Err(());
    }
    Ok(text)
}

/// The system's fonts, listed the first time text is drawn (in the
/// worker), and kept: the list of the 430 faces of Windows 11 took 25 ms
/// and 0.2 MB. The fonts are mapped, not read; a face text uses is copied
/// only while its SVG is drawn (Yu Gothic: about 15 MB).
fn fonts() -> &'static usvg::FontdbResolver {
    static FONTS: OnceLock<usvg::FontdbResolver> = OnceLock::new();
    FONTS.get_or_init(usvg::FontdbResolver::system)
}

/// The tree of an SVG's text (UTF-8, its BOM left out), its `systemLanguage`
/// chosen for `lang`: none if it is not one or is broken. In the worker.
pub fn parse(text: &[u8], lang: &str) -> Option<usvg::Tree> {
    parse_with(text, lang, fonts())
}

fn parse_with(text: &[u8], lang: &str, fonts: &dyn usvg::FontResolver) -> Option<usvg::Tree> {
    let text = text.strip_prefix(b"\xef\xbb\xbf").unwrap_or(text);
    let options = usvg::Options { languages: vec![lang.into(), "en".into()], ..Default::default() };
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            // An image it holds: a PNG, JPEG, GIF or WebP, or an SVG (taken
            // as this one is, naming no other file; not an SVGZ).
            resolve_data: usvg::ImageHrefResolver::default_data_resolver(),
            // A file it names (a path, relative or not, a share, `file:`)
            // is not read: nor a drive that does not answer waited for.
            resolve_string: Box::new(|_, _, _| None),
        },
        font: fonts,
    };
    usvg::Tree::from_data(text, &options, &resolvers).ok()
}

/// The size of `tree`: its width and height (or its view box's), in its
/// units (CSS pixels).
pub fn size(tree: &usvg::Tree) -> [f32; 2] {
    [tree.size().width(), tree.size().height()]
}

/// Draws `tree` as `at` places it, whole with `resvg::render`: its pixels,
/// RGBA not multiplied by alpha (as images are decoded). In the worker.
pub fn draw(tree: &usvg::Tree, at: &Placed) -> Option<Vec<u8>> {
    let mut pixmap = tiny_skia::Pixmap::new(at.size[0], at.size[1])?;
    let ts = Transform::from_row(at.scale, 0.0, 0.0, at.scale, -(at.at[0] as f32), -(at.at[1] as f32));
    resvg::render(tree, ts, &mut pixmap.as_mut());
    Some(unmultiplied(&pixmap))
}

/// tiny-skia multiplies by alpha in sRGB, egui in linear light: taken apart
/// again, the pixels are shown as a PNG of them is.
fn unmultiplied(pixmap: &tiny_skia::Pixmap) -> Vec<u8> {
    pixmap
        .pixels()
        .iter()
        .flat_map(|p| {
            let c = p.demultiply();
            [c.red(), c.green(), c.blue(), c.alpha()]
        })
        .collect()
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use crate::render::{placed, View, PIXEL_CAP};
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// An SVG drawn in this process, as the worker draws it.
    pub struct Drawn {
        pub full: [f32; 2],
        pub size: [u32; 2],
        pub rgba: Vec<u8>,
    }

    pub fn drawn_here(svg: &[u8], view: View) -> Option<Drawn> {
        let tree = parse(svg, "en")?;
        let at = placed(size(&tree), &view, 16384)?;
        let rgba = draw(&tree, &at)?;
        Some(Drawn { full: size(&tree), size: at.size, rgba })
    }

    fn at(scale: f32) -> View {
        View { scale, fit: None, part: None, cap: PIXEL_CAP }
    }

    fn drawn(svg: impl AsRef<[u8]>, scale: f32) -> Drawn {
        drawn_here(svg.as_ref(), at(scale)).expect("not drawn")
    }

    fn broken(svg: impl AsRef<[u8]>) -> bool {
        drawn_here(svg.as_ref(), at(1.0)).is_none()
    }

    pub fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
        let k = ((y * width + x) * 4) as usize;
        rgba[k..k + 4].try_into().unwrap()
    }

    fn px(d: &Drawn, x: u32, y: u32) -> [u8; 4] {
        pixel(&d.rgba, d.size[0], x, y)
    }

    pub fn gzip(bytes: &[u8]) -> Vec<u8> {
        use std::io::Write;
        let mut z = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        z.write_all(bytes).unwrap();
        z.finish().unwrap()
    }

    pub fn base64(bytes: &[u8]) -> String {
        const A: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for c in bytes.chunks(3) {
            let n = (u32::from(c[0]) << 16) | (u32::from(*c.get(1).unwrap_or(&0)) << 8) | u32::from(*c.get(2).unwrap_or(&0));
            for k in 0..4 {
                out.push(if k <= c.len() { char::from(A[(n >> (18 - 6 * k) & 63) as usize]) } else { '=' });
            }
        }
        out
    }

    pub fn png(w: u32, h: u32, px: [u8; 4]) -> Vec<u8> {
        let mut bytes = Vec::new();
        image::RgbaImage::from_pixel(w, h, image::Rgba(px)).write_to(&mut std::io::Cursor::new(&mut bytes), image::ImageFormat::Png).unwrap();
        bytes
    }

    const SVG: &str = "<svg xmlns='http://www.w3.org/2000/svg' width='30' height='20'><rect width='30' height='20' fill='#f00'/></svg>";

    #[test]
    fn an_svg_is_drawn_at_the_scale_asked_and_keeps_its_size() {
        let d = drawn(SVG, 1.5);
        assert_eq!(d.full, [30.0, 20.0], "its own size");
        assert_eq!(d.size, [45, 30], "drawn at 150 %");
        assert_eq!(d.rgba.len(), 45 * 30 * 4);
        assert_eq!(px(&d, 20, 15), [255, 0, 0, 255]);
        assert_eq!(drawn(SVG, 1.0).size, [30, 20]);
        // Only a view box: its size.
        let d = drawn("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 64 48'><circle cx='32' cy='24' r='10'/></svg>", 1.0);
        assert_eq!((d.full, d.size), ([64.0, 48.0], [64, 48]));
    }

    #[test]
    fn what_is_partly_transparent_is_not_multiplied_by_its_alpha() {
        let d = drawn("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='4' height='4' fill='#ff8000' fill-opacity='0.5'/></svg>", 1.0);
        let [r, g, b, a] = px(&d, 2, 2);
        assert_eq!((r, b), (255, 0));
        assert!(g.abs_diff(128) <= 1 && a.abs_diff(128) <= 1, "{:?}", [r, g, b, a]);
        assert_eq!(px(&drawn("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'/>", 1.0), 1, 1), [0, 0, 0, 0], "nothing drawn: transparent");
    }

    #[test]
    fn an_svgz_is_unpacked_but_no_further_than_the_limit() {
        assert_eq!(text(gzip(SVG.as_bytes())).unwrap(), SVG.as_bytes());
        assert_eq!(text(SVG.into()).unwrap(), SVG.as_bytes(), "not packed");
        // A few kilobytes unpacking past the limit (of spaces in a comment).
        let bomb = gzip(format!("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><!--{}--></svg>", " ".repeat(TEXT_LIMIT as usize)).as_bytes());
        assert!(bomb.len() < 100_000, "{}", bomb.len());
        assert!(text(bomb).is_err());
        assert!(text(vec![0x1f, 0x8b, 8, 0, 1, 2, 3]).is_err(), "a broken gzip");
        assert!(text(vec![b' '; TEXT_LIMIT as usize + 1]).is_err(), "too long");
        // Not unpacked by the worker (usvg would, with no limit).
        assert!(broken(gzip(SVG.as_bytes())));
    }

    #[test]
    fn broken_svgs_are_not_drawn() {
        for svg in ["", "not an SVG", "<svg xmlns='http://www.w3.org/2000/svg' width='4'", "<html><body/></html>", "<svg xmlns='http://www.w3.org/2000/svg' width='0' height='0'/>"] {
            assert!(broken(svg), "{svg:?} drawn");
        }
        assert!(broken(png(2, 2, [1, 2, 3, 4])), "an image of another kind");
        assert!(broken([0xff, 0xfe, b'<', 0]), "not UTF-8");
        // A BOM is not in its way.
        assert_eq!(drawn(format!("\u{feff}{SVG}"), 1.0).full, [30.0, 20.0]);
    }

    /// A file it names, relative, absolute, `file:` or on a share, is not
    /// read (nor its server asked); an image it holds is drawn.
    #[test]
    fn files_an_svg_names_are_not_read_but_images_it_holds_are_drawn() {
        let dir = std::env::temp_dir().join(format!("filer_svg_href_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("red.png"), png(4, 4, [255, 0, 0, 255])).unwrap();
        let abs = dir.join("red.png").display().to_string();
        let file_uri = format!("file:///{}", abs.replace('\\', "/"));
        for href in ["red.png", abs.as_str(), file_uri.as_str(), r"\\filer-test.invalid\share\red.png", "//filer-test.invalid/share/red.png"] {
            let svg = format!("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><image href='{href}' width='4' height='4'/></svg>");
            let start = std::time::Instant::now();
            let d = drawn(svg, 1.0);
            assert_eq!(px(&d, 2, 2), [0, 0, 0, 0], "{href} read");
            assert!(start.elapsed() < std::time::Duration::from_secs(2), "{href} waited for");
        }
        let held = format!("data:image/png;base64,{}", base64(&png(4, 4, [255, 0, 0, 255])));
        let d = drawn(format!("<svg xmlns='http://www.w3.org/2000/svg' xmlns:xlink='http://www.w3.org/1999/xlink' width='4' height='4'><image xlink:href='{held}' width='4' height='4'/></svg>"), 1.0);
        assert_eq!(px(&d, 2, 2), [255, 0, 0, 255], "the image it holds");
        // An SVG it holds, naming a file: drawn, the file not read.
        let inner = format!("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><rect width='2' height='4' fill='lime'/><image href='{abs}' x='2' width='2' height='4'/></svg>");
        let d = drawn(format!("<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><image href='data:image/svg+xml;base64,{}' width='4' height='4'/></svg>", base64(inner.as_bytes())), 1.0);
        assert_eq!((px(&d, 0, 2), px(&d, 3, 2)), ([0, 255, 0, 255], [0, 0, 0, 0]));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Counts how often fonts are asked for, having none.
    struct Asked(AtomicUsize);

    impl usvg::FontResolver for Asked {
        fn select_font(&self, _: &usvg::Font) -> Option<usvg::FontKey> {
            self.0.fetch_add(1, Ordering::Relaxed);
            None
        }
        fn select_fallback(&self, _: char, _: &usvg::Font, _: &[usvg::FontKey]) -> Option<usvg::FontKey> {
            None
        }
        fn load(&self, _: usvg::FontKey) -> Option<usvg::FontData> {
            None
        }
    }

    #[test]
    fn fonts_are_asked_for_only_by_text() {
        let asked = Asked(AtomicUsize::new(0));
        assert!(parse_with(SVG.as_bytes(), "en", &asked).is_some());
        assert_eq!(asked.0.load(Ordering::Relaxed), 0, "asked without text");
        assert!(parse_with(b"<svg xmlns='http://www.w3.org/2000/svg' width='40' height='20'><text y='15'>Hi</text></svg>", "en", &asked).is_some());
        assert!(asked.0.load(Ordering::Relaxed) > 0, "not asked for text");
    }

    #[test]
    fn text_is_drawn_with_the_system_fonts() {
        let d = drawn("<svg xmlns='http://www.w3.org/2000/svg' width='120' height='40'><text x='4' y='28' font-size='24' font-family='Yu Gothic, sans-serif'>日本 Ab</text></svg>", 1.0);
        let inked = d.rgba.chunks(4).filter(|p| p[3] > 128).count();
        assert!(inked > 100, "{inked} pixels inked");
    }

    /// The `systemLanguage` of the language FileR is shown in is chosen.
    #[test]
    fn the_language_of_filer_is_chosen() {
        let svg = "<svg xmlns='http://www.w3.org/2000/svg' width='4' height='4'><switch><rect systemLanguage='ja' width='4' height='4' fill='red'/><rect width='4' height='4' fill='blue'/></switch></svg>";
        let tree = |lang: &str| parse(svg.as_bytes(), lang).unwrap();
        let px = |lang: &str| {
            let t = tree(lang);
            let rgba = draw(&t, &placed(size(&t), &at(1.0), 64).unwrap()).unwrap();
            pixel(&rgba, 4, 1, 1)
        };
        assert_eq!(px("ja"), [255, 0, 0, 255]);
        assert_eq!(px("en"), [0, 0, 255, 255]);
    }
}
