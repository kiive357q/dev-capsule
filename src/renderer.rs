use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject,
    DrawTextW, GetDC, ReleaseDC, SelectObject, SetBkColor, SetBkMode, SetTextColor,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, BLENDFUNCTION,
    CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DEFAULT_PITCH, DIB_RGB_COLORS,
    DT_CENTER, DT_LEFT, DT_NOPREFIX, DT_RIGHT, DT_SINGLELINE, DT_VCENTER, FF_DONTCARE,
    HBITMAP, HDC, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS, SRCCOPY, TRANSPARENT,
};
use windows_sys::Win32::Foundation::{COLORREF, HWND, POINT, RECT, SIZE};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, UpdateLayeredWindow, HICON, ICONINFO, ULW_ALPHA,
};

#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Color {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Color {
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub fn lerp(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let inv = 1.0 - t;
        Self {
            r: (self.r as f32 * inv + other.r as f32 * t).round().clamp(0.0, 255.0) as u8,
            g: (self.g as f32 * inv + other.g as f32 * t).round().clamp(0.0, 255.0) as u8,
            b: (self.b as f32 * inv + other.b as f32 * t).round().clamp(0.0, 255.0) as u8,
            a: (self.a as f32 * inv + other.a as f32 * t).round().clamp(0.0, 255.0) as u8,
        }
    }

    pub fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

/// 深空曜石黑主题色板
pub mod theme {
    use super::Color;
    pub const BG_TOP: Color = Color::rgba(19, 23, 33, 238);
    pub const BG_BOTTOM: Color = Color::rgba(11, 14, 21, 244);
    pub const CARD_BG: Color = Color::rgba(255, 255, 255, 13);
    pub const CARD_HOVER: Color = Color::rgba(255, 255, 255, 24);
    pub const BORDER: Color = Color::rgba(255, 255, 255, 34);
    pub const BORDER_STRONG: Color = Color::rgba(120, 200, 255, 88);
    pub const ACCENT: Color = Color::rgb(56, 189, 248);      // 天青蓝
    pub const ACCENT_ALT: Color = Color::rgb(99, 102, 241);  // 靛紫
    pub const SUCCESS: Color = Color::rgb(52, 211, 153);     // 翡翠绿
    pub const WARNING: Color = Color::rgb(251, 191, 36);     // 琥珀黄
    pub const DANGER: Color = Color::rgb(248, 113, 113);     // 珊瑚红
    pub const DANGER_BG: Color = Color::rgba(239, 68, 68, 38);
    pub const DANGER_BG_HOVER: Color = Color::rgba(239, 68, 68, 86);
    pub const TEXT_PRIMARY: Color = Color::rgb(241, 245, 249);
    pub const TEXT_SECONDARY: Color = Color::rgb(148, 163, 184);
    pub const TEXT_MUTED: Color = Color::rgb(100, 116, 139);
    pub const TRACK: Color = Color::rgba(255, 255, 255, 26);
    pub const SHADOW: Color = Color::rgba(0, 0, 0, 120);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontFamily {
    Ui,
    Mono,
}

/// 32-bit Premultiplied ARGB 软件矢量画布（内存序 B,G,R,A，直接兼容 Win32 32-bit DIB）
pub struct Canvas {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<u32>,
}

impl Canvas {
    pub fn new(width: usize, height: usize) -> Self {
        Self {
            width,
            height,
            pixels: vec![0u32; width.saturating_mul(height)],
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    #[inline]
    pub fn blend_pixel(&mut self, x: i32, y: i32, color: Color, coverage: f32) {
        if x < 0 || y < 0 || coverage <= 0.001 {
            return;
        }
        let ux = x as usize;
        let uy = y as usize;
        if ux >= self.width || uy >= self.height {
            return;
        }
        let sa = (color.a as f32 / 255.0) * coverage.clamp(0.0, 1.0);
        if sa <= 0.001 {
            return;
        }
        let sr = (color.r as f32 / 255.0) * sa;
        let sg = (color.g as f32 / 255.0) * sa;
        let sb = (color.b as f32 / 255.0) * sa;

        let idx = uy * self.width + ux;
        let dst = self.pixels[idx];
        let da = ((dst >> 24) & 0xFF) as f32 / 255.0;
        let dr = ((dst >> 16) & 0xFF) as f32 / 255.0;
        let dg = ((dst >> 8) & 0xFF) as f32 / 255.0;
        let db = (dst & 0xFF) as f32 / 255.0;

        let inv = 1.0 - sa;
        let oa = (sa + da * inv).clamp(0.0, 1.0);
        let or = (sr + dr * inv).clamp(0.0, 1.0);
        let og = (sg + dg * inv).clamp(0.0, 1.0);
        let ob = (sb + db * inv).clamp(0.0, 1.0);

        let ia = (oa * 255.0 + 0.5) as u32;
        let ir = (or * 255.0 + 0.5).min(ia as f32) as u32;
        let ig = (og * 255.0 + 0.5).min(ia as f32) as u32;
        let ib = (ob * 255.0 + 0.5).min(ia as f32) as u32;
        self.pixels[idx] = (ia << 24) | (ir << 16) | (ig << 8) | ib;
    }

    #[cfg(test)]
    #[inline]
    pub fn get_pixel(&self, x: usize, y: usize) -> u32 {
        self.pixels[y * self.width + x]
    }

    #[cfg(test)]
    #[inline]
    pub fn alpha_at(&self, x: usize, y: usize) -> u8 {
        ((self.get_pixel(x, y) >> 24) & 0xFF) as u8
    }

    /// 圆角矩形有向距离场（内部 < 0，外部 > 0）
    #[inline]
    fn sd_rounded_rect(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
        let r = r.min(hw).min(hh).max(0.0);
        let qx = (px - cx).abs() - (hw - r);
        let qy = (py - cy).abs() - (hh - r);
        let out_x = qx.max(0.0);
        let out_y = qy.max(0.0);
        (out_x * out_x + out_y * out_y).sqrt() + qx.max(qy).min(0.0) - r
    }

    #[allow(dead_code)]
    pub fn fill_rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: Color) {
        self.fill_rounded_rect(x, y, w, h, 0.0, color);
    }

    pub fn fill_rounded_rect(&mut self, x: f32, y: f32, w: f32, h: f32, radius: f32, color: Color) {
        self.fill_rounded_rect_gradient_v(x, y, w, h, radius, color, color);
    }

    pub fn fill_rounded_rect_gradient_v(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        top_color: Color,
        bottom_color: Color,
    ) {
        if w <= 0.0 || h <= 0.0 {
            return;
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hw = w * 0.5;
        let hh = h * 0.5;
        let x0 = (x - 1.5).floor().max(0.0) as i32;
        let y0 = (y - 1.5).floor().max(0.0) as i32;
        let x1 = (x + w + 1.5).ceil().min(self.width as f32) as i32;
        let y1 = (y + h + 1.5).ceil().min(self.height as f32) as i32;

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let t = ((fy - y) / h).clamp(0.0, 1.0);
            let c = if top_color == bottom_color {
                top_color
            } else {
                top_color.lerp(bottom_color, t)
            };
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = Self::sd_rounded_rect(fx, fy, cx, cy, hw, hh, radius);
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, c, cov);
                }
            }
        }
    }

    pub fn stroke_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        stroke_width: f32,
        color: Color,
    ) {
        if w <= 0.0 || h <= 0.0 || stroke_width <= 0.0 {
            return;
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hw = w * 0.5;
        let hh = h * 0.5;
        let half_sw = stroke_width * 0.5;
        let pad = half_sw + 1.5;
        let x0 = (x - pad).floor().max(0.0) as i32;
        let y0 = (y - pad).floor().max(0.0) as i32;
        let x1 = (x + w + pad).ceil().min(self.width as f32) as i32;
        let y1 = (y + h + pad).ceil().min(self.height as f32) as i32;

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = Self::sd_rounded_rect(fx, fy, cx, cy, hw, hh, radius);
                let cov = (0.5 - (d.abs() - half_sw)).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// 柔和外阴影（高斯近似平滑衰减）
    pub fn shadow_rounded_rect(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        radius: f32,
        blur: f32,
        color: Color,
    ) {
        if blur <= 0.0 || w <= 0.0 || h <= 0.0 {
            return;
        }
        let cx = x + w * 0.5;
        let cy = y + h * 0.5;
        let hw = w * 0.5;
        let hh = h * 0.5;
        let x0 = (x - blur).floor().max(0.0) as i32;
        let y0 = (y - blur).floor().max(0.0) as i32;
        let x1 = (x + w + blur).ceil().min(self.width as f32) as i32;
        let y1 = (y + h + blur).ceil().min(self.height as f32) as i32;

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let d = Self::sd_rounded_rect(fx, fy, cx, cy, hw, hh, radius);
                if d < blur {
                    let t = (1.0 - (d / blur).max(0.0)).clamp(0.0, 1.0);
                    let falloff = t * t * t;
                    self.blend_pixel(px, py, color, falloff);
                }
            }
        }
    }

    pub fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, color: Color) {
        if radius <= 0.0 {
            return;
        }
        let x0 = (cx - radius - 1.5).floor().max(0.0) as i32;
        let y0 = (cy - radius - 1.5).floor().max(0.0) as i32;
        let x1 = (cx + radius + 1.5).ceil().min(self.width as f32) as i32;
        let y1 = (cy + radius + 1.5).ceil().min(self.height as f32) as i32;

        for py in y0..y1 {
            let dy = py as f32 + 0.5 - cy;
            for px in x0..x1 {
                let dx = px as f32 + 0.5 - cx;
                let d = (dx * dx + dy * dy).sqrt() - radius;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// 环形进度弧（从顶部 12 点钟方向顺时针绘制，端点圆滑）
    pub fn fill_ring_progress(
        &mut self,
        cx: f32,
        cy: f32,
        radius: f32,
        thickness: f32,
        progress: f32,
        track_color: Color,
        arc_start_color: Color,
        arc_end_color: Color,
    ) {
        let p = progress.clamp(0.0, 1.0);
        let half_t = thickness * 0.5;
        let outer = radius + half_t + 1.8;
        let x0 = (cx - outer).floor().max(0.0) as i32;
        let y0 = (cy - outer).floor().max(0.0) as i32;
        let x1 = (cx + outer).ceil().min(self.width as f32) as i32;
        let y1 = (cy + outer).ceil().min(self.height as f32) as i32;

        let tau = std::f32::consts::TAU;
        let arc_angle = p * tau;

        // 起点和终点圆帽中心
        let start_cap = (cx, cy - radius);
        let end_theta = -std::f32::consts::FRAC_PI_2 + arc_angle;
        let end_cap = (cx + radius * end_theta.cos(), cy + radius * end_theta.sin());

        for py in y0..y1 {
            let fy = py as f32 + 0.5;
            let dy = fy - cy;
            for px in x0..x1 {
                let fx = px as f32 + 0.5;
                let dx = fx - cx;
                let dist = (dx * dx + dy * dy).sqrt();
                let ring_d = (dist - radius).abs() - half_t;
                let track_cov = (0.5 - ring_d).clamp(0.0, 1.0);
                if track_cov > 0.001 {
                    self.blend_pixel(px, py, track_color, track_cov);
                }

                if p > 0.001 {
                    // 相对 12 点钟方向的顺时针角度 [0, TAU)
                    let mut angle = dy.atan2(dx) + std::f32::consts::FRAC_PI_2;
                    if angle < 0.0 {
                        angle += tau;
                    }
                    let mut arc_cov = 0.0f32;
                    if angle <= arc_angle {
                        arc_cov = track_cov;
                    }
                    // 圆滑端点
                    if p < 0.999 {
                        let d_start = ((fx - start_cap.0).powi(2) + (fy - start_cap.1).powi(2)).sqrt() - half_t;
                        let d_end = ((fx - end_cap.0).powi(2) + (fy - end_cap.1).powi(2)).sqrt() - half_t;
                        arc_cov = arc_cov
                            .max((0.5 - d_start).clamp(0.0, 1.0))
                            .max((0.5 - d_end).clamp(0.0, 1.0));
                    }
                    if arc_cov > 0.001 {
                        let t = (angle / arc_angle.max(0.001)).clamp(0.0, 1.0);
                        let c = arc_start_color.lerp(arc_end_color, t);
                        self.blend_pixel(px, py, c, arc_cov);
                    }
                }
            }
        }
    }

    pub fn draw_line(
        &mut self,
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        thickness: f32,
        color: Color,
    ) {
        let half_t = thickness * 0.5;
        let pad = half_t + 1.5;
        let min_x = x0.min(x1).sub_pad(pad).max(0.0) as i32;
        let max_x = x0.max(x1).add_pad(pad).min(self.width as f32) as i32;
        let min_y = y0.min(y1).sub_pad(pad).max(0.0) as i32;
        let max_y = y0.max(y1).add_pad(pad).min(self.height as f32) as i32;

        let vx = x1 - x0;
        let vy = y1 - y0;
        let len_sq = (vx * vx + vy * vy).max(1e-6);

        for py in min_y..max_y {
            let fy = py as f32 + 0.5;
            for px in min_x..max_x {
                let fx = px as f32 + 0.5;
                let t = (((fx - x0) * vx + (fy - y0) * vy) / len_sq).clamp(0.0, 1.0);
                let cx = x0 + vx * t;
                let cy = y0 + vy * t;
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt() - half_t;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                if cov > 0.001 {
                    self.blend_pixel(px, py, color, cov);
                }
            }
        }
    }

    /// 面积折线 Sparkline（带垂直渐变填充 + 抗锯齿折线）
    pub fn draw_sparkline(
        &mut self,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        values: &[f32],
        max_val: f32,
        line_color: Color,
        fill_top_alpha: u8,
        line_width: f32,
    ) {
        if values.len() < 2 || w <= 2.0 || h <= 2.0 {
            return;
        }
        let max_v = max_val.max(1.0);
        let step_x = w / (values.len() - 1) as f32;

        let x0 = x.floor().max(0.0) as i32;
        let x1 = (x + w).ceil().min(self.width as f32) as i32;
        let y_bottom = y + h;
        let y0 = y.floor().max(0.0) as i32;
        let y1 = y_bottom.ceil().min(self.height as f32) as i32;

        // 渐变填充
        for px in x0..x1 {
            let fx = px as f32 + 0.5;
            let rel = ((fx - x) / step_x).clamp(0.0, (values.len() - 1) as f32);
            let i0 = rel.floor() as usize;
            let i1 = (i0 + 1).min(values.len() - 1);
            let frac = rel - i0 as f32;
            let val = values[i0] * (1.0 - frac) + values[i1] * frac;
            let norm = (val / max_v).clamp(0.0, 1.0);
            let line_y = y_bottom - norm * (h - 2.0) - 1.0;

            for py in y0..y1 {
                let fy = py as f32 + 0.5;
                if fy >= line_y {
                    let grad = (1.0 - ((fy - line_y) / h.max(1.0))).clamp(0.0, 1.0);
                    let a = (fill_top_alpha as f32 * grad * grad).round() as u8;
                    if a > 0 {
                        self.blend_pixel(px, py, line_color.with_alpha(a), 1.0);
                    }
                }
            }
        }

        // 抗锯齿折线
        for i in 0..values.len() - 1 {
            let px0 = x + i as f32 * step_x;
            let px1 = x + (i + 1) as f32 * step_x;
            let n0 = (values[i] / max_v).clamp(0.0, 1.0);
            let n1 = (values[i + 1] / max_v).clamp(0.0, 1.0);
            let py0 = y_bottom - n0 * (h - 2.0) - 1.0;
            let py1 = y_bottom - n1 * (h - 2.0) - 1.0;
            self.draw_line(px0, py0, px1, py1, line_width, line_color);
        }
    }
}

trait FloatPad {
    fn sub_pad(self, p: f32) -> f32;
    fn add_pad(self, p: f32) -> f32;
}

impl FloatPad for f32 {
    fn sub_pad(self, p: f32) -> f32 {
        (self - p).floor()
    }
    fn add_pad(self, p: f32) -> f32 {
        (self + p).ceil()
    }
}

/// GDI 离屏文字渲染器：在黑底上绘白字提取覆盖度并混合至 ARGB Canvas，妥善管理并释放所有 GDI 句柄。
pub struct TextRenderer {
    hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u32,
    buf_w: i32,
    buf_h: i32,
    fonts: HashMap<(i32, i32, u8), HFONT>,
}

impl TextRenderer {
    pub fn new() -> Option<Self> {
        unsafe {
            let screen = GetDC(null_mut());
            let hdc = CreateCompatibleDC(screen);
            ReleaseDC(null_mut(), screen);
            if hdc.is_null() {
                return None;
            }
            let buf_w = 512;
            let buf_h = 64;
            let (bitmap, bits) = create_dib_32(hdc, buf_w, buf_h)?;
            let old_bitmap = SelectObject(hdc, bitmap as HGDIOBJ);
            SetBkMode(hdc, TRANSPARENT as i32);
            SetBkColor(hdc, 0x0000_0000 as COLORREF);
            SetTextColor(hdc, 0x00FF_FFFF as COLORREF);
            Some(Self {
                hdc,
                bitmap,
                old_bitmap,
                bits,
                buf_w,
                buf_h,
                fonts: HashMap::new(),
            })
        }
    }

    fn ensure_buf(&mut self, w: i32, h: i32) -> bool {
        if w <= self.buf_w && h <= self.buf_h {
            return true;
        }
        let nw = ((w.max(self.buf_w) as u32).next_power_of_two() as i32).min(2048);
        let nh = ((h.max(self.buf_h) as u32).next_power_of_two() as i32).min(512);
        unsafe {
            let Some((nb, nbits)) = create_dib_32(self.hdc, nw, nh) else {
                return false;
            };
            SelectObject(self.hdc, nb as HGDIOBJ);
            DeleteObject(self.bitmap as HGDIOBJ);
            self.bitmap = nb;
            self.bits = nbits;
            self.buf_w = nw;
            self.buf_h = nh;
        }
        true
    }

    fn get_font(&mut self, size_px: i32, weight: i32, family: FontFamily) -> HFONT {
        let fam_id = match family {
            FontFamily::Ui => 0u8,
            FontFamily::Mono => 1u8,
        };
        let key = (size_px.max(8), weight, fam_id);
        if let Some(&f) = self.fonts.get(&key) {
            return f;
        }
        let name = match family {
            FontFamily::Ui => "Microsoft YaHei UI",
            FontFamily::Mono => "Consolas",
        };
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let font = unsafe {
            CreateFontW(
                -size_px.max(8),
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
                (DEFAULT_PITCH | FF_DONTCARE) as u32,
                wide.as_ptr(),
            )
        };
        self.fonts.insert(key, font);
        font
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_text(
        &mut self,
        canvas: &mut Canvas,
        text: &str,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        size_px: i32,
        weight: i32,
        color: Color,
        family: FontFamily,
        align: TextAlign,
    ) {
        if text.is_empty() || w <= 0 || h <= 0 {
            return;
        }
        if !self.ensure_buf(w, h) {
            return;
        }
        let wide: Vec<u16> = text.encode_utf16().collect();
        unsafe {
            // 清空目标矩形区域的离屏缓冲
            let row_stride = self.buf_w as usize;
            let clear_w = w.min(self.buf_w) as usize;
            let clear_h = h.min(self.buf_h) as usize;
            for ry in 0..clear_h {
                let row_ptr = self.bits.add(ry * row_stride);
                std::ptr::write_bytes(row_ptr, 0, clear_w);
            }

            let font = self.get_font(size_px, weight, family);
            let old_font = SelectObject(self.hdc, font as HGDIOBJ);
            let mut rect = RECT {
                left: 0,
                top: 0,
                right: clear_w as i32,
                bottom: clear_h as i32,
            };
            let align_flag = match align {
                TextAlign::Left => DT_LEFT,
                TextAlign::Center => DT_CENTER,
                TextAlign::Right => DT_RIGHT,
            };
            DrawTextW(
                self.hdc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut rect,
                align_flag | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
            );
            SelectObject(self.hdc, old_font);

            // 提取覆盖度并合成到 Premultiplied ARGB 画布
            for ry in 0..clear_h {
                let dy = y + ry as i32;
                if dy < 0 || dy >= canvas.height as i32 {
                    continue;
                }
                let row_ptr = self.bits.add(ry * row_stride);
                for rx in 0..clear_w {
                    let dx = x + rx as i32;
                    if dx < 0 || dx >= canvas.width as i32 {
                        continue;
                    }
                    let px = *row_ptr.add(rx);
                    let r = (px >> 16) & 0xFF;
                    let g = (px >> 8) & 0xFF;
                    let b = px & 0xFF;
                    if r == 0 && g == 0 && b == 0 {
                        continue;
                    }
                    let lum = (r as f32 * 0.299 + g as f32 * 0.587 + b as f32 * 0.114) / 255.0;
                    // 轻微提升小字号笔画清晰度
                    let cov = lum.powf(0.82).clamp(0.0, 1.0);
                    canvas.blend_pixel(dx, dy, color, cov);
                }
            }
        }
    }
}

impl Drop for TextRenderer {
    fn drop(&mut self) {
        unsafe {
            for (_, f) in self.fonts.drain() {
                if !f.is_null() {
                    DeleteObject(f as HGDIOBJ);
                }
            }
            if !self.old_bitmap.is_null() && !self.hdc.is_null() {
                SelectObject(self.hdc, self.old_bitmap);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap as HGDIOBJ);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
        }
    }
}

/// 分层窗口表面，封装 `CreateDIBSection` + `UpdateLayeredWindow`。
pub struct LayeredSurface {
    hdc: HDC,
    bitmap: HBITMAP,
    old_bitmap: HGDIOBJ,
    bits: *mut u32,
    width: i32,
    height: i32,
}

impl LayeredSurface {
    pub fn new() -> Option<Self> {
        unsafe {
            let screen = GetDC(null_mut());
            let hdc = CreateCompatibleDC(screen);
            ReleaseDC(null_mut(), screen);
            if hdc.is_null() {
                return None;
            }
            Some(Self {
                hdc,
                bitmap: null_mut(),
                old_bitmap: null_mut(),
                bits: null_mut(),
                width: 0,
                height: 0,
            })
        }
    }

    pub fn present(&mut self, hwnd: HWND, win_x: i32, win_y: i32, canvas: &Canvas) -> bool {
        let w = canvas.width as i32;
        let h = canvas.height as i32;
        if w <= 0 || h <= 0 {
            return false;
        }
        unsafe {
            if self.width != w || self.height != h || self.bitmap.is_null() {
                let Some((nb, nbits)) = create_dib_32(self.hdc, w, h) else {
                    return false;
                };
                if self.old_bitmap.is_null() {
                    self.old_bitmap = SelectObject(self.hdc, nb as HGDIOBJ);
                } else {
                    SelectObject(self.hdc, nb as HGDIOBJ);
                }
                if !self.bitmap.is_null() {
                    DeleteObject(self.bitmap as HGDIOBJ);
                }
                self.bitmap = nb;
                self.bits = nbits;
                self.width = w;
                self.height = h;
            }

            std::ptr::copy_nonoverlapping(
                canvas.pixels.as_ptr(),
                self.bits,
                canvas.pixels.len(),
            );

            let screen = GetDC(null_mut());
            let mut dst_pos = POINT { x: win_x, y: win_y };
            let mut src_pos = POINT { x: 0, y: 0 };
            let mut size = SIZE { cx: w, cy: h };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let ok = UpdateLayeredWindow(
                hwnd,
                screen,
                &mut dst_pos,
                &mut size,
                self.hdc,
                &mut src_pos,
                0,
                &blend,
                ULW_ALPHA,
            );
            ReleaseDC(null_mut(), screen);
            ok != 0
        }
    }
}

impl Drop for LayeredSurface {
    fn drop(&mut self) {
        unsafe {
            if !self.old_bitmap.is_null() && !self.hdc.is_null() {
                SelectObject(self.hdc, self.old_bitmap);
            }
            if !self.bitmap.is_null() {
                DeleteObject(self.bitmap as HGDIOBJ);
            }
            if !self.hdc.is_null() {
                DeleteDC(self.hdc);
            }
        }
    }
}

unsafe fn create_dib_32(hdc: HDC, width: i32, height: i32) -> Option<(HBITMAP, *mut u32)> {
    let mut bmi: BITMAPINFO = zeroed();
    bmi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = width;
    // 负数表示自顶向下（Top-Down）扫描行，与 Canvas 行序完全一致
    bmi.bmiHeader.biHeight = -height;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;

    let mut raw: *mut c_void = null_mut();
    let bitmap = CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut raw, null_mut(), 0);
    if bitmap.is_null() || raw.is_null() {
        return None;
    }
    Some((bitmap, raw as *mut u32))
}

/// 纯内存绘制 32×32 高颜值发光胶囊托盘图标，零外部 `.ico` 文件依赖。
pub fn create_tray_icon() -> HICON {
    let size = 32usize;
    let mut canvas = Canvas::new(size, size);
    canvas.fill_rounded_rect_gradient_v(
        2.0,
        2.0,
        28.0,
        28.0,
        9.0,
        Color::rgb(20, 29, 46),
        Color::rgb(10, 14, 24),
    );
    canvas.stroke_rounded_rect(2.5, 2.5, 27.0, 27.0, 8.5, 1.4, Color::rgba(56, 189, 248, 210));
    canvas.fill_ring_progress(
        16.0,
        16.0,
        7.5,
        3.0,
        0.74,
        Color::rgba(255, 255, 255, 42),
        theme::ACCENT,
        theme::SUCCESS,
    );
    canvas.fill_circle(16.0, 16.0, 2.3, theme::TEXT_PRIMARY);

    unsafe {
        let screen = GetDC(null_mut());
        let dc_color = CreateCompatibleDC(screen);
        let dc_mask = CreateCompatibleDC(screen);
        ReleaseDC(null_mut(), screen);
        let Some((color_bmp, color_bits)) = create_dib_32(dc_color, size as i32, size as i32) else {
            DeleteDC(dc_color);
            DeleteDC(dc_mask);
            return null_mut();
        };
        std::ptr::copy_nonoverlapping(canvas.pixels.as_ptr(), color_bits, canvas.pixels.len());

        let Some((mask_bmp, mask_bits)) = create_dib_32(dc_mask, size as i32, size as i32) else {
            DeleteObject(color_bmp as HGDIOBJ);
            DeleteDC(dc_color);
            DeleteDC(dc_mask);
            return null_mut();
        };
        // 全零 mask 表示使用 Alpha 通道
        std::ptr::write_bytes(mask_bits, 0, size * size);

        let info = ICONINFO {
            fIcon: 1,
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask_bmp,
            hbmColor: color_bmp,
        };
        let icon = CreateIconIndirect(&info);

        DeleteObject(color_bmp as HGDIOBJ);
        DeleteObject(mask_bmp as HGDIOBJ);
        DeleteDC(dc_color);
        DeleteDC(dc_mask);
        icon
    }
}

#[allow(dead_code)]
fn _unused_silence() {
    let _ = (BitBlt, SRCCOPY, null::<u8>());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounded_rect_sdf_fills_center_and_clips_corner() {
        let mut c = Canvas::new(64, 64);
        c.fill_rounded_rect(8.0, 8.0, 48.0, 48.0, 14.0, theme::ACCENT);
        // 中心完全不透明
        assert_eq!(c.alpha_at(32, 32), 255);
        // 外框以外完全透明
        assert_eq!(c.alpha_at(0, 0), 0);
        // 被圆角裁切掉的矩形尖角处 (8,8) 应为透明
        assert_eq!(c.alpha_at(8, 8), 0);
        // 边框中点应在内部
        assert_eq!(c.alpha_at(32, 10), 255);
    }

    #[test]
    fn ring_progress_renders_visible_arc() {
        let mut c = Canvas::new(48, 48);
        c.fill_ring_progress(
            24.0,
            24.0,
            16.0,
            4.0,
            0.5,
            theme::TRACK,
            theme::ACCENT,
            theme::SUCCESS,
        );
        // 右侧 3 点钟位置应被高亮弧线覆盖（alpha 接近 255）
        assert!(c.alpha_at(40, 24) > 200);
        // 圆心为空心透明
        assert_eq!(c.alpha_at(24, 24), 0);
        // 左侧 9 点钟位置仅绘制轨道底色（alpha 显著小于 200）
        assert!(c.alpha_at(8, 24) > 0 && c.alpha_at(8, 24) < 100);
    }

    #[test]
    fn sparkline_renders_pixels() {
        let mut c = Canvas::new(80, 30);
        let vals = [10.0, 40.0, 20.0, 80.0, 50.0, 90.0];
        c.draw_sparkline(2.0, 2.0, 76.0, 26.0, &vals, 100.0, theme::ACCENT, 80, 1.8);
        let non_zero = c.pixels.iter().filter(|&&p| p != 0).count();
        assert!(non_zero > 50);
    }

    #[test]
    fn color_lerp_bounds() {
        let mid = Color::rgb(0, 0, 0).lerp(Color::rgb(200, 100, 50), 0.5);
        assert_eq!(mid, Color::rgb(100, 50, 25));
    }
}
