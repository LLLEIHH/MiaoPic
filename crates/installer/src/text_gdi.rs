//! 32-bit DIBSection 双缓冲 + Windows 原生 ClearType 微软雅黑文本叠加 + PNG 截图导出。

use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

use tiny_skia::Pixmap;
use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, DrawTextW,
    SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CLEARTYPE_QUALITY,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS, DT_CENTER,
    DT_END_ELLIPSIS, DT_LEFT, DT_NOPREFIX, DT_PATH_ELLIPSIS, DT_RIGHT, DT_SINGLELINE, DT_VCENTER,
    DT_WORDBREAK, FF_SWISS, HBITMAP, HDC, HFONT, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};

use crate::win_sys::to_wide_null;

#[derive(Debug, Clone, Copy)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone)]
pub struct TextCommand {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    pub text: String,
    pub size_px: f32,
    pub bold: bool,
    pub color: (u8, u8, u8),
    pub align: TextAlign,
    pub wrap: bool,
    pub path_ellipsis: bool,
}

/// 持久化 32-bit Top-Down BGRA DIB 画布，支持将 `tiny-skia` 矢量帧与 ClearType 文字零闪烁合批呈现。
pub struct DibCanvas {
    pub width: u32,
    pub height: u32,
    pub mem_dc: HDC,
    bitmap: HBITMAP,
    bits: *mut u8,
}

impl DibCanvas {
    pub fn new(width: u32, height: u32) -> Result<Self, String> {
        let w = width.max(1);
        let h = height.max(1);
        unsafe {
            let mem_dc = CreateCompatibleDC(std::ptr::null_mut());
            if mem_dc.is_null() {
                return Err("CreateCompatibleDC 失败".into());
            }
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w as i32,
                    biHeight: -(h as i32), // Top-Down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB,
                    biSizeImage: 0,
                    biXPelsPerMeter: 0,
                    biYPelsPerMeter: 0,
                    biClrUsed: 0,
                    biClrImportant: 0,
                },
                bmiColors: [std::mem::zeroed()],
            };
            let mut bits_ptr: *mut core::ffi::c_void = std::ptr::null_mut();
            let bitmap = CreateDIBSection(
                mem_dc,
                &bmi,
                DIB_RGB_COLORS,
                &mut bits_ptr,
                std::ptr::null_mut(),
                0,
            );
            if bitmap.is_null() || bits_ptr.is_null() {
                DeleteDC(mem_dc);
                return Err("CreateDIBSection 失败".into());
            }
            SelectObject(mem_dc, bitmap as _);
            SetBkMode(mem_dc, TRANSPARENT as i32);
            Ok(Self {
                width: w,
                height: h,
                mem_dc,
                bitmap,
                bits: bits_ptr as *mut u8,
            })
        }
    }

    /// 1. 写入 `tiny-skia` RGBA 像素至 BGRA DIB；2. 使用微软雅黑 ClearType 叠加所有文本命令。
    pub fn compose(&mut self, pixmap: &Pixmap, texts: &[TextCommand], scale: f32) {
        let src = pixmap.data();
        let pixel_count = (self.width as usize) * (self.height as usize);
        if src.len() == pixel_count * 4 {
            let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, pixel_count * 4) };
            for i in 0..pixel_count {
                let o = i * 4;
                dst[o] = src[o + 2];     // B
                dst[o + 1] = src[o + 1]; // G
                dst[o + 2] = src[o];     // R
                dst[o + 3] = 255;        // A
            }
        }

        let font_face = to_wide_null("Microsoft YaHei UI");
        unsafe {
            SetBkMode(self.mem_dc, TRANSPARENT as i32);
            for cmd in texts {
                let h_px = -((cmd.size_px * scale).round() as i32).max(9);
                let weight = if cmd.bold { 600 } else { 400 };
                let font: HFONT = CreateFontW(
                    h_px,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    (DEFAULT_PITCH | FF_SWISS) as u32,
                    font_face.as_ptr(),
                );
                let old_font = SelectObject(self.mem_dc, font as _);
                let colorref =
                    (cmd.color.0 as u32) | ((cmd.color.1 as u32) << 8) | ((cmd.color.2 as u32) << 16);
                SetTextColor(self.mem_dc, colorref);

                let mut rect = RECT {
                    left: (cmd.x * scale).round() as i32,
                    top: (cmd.y * scale).round() as i32,
                    right: ((cmd.x + cmd.w) * scale).round() as i32,
                    bottom: ((cmd.y + cmd.h) * scale).round() as i32,
                };
                let mut flags = DT_NOPREFIX;
                flags |= match cmd.align {
                    TextAlign::Left => DT_LEFT,
                    TextAlign::Center => DT_CENTER,
                    TextAlign::Right => DT_RIGHT,
                };
                if cmd.wrap {
                    flags |= DT_WORDBREAK;
                } else {
                    flags |= DT_SINGLELINE | DT_VCENTER;
                    flags |= if cmd.path_ellipsis {
                        DT_PATH_ELLIPSIS | DT_END_ELLIPSIS
                    } else {
                        DT_END_ELLIPSIS
                    };
                }
                let wide = to_wide_null(&cmd.text);
                DrawTextW(
                    self.mem_dc,
                    wide.as_ptr(),
                    (wide.len().saturating_sub(1)) as i32,
                    &mut rect,
                    flags,
                );
                SelectObject(self.mem_dc, old_font);
                DeleteObject(font as _);
            }
        }
    }

    pub fn present(&self, target_dc: HDC) {
        unsafe {
            BitBlt(
                target_dc,
                0,
                0,
                self.width as i32,
                self.height as i32,
                self.mem_dc,
                0,
                0,
                SRCCOPY,
            );
        }
    }

    /// 导出当前合成画面为 PNG（供视觉验收截图）。
    pub fn save_png(&self, out_path: &Path) -> Result<(), String> {
        let pixel_count = (self.width as usize) * (self.height as usize);
        let src = unsafe { std::slice::from_raw_parts(self.bits, pixel_count * 4) };
        let mut rgba = vec![0u8; pixel_count * 4];
        for i in 0..pixel_count {
            let o = i * 4;
            rgba[o] = src[o + 2];     // R
            rgba[o + 1] = src[o + 1]; // G
            rgba[o + 2] = src[o];     // B
            rgba[o + 3] = 255;        // A
        }
        let file = File::create(out_path).map_err(|e| format!("创建截图文件失败: {e}"))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), self.width, self.height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| format!("写入 PNG 头失败: {e}"))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| format!("写入 PNG 像素失败: {e}"))?;
        Ok(())
    }
}

impl Drop for DibCanvas {
    fn drop(&mut self) {
        unsafe {
            DeleteObject(self.bitmap as _);
            DeleteDC(self.mem_dc);
        }
    }
}
