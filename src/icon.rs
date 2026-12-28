use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER,
    BI_RGB, DIB_RGB_COLORS,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateIconIndirect, GetSystemMetrics, HICON, ICONINFO, SM_CXSMICON,
};

use crate::model::{ChargingState, DeviceGlyph, MouseProfile};

#[derive(Clone, Copy)]
struct Color {
    r: u8,
    g: u8,
    b: u8,
    a: u8,
}

impl Color {
    const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }
    const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }
    const TRANSPARENT: Self = Self::rgba(0, 0, 0, 0);
}

struct Canvas {
    w: usize,
    h: usize,
    px: Vec<Color>,
}

impl Canvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            px: vec![Color::TRANSPARENT; w * h],
        }
    }

    fn blend(&mut self, x: isize, y: isize, src: Color) {
        if x < 0 || y < 0 || x >= self.w as isize || y >= self.h as isize || src.a == 0 {
            return;
        }
        let idx = y as usize * self.w + x as usize;
        if src.a == 255 {
            self.px[idx] = src;
            return;
        }
        let dst = self.px[idx];
        let sa = src.a as f32 / 255.0;
        let da = dst.a as f32 / 255.0;
        let oa = sa + da * (1.0 - sa);
        if oa <= 0.0 {
            self.px[idx] = Color::TRANSPARENT;
            return;
        }
        let r = ((src.r as f32 * sa + dst.r as f32 * da * (1.0 - sa)) / oa).round() as u8;
        let g = ((src.g as f32 * sa + dst.g as f32 * da * (1.0 - sa)) / oa).round() as u8;
        let b = ((src.b as f32 * sa + dst.b as f32 * da * (1.0 - sa)) / oa).round() as u8;
        let a = (oa * 255.0).round() as u8;
        self.px[idx] = Color { r, g, b, a };
    }

    fn rect(&mut self, x: isize, y: isize, w: isize, h: isize, c: Color) {
        for yy in y..(y + h) {
            for xx in x..(x + w) {
                self.blend(xx, yy, c);
            }
        }
    }

    fn round_rect(&mut self, x: isize, y: isize, w: isize, h: isize, rad: isize, c: Color) {
        for yy in y..(y + h) {
            for xx in x..(x + w) {
                let dx = if xx < x + rad {
                    x + rad - xx
                } else if xx >= x + w - rad {
                    xx - (x + w - rad - 1)
                } else {
                    0
                };
                let dy = if yy < y + rad {
                    y + rad - yy
                } else if yy >= y + h - rad {
                    yy - (y + h - rad - 1)
                } else {
                    0
                };
                if dx * dx + dy * dy <= rad * rad {
                    self.blend(xx, yy, c);
                }
            }
        }
    }

    fn ellipse(&mut self, cx: f32, cy: f32, rx: f32, ry: f32, c: Color) {
        let min_x = (cx - rx - 1.0).floor() as isize;
        let max_x = (cx + rx + 1.0).ceil() as isize;
        let min_y = (cy - ry - 1.0).floor() as isize;
        let max_y = (cy + ry + 1.0).ceil() as isize;
        for y in min_y..=max_y {
            for x in min_x..=max_x {
                let dx = (x as f32 + 0.5 - cx) / rx;
                let dy = (y as f32 + 0.5 - cy) / ry;
                if dx * dx + dy * dy <= 1.0 {
                    self.blend(x, y, c);
                }
            }
        }
    }

    /// Downsample from 32x32 onto target (w, h) using box filtering.
    fn downsample(&self, tw: usize, th: usize) -> Canvas {
        if self.w == tw && self.h == th {
            return Canvas {
                w: tw,
                h: th,
                px: self.px.clone(),
            };
        }
        let mut out = Canvas::new(tw, th);
        let sx = self.w as f32 / tw as f32;
        let sy = self.h as f32 / th as f32;
        for y in 0..th {
            for x in 0..tw {
                let x0 = x as f32 * sx;
                let x1 = (x + 1) as f32 * sx;
                let y0 = y as f32 * sy;
                let y1 = (y + 1) as f32 * sy;
                let mut r = 0.0f32;
                let mut g = 0.0f32;
                let mut b = 0.0f32;
                let mut a = 0.0f32;
                let mut wsum = 0.0f32;
                for yy in (y0.floor() as usize)..(y1.ceil() as usize).min(self.h) {
                    let wy = ((yy + 1) as f32).min(y1) - (yy as f32).max(y0);
                    for xx in (x0.floor() as usize)..(x1.ceil() as usize).min(self.w) {
                        let wx = ((xx + 1) as f32).min(x1) - (xx as f32).max(x0);
                        let wt = wx * wy;
                        let p = self.px[yy * self.w + xx];
                        let pa = p.a as f32 / 255.0;
                        r += p.r as f32 * pa * wt;
                        g += p.g as f32 * pa * wt;
                        b += p.b as f32 * pa * wt;
                        a += pa * wt;
                        wsum += wt;
                    }
                }
                if a > 0.001 && wsum > 0.0 {
                    let out_a = (a / wsum).clamp(0.0, 1.0);
                    out.px[y * tw + x] = Color {
                        r: (r / a).clamp(0.0, 255.0).round() as u8,
                        g: (g / a).clamp(0.0, 255.0).round() as u8,
                        b: (b / a).clamp(0.0, 255.0).round() as u8,
                        a: (out_a * 255.0).round() as u8,
                    };
                }
            }
        }
        out
    }

    fn blit_outlined_bitmap(&mut self, ox: isize, oy: isize, rows: &[&str], fg: Color, outline: Color) {
        let h = rows.len() as isize;
        let w = rows.first().map(|r| r.len() as isize).unwrap_or(0);
        let filled = |x: isize, y: isize| -> bool {
            if x < 0 || y < 0 || y >= h || x >= w {
                return false;
            }
            rows[y as usize].as_bytes()[x as usize] == b'#'
        };
        // 4-neighbor dark outline so bare profile glyphs pop cleanly with NO circle background.
        for y in -1..=h {
            for x in -1..=w {
                if !filled(x, y)
                    && (filled(x - 1, y) || filled(x + 1, y) || filled(x, y - 1) || filled(x, y + 1))
                {
                    self.blend(ox + x, oy + y, outline);
                }
            }
        }
        for y in 0..h {
            for x in 0..w {
                if filled(x, y) {
                    self.blend(ox + x, oy + y, fg);
                }
            }
        }
    }

    fn draw_bitmap_text_centered(&mut self, cx: isize, y: isize, text: &str, c: Color, scale: isize) {
        let glyphs: Vec<&[u8; 5]> = text.bytes().map(glyph_3x5).collect();
        let gap = scale;
        let char_w = 3 * scale;
        let total_w = if glyphs.is_empty() {
            0
        } else {
            glyphs.len() as isize * char_w + (glyphs.len() as isize - 1) * gap
        };
        let mut x = cx - total_w / 2;
        for g in glyphs {
            for row in 0..5 {
                let bits = g[row];
                for col in 0..3 {
                    if (bits >> (2 - col)) & 1 == 1 {
                        self.rect(x + col as isize * scale, y + row as isize * scale, scale, scale, c);
                    }
                }
            }
            x += char_w + gap;
        }
    }
}

fn glyph_3x5(ch: u8) -> &'static [u8; 5] {
    match ch {
        b'0' => &[0b111, 0b101, 0b101, 0b101, 0b111],
        b'1' => &[0b010, 0b110, 0b010, 0b010, 0b111],
        b'2' => &[0b111, 0b001, 0b111, 0b100, 0b111],
        b'3' => &[0b111, 0b001, 0b111, 0b001, 0b111],
        b'4' => &[0b101, 0b101, 0b111, 0b001, 0b001],
        b'5' => &[0b111, 0b100, 0b111, 0b001, 0b111],
        b'6' => &[0b111, 0b100, 0b111, 0b101, 0b111],
        b'7' => &[0b111, 0b001, 0b001, 0b010, 0b010],
        b'8' => &[0b111, 0b101, 0b111, 0b101, 0b111],
        b'9' => &[0b111, 0b101, 0b111, 0b001, 0b111],
        b'-' => &[0b000, 0b000, 0b111, 0b000, 0b000],
        _ => &[0b000, 0b000, 0b000, 0b000, 0b000],
    }
}

fn batt_color(pct: Option<u8>, charging: ChargingState, connected: bool) -> Color {
    if !connected {
        return Color::rgb(0x88, 0x8C, 0x94);
    }
    if charging.is_powered() {
        return Color::rgb(0x3D, 0xE6, 0x9A);
    }
    match pct {
        Some(p) if p <= 15 => Color::rgb(0xFF, 0x4D, 0x4D),
        Some(p) if p <= 30 => Color::rgb(0xFF, 0xC8, 0x2E),
        Some(_) => Color::rgb(0xF5, 0xF7, 0xFA),
        None => Color::rgb(0xAA, 0xB0, 0xBA),
    }
}

fn draw_keyboard_top(cv: &mut Canvas, body: Color, outline: Color) {
    // Sleek keyboard silhouette occupying upper 18 rows of 32x32 canvas.
    cv.round_rect(1, 2, 30, 16, 3, outline);
    cv.round_rect(2, 3, 28, 14, 2, body);
    // Crisp keycap cutouts (3 rows).
    let hole = Color::rgb(0x1D, 0x22, 0x2C);
    for col in 0..6 {
        cv.rect(4 + col * 4, 5, 3, 2, hole);
        cv.rect(4 + col * 4, 9, 3, 2, hole);
    }
    cv.rect(4, 13, 4, 2, hole);
    cv.rect(10, 13, 12, 2, hole);
    cv.rect(24, 13, 4, 2, hole);
}

fn draw_mouse_top(cv: &mut Canvas, body: Color, outline: Color) {
    // Sculpted mouse silhouette slightly left-of-center to leave room for the bare profile glyph on lower-right.
    cv.ellipse(12.5, 10.0, 9.0, 9.6, outline);
    cv.ellipse(12.5, 10.0, 7.6, 8.2, body);
    let slit = Color::rgb(0x1D, 0x22, 0x2C);
    cv.rect(12, 2, 1, 7, slit);
    cv.rect(11, 4, 3, 3, slit);
}

fn draw_audio_top(cv: &mut Canvas, body: Color, outline: Color) {
    // Classic headphones arch + earcups in upper 18px.
    for angle_i in 0..=40 {
        let a = std::f32::consts::PI * (angle_i as f32 / 40.0);
        let cx = 16.0 - 9.5 * a.cos();
        let cy = 11.5 - 8.5 * a.sin();
        cv.ellipse(cx, cy, 2.2, 2.2, outline);
    }
    for angle_i in 0..=40 {
        let a = std::f32::consts::PI * (angle_i as f32 / 40.0);
        let cx = 16.0 - 9.5 * a.cos();
        let cy = 11.5 - 8.5 * a.sin();
        cv.ellipse(cx, cy, 1.3, 1.3, body);
    }
    cv.round_rect(4, 10, 6, 8, 2, outline);
    cv.round_rect(5, 11, 4, 6, 1, body);
    cv.round_rect(22, 10, 6, 8, 2, outline);
    cv.round_rect(23, 11, 4, 6, 1, body);
}

fn draw_gamepad_top(cv: &mut Canvas, body: Color, outline: Color) {
    cv.round_rect(3, 4, 26, 13, 5, outline);
    cv.round_rect(4, 5, 24, 11, 4, body);
    let hole = Color::rgb(0x1D, 0x22, 0x2C);
    // D-pad
    cv.rect(9, 8, 2, 5, hole);
    cv.rect(7, 10, 6, 2, hole);
    // ABXY dots
    cv.rect(21, 8, 2, 2, hole);
    cv.rect(19, 10, 2, 2, hole);
    cv.rect(23, 10, 2, 2, hole);
    cv.rect(21, 12, 2, 2, hole);
}

fn draw_generic_bt_top(cv: &mut Canvas, body: Color, outline: Color) {
    cv.round_rect(7, 2, 18, 16, 4, outline);
    cv.round_rect(8, 3, 16, 14, 3, body);
    let hole = Color::rgb(0x1D, 0x22, 0x2C);
    cv.rect(15, 5, 2, 10, hole);
    cv.rect(17, 6, 2, 2, hole);
    cv.rect(17, 12, 2, 2, hole);
    cv.rect(12, 8, 3, 2, hole);
    cv.rect(12, 11, 3, 2, hole);
}

fn draw_profile_glyph(cv: &mut Canvas, profile: MouseProfile) {
    let (r, g, b) = profile.color_rgb();
    let fg = Color::rgb(r, g, b);
    let outline = Color::rgb(0x0E, 0x10, 0x15);

    // Bare glyph placed lower-right overlapping the mouse — NO circle background!
    match profile {
        MouseProfile::Ddm | MouseProfile::Other(_) => {
            const APERTURE: &[&str] = &[
                "..####...",
                ".##..##..",
                "##.##.##.",
                "#.#..#.#.",
                "#.#..#.#.",
                "##.##.##.",
                ".##..##..",
                "..####...",
            ];
            cv.blit_outlined_bitmap(20, 9, APERTURE, fg, outline);
        }
        MouseProfile::Tac | MouseProfile::Hero => {
            const PISTOL: &[&str] = &[
                "##########",
                "##########",
                "###.##....",
                "###.......",
                "##........",
                "##........",
                "##........",
            ];
            cv.blit_outlined_bitmap(19, 10, PISTOL, fg, outline);
        }
        MouseProfile::Melee => {
            const SWORD: &[&str] = &[
                "...#...",
                "..###..",
                "..###..",
                "..###..",
                "..###..",
                "..###..",
                "#######",
                "...#...",
                "...#...",
            ];
            cv.blit_outlined_bitmap(21, 8, SWORD, fg, outline);
        }
    }
}

fn draw_charging_bolt_dot(cv: &mut Canvas, size: usize) {
    // Tiny crisp bright green/mint charging dot on the top-left corner of the icon.
    let d = if size >= 24 { 4 } else { 3 };
    cv.rect(0, 0, d + 1, d + 1, Color::rgb(0x0E, 0x12, 0x18));
    cv.rect(1, 1, d - 1, d - 1, Color::rgb(0x3D, 0xE6, 0x9A));
}

pub fn render_device_icon(
    glyph: DeviceGlyph,
    battery: Option<u8>,
    charging: ChargingState,
    connected: bool,
    profile: Option<MouseProfile>,
) -> HICON {
    let sm = unsafe { GetSystemMetrics(SM_CXSMICON) };
    let size = sm.clamp(16, 32) as usize;

    let outline = Color::rgb(0x0E, 0x12, 0x18);
    let body = if connected {
        Color::rgb(0xE8, 0xEC, 0xF2)
    } else {
        Color::rgb(0x6E, 0x74, 0x80)
    };

    let mut hi = Canvas::new(32, 32);
    match glyph {
        DeviceGlyph::Keyboard => draw_keyboard_top(&mut hi, body, outline),
        DeviceGlyph::Mouse => {
            draw_mouse_top(&mut hi, body, outline);
            if let Some(p) = profile {
                draw_profile_glyph(&mut hi, p);
            }
        }
        DeviceGlyph::Headphones | DeviceGlyph::Earbuds => draw_audio_top(&mut hi, body, outline),
        DeviceGlyph::Gamepad => draw_gamepad_top(&mut hi, body, outline),
        DeviceGlyph::GenericBt => draw_generic_bt_top(&mut hi, body, outline),
    }

    let mut cv = hi.downsample(size, size);

    // Draw razor-sharp battery pill at the bottom directly at native pixel resolution.
    let label = match battery {
        Some(p) if p >= 100 && size <= 16 => "100".to_string(),
        Some(p) => p.to_string(),
        None => "--".to_string(),
    };
    let pill_h = if size >= 28 { 9 } else { 7 };
    let pill_y = size as isize - pill_h;
    let pill_border = Color::rgba(0x0A, 0x0D, 0x12, 235);
    let pill_fill = if charging.is_powered() {
        Color::rgba(0x10, 0x2F, 0x24, 240)
    } else {
        Color::rgba(0x14, 0x18, 0x20, 235)
    };
    let pill_w = if label.len() >= 3 {
        size as isize
    } else {
        (size as isize - 2).max(11)
    };
    let pill_x = (size as isize - pill_w) / 2;
    cv.round_rect(pill_x, pill_y, pill_w, pill_h, 2, pill_border);
    if pill_w > 2 && pill_h > 2 {
        cv.round_rect(pill_x + 1, pill_y + 1, pill_w - 2, pill_h - 2, 1, pill_fill);
    }

    let txt_color = batt_color(battery, charging, connected);
    // Keep 3-digit "100" fitting at 16px cleanly (3*3 + 2*1 = 11px wide inside 16px!).
    let text_y = pill_y + (pill_h - 5) / 2;
    cv.draw_bitmap_text_centered(size as isize / 2, text_y, &label, txt_color, 1);

    if charging.is_powered() && connected {
        draw_charging_bolt_dot(&mut cv, size);
    }

    canvas_to_hicon(&cv)
}

fn canvas_to_hicon(cv: &Canvas) -> HICON {
    let w = cv.w as i32;
    let h = cv.h as i32;
    let mut bmi: BITMAPINFO = unsafe { zeroed() };
    bmi.bmiHeader = BITMAPINFOHEADER {
        biSize: size_of::<BITMAPINFOHEADER>() as u32,
        biWidth: w,
        biHeight: -h, // top-down
        biPlanes: 1,
        biBitCount: 32,
        biCompression: BI_RGB,
        ..unsafe { zeroed() }
    };

    let hdc = unsafe { GetDC(null_mut()) };
    let mut bits_ptr: *mut std::ffi::c_void = null_mut();
    let hbm_color = unsafe { CreateDIBSection(hdc, &bmi, DIB_RGB_COLORS, &mut bits_ptr, null_mut(), 0) };
    unsafe { ReleaseDC(null_mut(), hdc) };

    if !bits_ptr.is_null() {
        let out = unsafe { std::slice::from_raw_parts_mut(bits_ptr as *mut u8, cv.w * cv.h * 4) };
        for (i, p) in cv.px.iter().enumerate() {
            // BGRA premultiplied alpha works best with Shell_NotifyIconW on Windows 11.
            let o = i * 4;
            let a = p.a as u16;
            out[o] = ((p.b as u16 * a) / 255) as u8;
            out[o + 1] = ((p.g as u16 * a) / 255) as u8;
            out[o + 2] = ((p.r as u16 * a) / 255) as u8;
            out[o + 3] = p.a;
        }
    }

    let mask_bytes_len = ((cv.w + 15) / 16) * 2 * cv.h;
    let mask = vec![0u8; mask_bytes_len];
    let hbm_mask = unsafe { CreateBitmap(w, h, 1, 1, mask.as_ptr() as *const _) };

    let icon_info = ICONINFO {
        fIcon: 1,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: hbm_mask,
        hbmColor: hbm_color,
    };
    let hicon = unsafe { CreateIconIndirect(&icon_info) };

    unsafe {
        if !hbm_color.is_null() {
            DeleteObject(hbm_color);
        }
        if !hbm_mask.is_null() {
            DeleteObject(hbm_mask);
        }
    }
    let _ = null::<u8>();
    hicon
}
