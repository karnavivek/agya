//! "See" a window: capture it as a PNG for vision-capable models, with the numbers
//! from read_window drawn on the controls ("set-of-marks"), so the model can say
//! "click 12" after looking — the same numbers the text listing uses.

use windows::core::w;
use windows::Win32::Foundation::{COLORREF, HWND, RECT};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::*;

/// Longest side of the image sent to the model. Bigger costs more tokens and time.
const MAX_SIDE: i32 = 1024;

pub struct Shot {
    pub png: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

fn bgr(r: u8, g: u8, b: u8) -> COLORREF {
    COLORREF(r as u32 | (g as u32) << 8 | (b as u32) << 16)
}

/// The visible bounds of a window (without the invisible resize borders).
fn window_bounds(hwnd: isize) -> Option<RECT> {
    let mut r = RECT::default();
    unsafe {
        DwmGetWindowAttribute(
            HWND(hwnd as *mut _),
            DWMWA_EXTENDED_FRAME_BOUNDS,
            &mut r as *mut _ as *mut _,
            std::mem::size_of::<RECT>() as u32,
        )
        .ok()?;
    }
    (r.right > r.left && r.bottom > r.top).then_some(r)
}

/// Capture what's on screen inside the window (bring it to the front first) and draw
/// `marks` (number, screen rect) on it.
pub fn capture(hwnd: isize, marks: &[(usize, RECT)]) -> Result<Shot, String> {
    let b = window_bounds(hwnd).ok_or("couldn't get the window's position")?;
    let (w, h) = (b.right - b.left, b.bottom - b.top);
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmp = CreateCompatibleBitmap(screen, w, h);
        let old = SelectObject(mem, bmp.into());
        let grabbed = BitBlt(mem, 0, 0, w, h, Some(screen), b.left, b.top, SRCCOPY | CAPTUREBLT);
        ReleaseDC(None, screen);
        if let Err(e) = grabbed {
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem);
            return Err(format!("screen capture failed: {e}"));
        }
        draw_marks(mem, &b, marks);

        // Scale down so the longest side is at most MAX_SIDE.
        let scale = (MAX_SIDE as f64 / w.max(h) as f64).min(1.0);
        let (ow, oh) = (((w as f64) * scale).round() as i32, ((h as f64) * scale).round() as i32);
        let out = CreateCompatibleDC(Some(mem));
        let obmp = CreateCompatibleBitmap(mem, ow, oh);
        let oold = SelectObject(out, obmp.into());
        SetStretchBltMode(out, HALFTONE);
        let _ = StretchBlt(out, 0, 0, ow, oh, Some(mem), 0, 0, w, h, SRCCOPY);

        let mut info = BITMAPINFO::default();
        info.bmiHeader = BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: ow,
            biHeight: -oh, // top-down rows
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        };
        let mut bgra = vec![0u8; (ow * oh * 4) as usize];
        SelectObject(out, oold);
        let rows = GetDIBits(out, obmp, 0, oh as u32, Some(bgra.as_mut_ptr().cast()), &mut info, DIB_RGB_COLORS);

        let _ = DeleteObject(obmp.into());
        let _ = DeleteDC(out);
        SelectObject(mem, old);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(mem);
        if rows == 0 {
            return Err("couldn't read the captured image".into());
        }

        let rgb: Vec<u8> = bgra.chunks_exact(4).flat_map(|p| [p[2], p[1], p[0]]).collect();
        let mut png = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut png, ow as u32, oh as u32);
            enc.set_color(png::ColorType::Rgb);
            enc.set_depth(png::BitDepth::Eight);
            enc.set_compression(png::Compression::Fast);
            let mut wr = enc.write_header().map_err(|e| e.to_string())?;
            wr.write_image_data(&rgb).map_err(|e| e.to_string())?;
        }
        Ok(Shot { png, width: ow as u32, height: oh as u32 })
    }
}

/// Outline each control and put its number in a small coral tag at its top-left.
unsafe fn draw_marks(dc: HDC, win: &RECT, marks: &[(usize, RECT)]) {
    let coral = bgr(0xFF, 0x5A, 0x36);
    let frame = CreateSolidBrush(coral);
    let tag = CreateSolidBrush(coral);
    let font = CreateFontW(
        15, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"),
    );
    let old_font = SelectObject(dc, font.into());
    SetBkMode(dc, TRANSPARENT);
    SetTextColor(dc, bgr(255, 255, 255));
    let (ww, wh) = (win.right - win.left, win.bottom - win.top);
    for (n, r) in marks {
        let r = RECT { left: r.left - win.left, top: r.top - win.top, right: r.right - win.left, bottom: r.bottom - win.top };
        if r.right <= r.left + 2 || r.bottom <= r.top + 2 || r.right <= 0 || r.bottom <= 0 || r.left >= ww || r.top >= wh {
            continue;
        }
        FrameRect(dc, &r, frame);
        let label: Vec<u16> = n.to_string().encode_utf16().collect();
        let tw = 7 * label.len() as i32 + 6;
        let (x, y) = (r.left.max(0), r.top.max(0));
        let t = RECT { left: x, top: y, right: x + tw, bottom: y + 16 };
        FillRect(dc, &t, tag);
        let _ = TextOutW(dc, x + 3, y, &label);
    }
    SelectObject(dc, old_font);
    let _ = DeleteObject(font.into());
    let _ = DeleteObject(frame.into());
    let _ = DeleteObject(tag.into());
}

/// Standard base64 (for sending the PNG to the brain as JSON).
pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn base64_matches_the_standard() {
        assert_eq!(super::base64(b""), "");
        assert_eq!(super::base64(b"f"), "Zg==");
        assert_eq!(super::base64(b"fo"), "Zm8=");
        assert_eq!(super::base64(b"foobar"), "Zm9vYmFy");
    }
}
