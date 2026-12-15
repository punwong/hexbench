//! Premultiplied BGRA for UpdateLayeredWindow. Transparent corners contain
//! no background color and never have a caption or a child surface underneath.
use std::io;
use std::ptr::{null, null_mut};
use windows_sys::Win32::Foundation::{HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::UI::WindowsAndMessaging::{ULW_ALPHA, UpdateLayeredWindow};

// Signed distance to a centered rounded box, with x/y mirrored into one quadrant.
fn rounded(x: f32, y: f32, half_width: f32, half_height: f32, radius: f32) -> f32 {
    let dx = x - half_width + radius;
    let dy = y - half_height + radius;
    dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - radius
}

// The original 24-unit keyboard glyph: rounded outline, two rows of dots and space bar.
fn glyph(x: f32, y: f32) -> f32 {
    let frame = rounded(x, y.abs(), 10.0, 6.0, 2.5).abs();
    let key_x = (x / 3.0).round().min(2.0) * 3.0;
    let key = (x - key_x).hypot((y + 2.0).abs().min((y - 1.0).abs()));
    let space = (x - 4.0).max(0.0).hypot(y - 4.0);
    frame.min(key).min(space) - 0.8
}

fn pixels(width: i32, height: i32, dark: bool, hover: bool, pressed: bool) -> Vec<u8> {
    let (base, outline, ink) = if dark {
        (43., 69., 244.)
    } else {
        (255., 229., 27.)
    };
    // Same neutral surfaces and hover colors as the keyboard in palette.css.
    let edge = match (hover, dark) {
        (true, true) => [255., 180., 131.],
        (true, false) => [206., 99., 37.],
        _ => [outline; 3],
    };
    let scale = height as f32 / 36.0;
    let radius = height as f32 * 0.5;
    let half = width as f32 * 0.5;
    let stroke = scale * if hover { 1.5 } else { 1.0 };
    let unit = scale * (23.0 / 24.0) * if pressed { 0.94 } else { 1.0 };
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for row in 0..height {
        for col in 0..width {
            let x = (col as f32 + 0.5 - half).abs();
            let y = row as f32 + 0.5 - radius;
            // One physical pixel of coverage at both edges, even at fractional DPI.
            let dist = rounded(x, y.abs(), half, radius, radius);
            let alpha = (0.5 - dist).clamp(0., 1.);
            let fill = (0.5 - dist - stroke).clamp(0., 1.);
            let mark = if x < 12.0 * unit && y.abs() < 8.0 * unit {
                (0.5 - glyph(x / unit, y / unit) * unit).clamp(0., 1.)
            } else {
                0.0
            };
            for channel in edge {
                let value = channel * (alpha - fill) + base * (fill - mark) + ink * mark;
                data.push(value.round() as u8);
            }
            data.push((255.0 * alpha).round() as u8);
        }
    }
    data
}

pub(super) fn draw(hwnd: HWND, dpi: u32, dark: bool, hover: bool, pressed: bool) -> io::Result<()> {
    let dpi = dpi.clamp(48, 960) as i32;
    let size = SIZE {
        cx: dpi,
        cy: (36 * dpi + 48) / 96,
    };
    let data = pixels(size.cx, size.cy, dark, hover, pressed);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size.cx,
            biHeight: -size.cy,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..Default::default()
        },
        ..Default::default()
    };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    // SAFETY: top-down 32-bit DIB has exactly width * height * 4 bytes.
    // UpdateLayeredWindow copies the surface synchronously before we free the DC.
    unsafe {
        let dc = CreateCompatibleDC(null_mut());
        if dc.is_null() {
            return Err(io::Error::last_os_error());
        }
        let mut bits = null_mut();
        let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if bitmap.is_null() {
            let error = io::Error::last_os_error();
            DeleteDC(dc);
            return Err(error);
        }
        std::ptr::copy_nonoverlapping(data.as_ptr(), bits.cast(), data.len());
        let previous = SelectObject(dc, bitmap);
        let result = if previous.is_null()
            || UpdateLayeredWindow(
                hwnd,
                null_mut(),
                null(),
                &size,
                dc,
                &POINT::default(),
                0,
                &blend,
                ULW_ALPHA,
            ) == 0
        {
            Err(io::Error::last_os_error())
        } else {
            Ok(())
        };
        if !previous.is_null() {
            SelectObject(dc, previous);
        }
        DeleteObject(bitmap);
        DeleteDC(dc);
        result
    }
}
