use std::ffi::c_void;

use windows::Win32::Foundation::SIZE;
use windows::Win32::Graphics::Gdi::{
    BI_RGB, BITMAPINFO, BITMAPINFOHEADER, CreateCompatibleDC, CreateDIBSection, CreateFontW,
    DIB_RGB_COLORS, DeleteDC, DeleteObject, ETO_OPTIONS, ExtTextOutW, FONT_CHARSET,
    FONT_CLIP_PRECISION, FONT_OUTPUT_PRECISION, FONT_QUALITY, GetDC, GetTextExtentPoint32W,
    GetTextMetricsW, HDC, HFONT, HGDIOBJ, ReleaseDC, SelectObject, SetBkMode, SetTextAlign,
    SetTextColor, TA_BASELINE, TA_LEFT, TEXTMETRICW, TRANSPARENT,
};
use windows::core::PCWSTR;

pub const FONT_FAMILY: &str = "Segoe UI";
pub const TEXT_FONT_DIP: f64 = 13.0;
pub const ICON_FONT_DIP: f64 = 11.3333;
pub const LEADING_ICON: &str = "⚡";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Colors {
    pub red: u8,
    pub green: u8,
    pub blue: u8,
    pub alpha: u8,
}

impl Colors {
    pub const fn from_rgb(red: u8, green: u8, blue: u8) -> Self {
        Self {
            red,
            green,
            blue,
            alpha: 255,
        }
    }
}

pub struct PixelSurface {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<u8>,
}

impl PixelSurface {
    pub fn new(width: i32, height: i32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            pixels: vec![0; (width as usize) * (height as usize) * 4],
        }
    }

    pub fn put(&mut self, x: i32, y: i32, bgra: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let offset = ((y as usize) * (self.width as usize) + (x as usize)) * 4;
        self.pixels[offset..offset + 4].copy_from_slice(&bgra);
    }
}

pub fn split_leading_icon(text: &str) -> (Option<&str>, &str) {
    if let Some(rest) = text.strip_prefix(LEADING_ICON)
        && !rest.is_empty()
    {
        let body = rest.strip_prefix(' ').unwrap_or(rest);
        return (Some(LEADING_ICON), body);
    }
    (None, text)
}

fn font_height_px(dip: f64, dpi: u32) -> i32 {
    let dpi = if dpi == 0 { 96 } else { dpi };
    ((dip * f64::from(dpi) / 96.0).round() as i32).max(1)
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().collect()
}

fn create_font(height_px: i32) -> HFONT {
    let family = wide(FONT_FAMILY);
    unsafe {
        CreateFontW(
            -height_px,
            0,
            0,
            0,
            400,
            0,
            0,
            0,
            FONT_CHARSET(1),
            FONT_OUTPUT_PRECISION(0),
            FONT_CLIP_PRECISION(0),
            FONT_QUALITY(4),
            0,
            PCWSTR(family.as_ptr()),
        )
    }
}

fn metrics(dc: HDC, font: HFONT) -> TEXTMETRICW {
    let mut text_metrics = TEXTMETRICW::default();
    unsafe {
        let previous = SelectObject(dc, HGDIOBJ(font.0));
        let _ = GetTextMetricsW(dc, &mut text_metrics);
        SelectObject(dc, previous);
    }
    text_metrics
}

fn extent(dc: HDC, font: HFONT, text: &str) -> i32 {
    let units = wide(text);
    if units.is_empty() {
        return 0;
    }
    let mut size = SIZE::default();
    unsafe {
        let previous = SelectObject(dc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(dc, &units, &mut size);
        SelectObject(dc, previous);
    }
    size.cx
}

struct ScratchDc {
    dc: HDC,
    font: HFONT,
    icon_font: HFONT,
    icon_metrics: TEXTMETRICW,
}

impl ScratchDc {
    fn new(dpi: u32) -> Option<Self> {
        let screen = unsafe { GetDC(None) };
        if screen.0.is_null() {
            return None;
        }
        let dc = unsafe { CreateCompatibleDC(Some(screen)) };
        unsafe { ReleaseDC(None, screen) };
        if dc.0.is_null() {
            return None;
        }
        let font = create_font(font_height_px(TEXT_FONT_DIP, dpi));
        let icon_font = create_font(font_height_px(ICON_FONT_DIP, dpi));
        let icon_metrics = metrics(dc, icon_font);
        Some(Self {
            dc,
            font,
            icon_font,
            icon_metrics,
        })
    }

    fn line_width(&self, text: &str) -> i32 {
        let (icon, body) = split_leading_icon(text);
        let Some(icon) = icon else {
            return extent(self.dc, self.font, text);
        };
        let icon_advance = extent(self.dc, self.icon_font, icon);
        let space_advance = extent(self.dc, self.font, " ");
        let body_advance = extent(self.dc, self.font, body);
        icon_advance + space_advance + body_advance
    }
}

impl Drop for ScratchDc {
    fn drop(&mut self) {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(self.font.0));
            let _ = DeleteObject(HGDIOBJ(self.icon_font.0));
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn measure_line_width(text: &str, dpi: u32) -> i32 {
    ScratchDc::new(dpi).map_or(0, |scratch| scratch.line_width(text))
}

pub fn measure_variants(variants: &[String; 4], dpi: u32) -> [i32; 4] {
    match ScratchDc::new(dpi) {
        Some(scratch) => std::array::from_fn(|index| scratch.line_width(&variants[index])),
        None => [0; 4],
    }
}

fn draw_run(dc: HDC, font: HFONT, text: &str, x: i32, baseline: i32) -> i32 {
    let units = wide(text);
    if units.is_empty() {
        return x;
    }
    let mut size = SIZE::default();
    unsafe {
        let previous = SelectObject(dc, HGDIOBJ(font.0));
        let _ = GetTextExtentPoint32W(dc, &units, &mut size);
        let _ = SetTextAlign(dc, TA_LEFT | TA_BASELINE);
        let _ = ExtTextOutW(
            dc,
            x,
            baseline,
            ETO_OPTIONS(0),
            None,
            PCWSTR(units.as_ptr()),
            units.len() as u32,
            None,
        );
        SelectObject(dc, previous);
    }
    x + size.cx
}

pub fn render_capsule(surface: &mut PixelSurface, text: &str, colors: Colors, dpi: u32) -> bool {
    surface.pixels.fill(0);
    let Some(scratch) = ScratchDc::new(dpi) else {
        return false;
    };
    let width = surface.width.max(1);
    let height = surface.height.max(1);
    let info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        bmiColors: Default::default(),
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let Ok(bitmap) =
        (unsafe { CreateDIBSection(Some(scratch.dc), &info, DIB_RGB_COLORS, &mut bits, None, 0) })
    else {
        return false;
    };
    if bits.is_null() {
        unsafe {
            let _ = DeleteObject(HGDIOBJ(bitmap.0));
        }
        return false;
    }
    let previous = unsafe { SelectObject(scratch.dc, HGDIOBJ(bitmap.0)) };
    unsafe {
        let _ = SetBkMode(scratch.dc, TRANSPARENT);
        let _ = SetTextColor(
            scratch.dc,
            windows::Win32::Foundation::COLORREF(0x00FF_FFFF),
        );
    }

    let text_metrics = metrics(scratch.dc, scratch.font);
    let baseline = (height + text_metrics.tmAscent - text_metrics.tmDescent) / 2;
    let (icon, body) = split_leading_icon(text);
    let total = scratch.line_width(text);
    let mut cursor = (width - total) / 2;
    if let Some(icon) = icon {
        let icon_shift =
            (text_metrics.tmAscent - scratch.icon_metrics.tmAscent - text_metrics.tmDescent
                + scratch.icon_metrics.tmDescent)
                / 2;
        let icon_x = draw_run(
            scratch.dc,
            scratch.icon_font,
            icon,
            cursor,
            baseline + icon_shift,
        );
        let space = extent(scratch.dc, scratch.font, " ");
        cursor = icon_x + space;
    }
    if !body.is_empty() {
        draw_run(scratch.dc, scratch.font, body, cursor, baseline);
    }
    unsafe {
        SelectObject(scratch.dc, previous);
    }

    let byte_len = (width as usize) * (height as usize) * 4;
    let source = unsafe { std::slice::from_raw_parts(bits as *const u8, byte_len) };
    for y in 0..height {
        for x in 0..width {
            let offset = ((y as usize) * (width as usize) + (x as usize)) * 4;
            let coverage = source[offset + 1];
            if coverage == 0 {
                continue;
            }
            let alpha = (u32::from(coverage) * u32::from(colors.alpha) / 255) as u8;
            let channel =
                |value: u8| -> u8 { ((u32::from(value) * u32::from(alpha) + 127) / 255) as u8 };
            surface.put(
                x,
                y,
                [
                    channel(colors.blue),
                    channel(colors.green),
                    channel(colors.red),
                    alpha,
                ],
            );
        }
    }
    unsafe {
        let _ = DeleteObject(HGDIOBJ(bitmap.0));
    }
    true
}

pub struct DrawResources {
    scratch: ScratchDc,
}

impl DrawResources {
    pub fn new(dpi: u32) -> Option<Self> {
        ScratchDc::new(dpi).map(|scratch| Self { scratch })
    }

    pub fn line_width(&self, text: &str) -> i32 {
        self.scratch.line_width(text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_the_leading_icon() {
        let (icon, body) = split_leading_icon("⚡ 128 tok/s · 221.7K tok · Cache 93%");
        assert_eq!(icon, Some("⚡"));
        assert_eq!(body, "128 tok/s · 221.7K tok · Cache 93%");
        let (icon, body) = split_leading_icon("128 tok/s · 221.7K · 93%");
        assert_eq!(icon, None);
        assert_eq!(body, "128 tok/s · 221.7K · 93%");
        let (icon, body) = split_leading_icon("⚡");
        assert_eq!(icon, None);
        assert_eq!(body, "⚡");
        let (icon, body) = split_leading_icon("⚡x");
        assert_eq!(icon, Some("⚡"));
        assert_eq!(body, "x");
    }

    #[test]
    fn premultiplied_pixels_are_written_in_bgra_order() {
        let mut surface = PixelSurface::new(2, 1);
        surface.put(0, 0, [10, 20, 30, 40]);
        assert_eq!(&surface.pixels[0..4], &[10, 20, 30, 40]);
        surface.put(5, 0, [1, 2, 3, 4]);
        surface.put(-1, 0, [1, 2, 3, 4]);
        assert_eq!(&surface.pixels[4..8], &[0, 0, 0, 0]);
    }

    #[test]
    fn text_mask_renders_into_a_surface() {
        let dpi = 96;
        let text = "⚡ 128 tok/s · 221.7K tok · Cache 93%";
        let width = measure_line_width(text, dpi);
        assert!(width > 100, "measured width {width}");
        let mut surface = PixelSurface::new(width + 12, 22);
        let rendered = render_capsule(&mut surface, text, Colors::from_rgb(223, 223, 223), dpi);
        assert!(rendered);
        let opaque = surface
            .pixels
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] > 0)
            .count();
        assert!(opaque > 50, "expected visible glyph pixels, got {opaque}");
        for pixel in surface.pixels.as_chunks::<4>().0 {
            assert!(pixel[0] <= pixel[3] && pixel[1] <= pixel[3] && pixel[2] <= pixel[3]);
        }
        let widths = measure_variants(
            &[
                text.to_owned(),
                "⚡ 128 t/s · 221.7K · 93%".to_owned(),
                "128 t/s · 221.7K · 93%".to_owned(),
                "221.7K · 93%".to_owned(),
            ],
            dpi,
        );
        assert!(widths[0] > widths[1] && widths[1] > widths[2] && widths[2] > widths[3]);
    }
}
