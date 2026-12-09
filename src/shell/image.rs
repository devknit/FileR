use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, SIZE};
use windows::Win32::Graphics::Gdi::{
    DeleteObject, GetDC, GetDIBits, GetObjectW, ReleaseDC, BITMAP, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS, HBITMAP,
};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF, SIIGBF_BIGGERSIZEOK, SIIGBF_ICONONLY,
    SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{GetIconInfo, HICON, ICONINFO};

use crate::win::wide;

/// RGBA pixels with premultiplied alpha.
#[derive(Debug)]
pub struct Image {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub(super) unsafe fn bitmap_to_image(hbmp: HBITMAP) -> Option<Image> {
    let mut bm = BITMAP::default();
    if GetObjectW(hbmp, std::mem::size_of::<BITMAP>() as i32, Some(&mut bm as *mut _ as *mut _)) == 0 {
        return None;
    }
    let (w, h) = (bm.bmWidth, bm.bmHeight.abs());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bi = BITMAPINFO::default();
    bi.bmiHeader = BITMAPINFOHEADER {
        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h,
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB.0,
        ..Default::default()
    };
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let hdc = GetDC(HWND::default());
    let lines = GetDIBits(hdc, hbmp, 0, h as u32, Some(buf.as_mut_ptr() as *mut _), &mut bi, DIB_RGB_COLORS);
    ReleaseDC(HWND::default(), hdc);
    if lines == 0 {
        return None;
    }
    let has_alpha = buf.chunks_exact(4).any(|p| p[3] != 0);
    // Shell bitmaps are usually premultiplied, but some (large folder icons)
    // carry straight alpha: a color channel above alpha gives that away.
    let straight = has_alpha && buf.chunks_exact(4).any(|p| p[0] > p[3] || p[1] > p[3] || p[2] > p[3]);
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        if !has_alpha {
            px[3] = 255;
        } else if straight {
            let a = px[3] as u16;
            for c in &mut px[..3] {
                *c = ((*c as u16 * a + 127) / 255) as u8;
            }
        }
    }
    Some(Image {
        width: w as usize,
        height: h as usize,
        rgba: buf,
    })
}

/// Icon (`thumbnail == false`) or thumbnail of a file system path or shell
/// parsing name (e.g. `::{20D04FE0-...}` for This PC), `size` in pixels.
pub fn item_image(path: &str, size: u32, thumbnail: bool) -> Option<Image> {
    // Not of a name the shell takes for another (`x` for `x.`, #592).
    if crate::fsutil::win32_alters(std::path::Path::new(path)) {
        return None;
    }
    unsafe {
        let w = wide(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags: SIIGBF = if thumbnail {
            SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK
        } else {
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK
        };
        let hbmp = when_ready(PENDING_TRIES, PENDING_WAIT, || factory.GetImage(SIZE { cx: size as i32, cy: size as i32 }, flags)).ok()?;
        let img = bitmap_to_image(hbmp);
        let _ = DeleteObject(hbmp);
        // A thumbnail may come larger than asked for (the next size Windows
        // keeps: 768 for 384 or 512): kept in the size asked for.
        if thumbnail {
            img.map(|img| fit_within(img, size))
        } else {
            img
        }
    }
}

/// The icon of a kind, `size` pixels: of files with extension `ext`
/// (lower-case, without the dot; empty for none), or of folders (`None`).
/// Taken by the name alone (SHGFI_USEFILEATTRIBUTES, as
/// `platform::shell_type_name`): no item is looked at, for one the shell
/// would take for another (`x` for `x.`, #596). From the system's image
/// list of the smallest size no smaller than `size` (the largest else).
pub fn kind_image(ext: Option<&str>, size: u32) -> Option<Image> {
    use windows::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL};
    use windows::Win32::UI::Controls::{IImageList, ILD_TRANSPARENT};
    use windows::Win32::UI::Shell::{SHGetFileInfoW, SHGetImageList, SHFILEINFOW, SHGFI_SYSICONINDEX, SHGFI_USEFILEATTRIBUTES, SHIL_EXTRALARGE, SHIL_JUMBO, SHIL_LARGE, SHIL_SMALL};
    use windows::Win32::UI::WindowsAndMessaging::DestroyIcon;
    let (name, attr) = match ext {
        None => ("folder".to_string(), FILE_ATTRIBUTE_DIRECTORY),
        Some("") => ("file".to_string(), FILE_ATTRIBUTE_NORMAL),
        Some(e) => (format!("file.{e}"), FILE_ATTRIBUTE_NORMAL),
    };
    unsafe {
        let w = wide(&name);
        let mut info = SHFILEINFOW::default();
        if SHGetFileInfoW(PCWSTR(w.as_ptr()), attr, Some(&mut info), std::mem::size_of::<SHFILEINFOW>() as u32, SHGFI_SYSICONINDEX | SHGFI_USEFILEATTRIBUTES) == 0 {
            return None;
        }
        let mut lists = Vec::new();
        for which in [SHIL_SMALL, SHIL_LARGE, SHIL_EXTRALARGE, SHIL_JUMBO] {
            let Ok(images) = SHGetImageList::<IImageList>(which as i32) else { continue };
            let (mut cx, mut cy) = (0, 0);
            if images.GetIconSize(&mut cx, &mut cy).is_err() {
                continue;
            }
            lists.push((images, cx));
            if cx >= size as i32 {
                break;
            }
        }
        unsafe fn image_in(images: &IImageList, index: i32) -> Option<Image> {
            let icon = images.GetIcon(index, ILD_TRANSPARENT.0).ok()?;
            let img = icon_to_image(icon);
            let _ = DestroyIcon(icon);
            img
        }
        let (images, _) = lists.last()?;
        let mut img = image_in(images, info.iIcon)?;
        // A kind with no picture of this size has the next smaller one in
        // its corner (7-Zip's .zip, .chm in the 256 pixels' list): that
        // one is taken, drawn larger, not the corner made smaller.
        if let [.., (smaller, cx), _] = lists.as_slice() {
            if opaque_within(&img, *cx as usize) {
                if let Some(s) = image_in(smaller, info.iIcon) {
                    img = s;
                }
            }
        }
        Some(fit_within(img, size))
    }
}

/// Whatever `img` shows lies in its top left `n` by `n` pixels.
fn opaque_within(img: &Image, n: usize) -> bool {
    img.rgba.len() == img.width * img.height * 4 && img.rgba.chunks_exact(4).enumerate().all(|(i, p)| p[3] == 0 || (i % img.width < n && i / img.width < n))
}

/// How many times an image the shell is still making (`E_PENDING`) is
/// asked for, and how long apart.
const PENDING_TRIES: u32 = 40;
const PENDING_WAIT: std::time::Duration = std::time::Duration::from_millis(25);
const E_PENDING: windows::core::HRESULT = windows::core::HRESULT(0x8000000Au32 as i32);

/// What `ask` gives once it no longer answers `E_PENDING` ("the data is not
/// yet available"): the shell now and then gives that for an icon it is
/// still making, and gives it a moment later (#509). Asked again `tries`
/// times in all, `wait` apart, with this thread's messages dispatched in
/// between (the shell may finish through them); the image would be taken
/// for none otherwise, and the icon cache would never ask for it again.
fn when_ready<T>(tries: u32, wait: std::time::Duration, mut ask: impl FnMut() -> windows::core::Result<T>) -> windows::core::Result<T> {
    let mut left = tries;
    loop {
        match ask() {
            Err(e) if e.code() == E_PENDING && left > 1 => {
                left -= 1;
                super::pump_messages();
                std::thread::sleep(wait);
            }
            r => return r,
        }
    }
}

/// `img` scaled down to no side longer than `size`, its shape kept (as it
/// is when it fits).
fn fit_within(img: Image, size: u32) -> Image {
    let longest = img.width.max(img.height);
    if longest <= size as usize || size == 0 || img.rgba.len() != img.width * img.height * 4 {
        return img;
    }
    let s = size as f64 / longest as f64;
    let (w, h) = (((img.width as f64 * s).round() as u32).max(1), ((img.height as f64 * s).round() as u32).max(1));
    let buf = image::RgbaImage::from_raw(img.width as u32, img.height as u32, img.rgba).unwrap_or_default();
    let small = image::imageops::thumbnail(&buf, w, h);
    Image { width: w as usize, height: h as usize, rgba: small.into_raw() }
}

pub(super) unsafe fn icon_to_image(icon: HICON) -> Option<Image> {
    let mut ii = ICONINFO::default();
    GetIconInfo(icon, &mut ii).ok()?;
    let img = bitmap_to_image(ii.hbmColor);
    if !ii.hbmColor.is_invalid() {
        let _ = DeleteObject(ii.hbmColor);
    }
    if !ii.hbmMask.is_invalid() {
        let _ = DeleteObject(ii.hbmMask);
    }
    img
}

/// Premultiplied RGBA → a top-down 32-bit DIB (premultiplied BGRA).
pub(super) unsafe fn image_to_hbitmap(img: &Image) -> Option<HBITMAP> {
    use windows::Win32::Graphics::Gdi::CreateDIBSection;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: img.width as i32,
            biHeight: -(img.height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let hbmp = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
    let dst = std::slice::from_raw_parts_mut(bits as *mut u8, img.width * img.height * 4);
    for (d, s) in dst.chunks_exact_mut(4).zip(img.rgba.chunks_exact(4)) {
        d[0] = s[2];
        d[1] = s[1];
        d[2] = s[0];
        d[3] = s[3];
    }
    Some(hbmp)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::shell::com_init;

    #[test]
    fn a_thumbnail_comes_no_larger_than_asked_for() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let dir = std::env::temp_dir().join(format!("filer_thumb_size_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("photo.jpg");
        image::RgbImage::from_pixel(1200, 900, image::Rgb([40, 120, 200])).save(&path).unwrap();
        let source = path.to_string_lossy();
        // Windows keeps 768 for these, and gave it as it is.
        for size in [256u32, 384, 512, 640] {
            let img = item_image(&source, size, true).expect("a thumbnail");
            assert!(img.width.max(img.height) <= size as usize, "asked for {size}: {}x{}", img.width, img.height);
            assert_eq!(img.rgba.len(), img.width * img.height * 4);
            // Where Windows cannot make thumbnails of photos (the release
            // runner), the file's icon comes instead: only the size is
            // its to keep there, not the photo's shape.
            let photo = img.rgba.chunks_exact(4).filter(|p| p[3] == 255 && p[0].abs_diff(40) <= 16 && p[1].abs_diff(120) <= 16 && p[2].abs_diff(200) <= 16).count();
            if photo * 2 < img.width * img.height {
                eprintln!("no thumbnail of the photo at {size} ({}x{}): its shape is not checked", img.width, img.height);
                continue;
            }
            assert!((img.width as i64 * 3 - img.height as i64 * 4).abs() <= 4, "its shape kept at {size}: {}x{}", img.width, img.height);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_larger_image_is_scaled_down_to_fit_and_a_smaller_one_kept() {
        let img = |w: usize, h: usize| Image { width: w, height: h, rgba: vec![255; w * h * 4] };
        let s = fit_within(img(768, 576), 384);
        assert_eq!((s.width, s.height, s.rgba.len()), (384, 288, 384 * 288 * 4));
        let s = fit_within(img(576, 768), 512);
        assert_eq!((s.width, s.height), (384, 512));
        let s = fit_within(img(200, 100), 256);
        assert_eq!((s.width, s.height), (200, 100), "not made larger");
    }

    #[test]
    fn an_image_the_shell_is_still_making_is_asked_for_again() {
        let wait = std::time::Duration::from_millis(1);
        let fail = windows::core::Error::from(windows::Win32::Foundation::E_FAIL);
        // Not yet available twice, then made: the image, not none (#509).
        let mut calls = 0;
        let r = when_ready(PENDING_TRIES, wait, || {
            calls += 1;
            if calls < 3 { Err(windows::core::Error::from(E_PENDING)) } else { Ok(7) }
        });
        assert_eq!((r.ok(), calls), (Some(7), 3));
        // Never available: given up after the tries.
        let mut calls = 0;
        let r: windows::core::Result<()> = when_ready(5, wait, || {
            calls += 1;
            Err(windows::core::Error::from(E_PENDING))
        });
        assert_eq!((r.err().map(|e| e.code()), calls), (Some(E_PENDING), 5));
        // Another failure is not asked again.
        let mut calls = 0;
        let r: windows::core::Result<()> = when_ready(5, wait, || {
            calls += 1;
            Err(fail.clone())
        });
        assert!(r.is_err());
        assert_eq!(calls, 1);
    }

    #[test]
    fn icons_for_files_and_virtual_folders() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let exe = std::env::current_exe().unwrap();
        let img = item_image(&exe.to_string_lossy(), 32, false).expect("exe icon");
        assert!(img.width >= 16 && img.rgba.len() == img.width * img.height * 4);
        assert!(item_image("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 16, false).is_some());
    }
}
