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

pub(super) unsafe fn bitmap_to_image(hbmp: HBITMAP) -> Option<(Image, bool)> {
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
    Some((
        Image {
            width: w as usize,
            height: h as usize,
            rgba: buf,
        },
        has_alpha,
    ))
}

/// Icon (`thumbnail == false`) or thumbnail of a file system path or shell
/// parsing name (e.g. `::{20D04FE0-...}` for This PC), `size` in pixels.
pub fn item_image(path: &str, size: u32, thumbnail: bool, need_alpha: bool) -> Option<Image> {
    unsafe {
        let w = wide(path);
        let factory: IShellItemImageFactory =
            SHCreateItemFromParsingName(PCWSTR(w.as_ptr()), None).ok()?;
        let flags: SIIGBF = if thumbnail {
            SIIGBF_RESIZETOFIT | SIIGBF_BIGGERSIZEOK
        } else {
            SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK
        };
        let hbmp = factory
            .GetImage(SIZE { cx: size as i32, cy: size as i32 }, flags)
            .ok()?;
        let img = bitmap_to_image(hbmp);
        let _ = DeleteObject(hbmp);
        let _ = need_alpha;
        img.map(|(i, _)| i)
    }
}

pub(super) unsafe fn icon_to_image(icon: HICON) -> Option<Image> {
    let mut ii = ICONINFO::default();
    GetIconInfo(icon, &mut ii).ok()?;
    let img = bitmap_to_image(ii.hbmColor).map(|(i, _)| i);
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
    fn icons_for_files_and_virtual_folders() {
        let _guard = { crate::crash_reporter(); crate::SHELL_TEST_LOCK.lock() }.unwrap_or_else(|e| e.into_inner());
        com_init();
        let exe = std::env::current_exe().unwrap();
        let img = item_image(&exe.to_string_lossy(), 32, false, false).expect("exe icon");
        assert!(img.width >= 16 && img.rgba.len() == img.width * img.height * 4);
        assert!(item_image("::{20D04FE0-3AEA-1069-A2D8-08002B30309D}", 16, false, false).is_some());
    }
}
