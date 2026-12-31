use std::collections::HashMap;
use std::f32::consts::PI;
use std::fs;
use std::sync::{Mutex, OnceLock};

use fontdue::{Font, FontSettings, Metrics};
use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::model::{ChargingState, DeviceGlyph, MouseProfile, Snapshot};

#[derive(Clone, Debug)]
pub struct SlotHitbox {
    pub x0: i32,
    pub x1: i32,
    pub tooltip: String,
}

pub struct RenderedStrip {
    pub pixmap: Pixmap,
    pub slots: Vec<SlotHitbox>,
}

type GlyphMap = HashMap<char, (Metrics, Vec<u8>)>;
static GLYPH_CACHE: OnceLock<Mutex<HashMap<u32, GlyphMap>>> = OnceLock::new();

fn with_glyph_map<R>(px_size: f32, chars: &str, f: impl FnOnce(&GlyphMap) -> R) -> R {
    let key = (px_size * 10.0).round() as u32;
    let cache = GLYPH_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap();
    let entry = guard.entry(key).or_default();
    let missing: Vec<char> = chars.chars().filter(|c| !entry.contains_key(c)).collect();
    if !missing.is_empty() {
        let candidates = [
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
        ];
        for path in candidates {
            if let Ok(bytes) = fs::read(path) {
                if let Ok(font) = Font::from_bytes(bytes, FontSettings::default()) {
                    for ch in missing {
                        entry.insert(ch, font.rasterize(ch, px_size));
                    }
                    // `font` & raw 974 KB TTF bytes drop immediately here!
                    break;
                }
            }
        }
    }
    f(entry)
}

pub fn measure_text_width(text: &str, px_size: f32) -> f32 {
    with_glyph_map(px_size, text, |map| {
        text.chars()
            .filter_map(|ch| map.get(&ch))
            .map(|(m, _)| m.advance_width)
            .sum()
    })
}

pub fn draw_text_at(pm: &mut Pixmap, x: f32, y: f32, text: &str, px_size: f32, color: (u8, u8, u8)) {
    with_glyph_map(px_size, text, |map| {
        let glyphs: Vec<&(Metrics, Vec<u8>)> = text.chars().filter_map(|ch| map.get(&ch)).collect();
        if glyphs.is_empty() {
            return;
        }
        let baseline = y + px_size * 0.85;
        let mut pen_x = x;
        let pw = pm.width() as i32;
        let ph = pm.height() as i32;
        let data = pm.data_mut();

        for (m, bmp) in glyphs {
            let gx = (pen_x + m.xmin as f32).round() as i32;
            let gy = (baseline - m.ymin as f32 - m.height as f32).round() as i32;
            for row in 0..m.height as i32 {
                let py = gy + row;
                if py < 0 || py >= ph {
                    continue;
                }
                for col in 0..m.width as i32 {
                    let px = gx + col;
                    if px < 0 || px >= pw {
                        continue;
                    }
                    let cov = bmp[(row * m.width as i32 + col) as usize] as f32 / 255.0;
                    if cov <= 0.004 {
                        continue;
                    }
                    let idx = ((py * pw + px) * 4) as usize;
                    let inv = 1.0 - cov;
                    data[idx] = (color.0 as f32 * cov + data[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 1] = (color.1 as f32 * cov + data[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 2] = (color.2 as f32 * cov + data[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 3] = (255.0 * cov + data[idx + 3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                }
            }
            pen_x += m.advance_width;
        }
    });
}

fn c_rgba(r: u8, g: u8, b: u8, a: u8) -> Color {
    Color::from_rgba8(r, g, b, a)
}

fn paint_solid(c: Color) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color(c);
    p.anti_alias = true;
    p
}

pub fn push_round_rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32, r: f32) {
    let r = r.min(w * 0.5).min(h * 0.5);
    let k = 0.552_284_8 * r;
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
}

fn build_round_rect(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    push_round_rect(&mut pb, x, y, w, h, r);
    pb.finish()
}

fn build_ellipse(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
    let k = 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + rx * k, cy - ry, cx + rx, cy - ry * k, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ry * k, cx + rx * k, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - rx * k, cy + ry, cx - rx, cy + ry * k, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ry * k, cx - rx * k, cy - ry, cx, cy - ry);
    pb.close();
    pb.finish()
}

fn draw_keyboard_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, bg_cut: Color, stroke_c: Color) {
    let w = 31.0 * s;
    let h = 19.0 * s;
    let x = cx - w * 0.5;
    let y = cy - h * 0.5;
    if let Some(p) = build_round_rect(x, y, w, h, 3.0 * s) {
        pm.fill_path(&p, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 1.15 * s, ..Stroke::default() };
        pm.stroke_path(&p, &paint_solid(stroke_c), &st, Transform::identity(), None);
    }
    // Crisp keycap matrix matching sleek mechanical keyboard proportions.
    let mut pb = PathBuilder::new();
    let kw = 3.2 * s;
    let kh = 2.6 * s;
    let gx = 4.6 * s;
    let left = x + 3.6 * s;
    for row in 0..2 {
        let ry = y + 3.5 * s + row as f32 * 4.4 * s;
        for col in 0..5 {
            push_round_rect(&mut pb, left + col as f32 * gx, ry, kw, kh, 0.7 * s);
        }
    }
    // Bottom modifier + spacebar row
    let by = y + 12.6 * s;
    push_round_rect(&mut pb, left, by, 4.4 * s, kh, 0.7 * s);
    push_round_rect(&mut pb, left + 6.0 * s, by, 12.2 * s, kh, 0.7 * s);
    push_round_rect(&mut pb, left + 19.8 * s, by, 4.2 * s, kh, 0.7 * s);
    if let Some(keys) = pb.finish() {
        pm.fill_path(&keys, &paint_solid(bg_cut), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_mouse_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, bg_cut: Color, stroke_c: Color) {
    // Sleek sculpted vertical mouse silhouette.
    let rx = 8.4 * s;
    let ry = 12.6 * s;
    if let Some(body) = build_ellipse(cx, cy, rx, ry) {
        pm.fill_path(&body, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 1.15 * s, ..Stroke::default() };
        pm.stroke_path(&body, &paint_solid(stroke_c), &st, Transform::identity(), None);
    }
    // Center split line + horizontal button seam.
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry + 0.8 * s);
    pb.line_to(cx, cy - 2.6 * s);
    if let Some(seam) = pb.finish() {
        let st = Stroke { width: 1.3 * s, line_cap: LineCap::Round, ..Stroke::default() };
        pm.stroke_path(&seam, &paint_solid(bg_cut), &st, Transform::identity(), None);
    }
    // Subtle scroll wheel capsule.
    if let Some(wheel) = build_round_rect(cx - 1.5 * s, cy - 8.6 * s, 3.0 * s, 5.4 * s, 1.3 * s) {
        pm.fill_path(&wheel, &paint_solid(bg_cut), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_aperture_glyph(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, color: Color, halo: Color) {
    // 6-blade stylized aperture/swirl matching Keychron Launcher's picon-1 / Profile 5 icon — NO circle background!
    let blades = 6usize;
    let inner_r = r * 0.42;
    let outer_r = r;

    // Subtle dark halo behind the ring so it reads sharply over the mouse body without a solid badge circle.
    let mut halo_pb = PathBuilder::new();
    for i in 0..blades {
        let a0 = (i as f32 / blades as f32) * 2.0 * PI;
        let a1 = a0 + 0.82;
        let at = a0 + 0.46;
        let x0 = cx + inner_r * a0.cos();
        let y0 = cy + inner_r * a0.sin();
        let x1 = cx + outer_r * a1.cos();
        let y1 = cy + outer_r * a1.sin();
        let x2 = cx + outer_r * (at + 0.85).cos();
        let y2 = cy + outer_r * (at + 0.85).sin();
        let x3 = cx + inner_r * (a0 + 0.88).cos();
        let y3 = cy + inner_r * (a0 + 0.88).sin();
        halo_pb.move_to(x0, y0);
        halo_pb.line_to(x1, y1);
        halo_pb.line_to(x2, y2);
        halo_pb.line_to(x3, y3);
        halo_pb.close();
    }
    if let Some(p) = halo_pb.finish() {
        let st = Stroke {
            width: r * 0.34,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint_solid(halo), &st, Transform::identity(), None);
        pm.fill_path(&p, &paint_solid(color), FillRule::Winding, Transform::identity(), None);
        // Tiny dark center cutout so blades stay razor distinct.
        if let Some(hole) = build_ellipse(cx, cy, inner_r * 0.85, inner_r * 0.85) {
            pm.fill_path(&hole, &paint_solid(halo), FillRule::Winding, Transform::identity(), None);
        }
    }
}

fn draw_pistol_glyph(pm: &mut Pixmap, ox: f32, oy: f32, w: f32, color: Color, halo: Color) {
    // Crisp side-profile tactical pistol matching Keychron Launcher's Tac/Hero icons — NO circle background!
    let s = w / 16.0;
    let mut pb = PathBuilder::new();
    // Upper slide + barrel
    pb.move_to(ox + 1.0 * s, oy + 2.0 * s);
    pb.line_to(ox + 14.8 * s, oy + 2.0 * s);
    pb.line_to(ox + 15.2 * s, oy + 2.6 * s);
    pb.line_to(ox + 15.2 * s, oy + 5.6 * s);
    pb.line_to(ox + 14.2 * s, oy + 6.2 * s);
    pb.line_to(ox + 8.6 * s, oy + 6.2 * s);
    // Trigger guard curve
    pb.line_to(ox + 8.2 * s, oy + 8.6 * s);
    pb.line_to(ox + 5.8 * s, oy + 8.6 * s);
    // Angled grip
    pb.line_to(ox + 4.4 * s, oy + 14.0 * s);
    pb.line_to(ox + 0.8 * s, oy + 14.0 * s);
    pb.line_to(ox + 2.2 * s, oy + 7.2 * s);
    pb.line_to(ox + 1.0 * s, oy + 6.0 * s);
    pb.close();

    if let Some(p) = pb.finish() {
        let st = Stroke {
            width: 2.2 * s,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint_solid(halo), &st, Transform::identity(), None);
        pm.fill_path(&p, &paint_solid(color), FillRule::Winding, Transform::identity(), None);
    }
    // Small dark trigger cutout
    if let Some(cut) = build_round_rect(ox + 5.8 * s, oy + 6.2 * s, 1.8 * s, 1.8 * s, 0.4 * s) {
        pm.fill_path(&cut, &paint_solid(halo), FillRule::Winding, Transform::identity(), None);
    }
    // Rear sight pip
    if let Some(sight) = build_round_rect(ox + 1.8 * s, oy + 0.8 * s, 1.8 * s, 1.4 * s, 0.3 * s) {
        pm.fill_path(&sight, &paint_solid(halo), FillRule::Winding, Transform::identity(), None);
        pm.fill_path(&sight, &paint_solid(color), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_sword_glyph(pm: &mut Pixmap, cx: f32, cy: f32, h: f32, color: Color, halo: Color) {
    // Vertical stylized sword matching Keychron Launcher's Melee/Souls Like icon — NO circle background!
    let s = h / 18.0;
    let mut pb = PathBuilder::new();
    // Blade tip -> blade -> crossguard -> grip -> pommel
    pb.move_to(cx, cy - 8.8 * s);
    pb.line_to(cx + 2.3 * s, cy - 5.2 * s);
    pb.line_to(cx + 2.0 * s, cy + 2.6 * s);
    pb.line_to(cx + 5.4 * s, cy + 2.6 * s);
    pb.line_to(cx + 5.4 * s, cy + 4.4 * s);
    pb.line_to(cx + 1.4 * s, cy + 4.4 * s);
    pb.line_to(cx + 1.4 * s, cy + 8.6 * s);
    pb.line_to(cx - 1.4 * s, cy + 8.6 * s);
    pb.line_to(cx - 1.4 * s, cy + 4.4 * s);
    pb.line_to(cx - 5.4 * s, cy + 4.4 * s);
    pb.line_to(cx - 5.4 * s, cy + 2.6 * s);
    pb.line_to(cx - 2.0 * s, cy + 2.6 * s);
    pb.line_to(cx - 2.3 * s, cy - 5.2 * s);
    pb.close();

    if let Some(p) = pb.finish() {
        let st = Stroke {
            width: 2.0 * s,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint_solid(halo), &st, Transform::identity(), None);
        pm.fill_path(&p, &paint_solid(color), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_profile_overlay(pm: &mut Pixmap, anchor_x: f32, anchor_y: f32, s: f32, profile: MouseProfile, halo: Color) {
    let (r, g, b) = profile.color_rgb();
    let fg = c_rgba(r, g, b, 255);
    match profile {
        MouseProfile::Ddm | MouseProfile::Other(_) => {
            draw_aperture_glyph(pm, anchor_x, anchor_y, 7.6 * s, fg, halo);
        }
        MouseProfile::Tac | MouseProfile::Hero => {
            draw_pistol_glyph(pm, anchor_x - 8.2 * s, anchor_y - 6.8 * s, 16.4 * s, fg, halo);
        }
        MouseProfile::Melee => {
            draw_sword_glyph(pm, anchor_x, anchor_y, 16.6 * s, fg, halo);
        }
    }
}

fn draw_earbuds_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, stroke_c: Color) {
    // Sleek pair of TWS in-ear earbuds (angled buds + slim vertical stems) — e.g. OnePlus Buds Pro 3.
    // Left earbud
    if let Some(stem) = build_round_rect(cx - 7.8 * s, cy - 2.0 * s, 3.2 * s, 11.4 * s, 1.5 * s) {
        let st = Stroke { width: 1.8 * s, ..Stroke::default() };
        pm.stroke_path(&stem, &paint_solid(stroke_c), &st, Transform::identity(), None);
        pm.fill_path(&stem, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
    }
    if let Some(bud) = build_ellipse(cx - 7.2 * s, cy - 4.0 * s, 5.0 * s, 4.4 * s) {
        let st = Stroke { width: 1.8 * s, ..Stroke::default() };
        pm.stroke_path(&bud, &paint_solid(stroke_c), &st, Transform::identity(), None);
        pm.fill_path(&bud, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
    }
    // Right earbud
    if let Some(stem) = build_round_rect(cx + 4.6 * s, cy - 2.0 * s, 3.2 * s, 11.4 * s, 1.5 * s) {
        let st = Stroke { width: 1.8 * s, ..Stroke::default() };
        pm.stroke_path(&stem, &paint_solid(stroke_c), &st, Transform::identity(), None);
        pm.fill_path(&stem, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
    }
    if let Some(bud) = build_ellipse(cx + 7.2 * s, cy - 4.0 * s, 5.0 * s, 4.4 * s) {
        let st = Stroke { width: 1.8 * s, ..Stroke::default() };
        pm.stroke_path(&bud, &paint_solid(stroke_c), &st, Transform::identity(), None);
        pm.fill_path(&bud, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_headphones_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, stroke_c: Color) {
    // Sleek over-ear headphones headband arc + cushioned earcups — e.g. Sony WH-CH520.
    let mut pb = PathBuilder::new();
    let rx = 9.8 * s;
    let ry = 9.0 * s;
    let ay = cy + 0.5 * s;
    for i in 0..=28 {
        let a = PI + (i as f32 / 28.0) * PI;
        let x = cx + rx * a.cos();
        let y = ay + ry * a.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    if let Some(arc) = pb.finish() {
        let st_out = Stroke { width: 4.8 * s, line_cap: LineCap::Round, ..Stroke::default() };
        pm.stroke_path(&arc, &paint_solid(stroke_c), &st_out, Transform::identity(), None);
        let st_fg = Stroke { width: 2.8 * s, line_cap: LineCap::Round, ..Stroke::default() };
        pm.stroke_path(&arc, &paint_solid(fg), &st_fg, Transform::identity(), None);
    }
    for dx in [-9.8 * s, 9.8 * s] {
        if let Some(cup) = build_round_rect(cx + dx - 3.3 * s, cy - 0.5 * s, 6.6 * s, 10.6 * s, 2.8 * s) {
            pm.fill_path(&cup, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0 * s, ..Stroke::default() };
            pm.stroke_path(&cup, &paint_solid(stroke_c), &st, Transform::identity(), None);
        }
    }
}

fn draw_gamepad_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, bg_cut: Color, stroke_c: Color) {
    if let Some(body) = build_round_rect(cx - 13.0 * s, cy - 7.5 * s, 26.0 * s, 15.0 * s, 6.5 * s) {
        pm.fill_path(&body, &paint_solid(fg), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 1.1 * s, ..Stroke::default() };
        pm.stroke_path(&body, &paint_solid(stroke_c), &st, Transform::identity(), None);
    }
    let mut pb = PathBuilder::new();
    push_round_rect(&mut pb, cx - 8.2 * s, cy - 1.2 * s, 6.0 * s, 2.4 * s, 0.7 * s);
    push_round_rect(&mut pb, cx - 6.4 * s, cy - 3.0 * s, 2.4 * s, 6.0 * s, 0.7 * s);
    if let Some(dpad) = pb.finish() {
        pm.fill_path(&dpad, &paint_solid(bg_cut), FillRule::Winding, Transform::identity(), None);
    }
    for (dx, dy) in [(5.6, -2.2), (8.2, 0.0), (5.6, 2.2), (3.0, 0.0)] {
        if let Some(btn) = build_ellipse(cx + dx * s, cy + dy * s, 1.15 * s, 1.15 * s) {
            pm.fill_path(&btn, &paint_solid(bg_cut), FillRule::Winding, Transform::identity(), None);
        }
    }
}

fn draw_generic_bt_icon(pm: &mut Pixmap, cx: f32, cy: f32, s: f32, fg: Color, stroke_c: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx - 4.5 * s, cy - 4.5 * s);
    pb.line_to(cx + 4.8 * s, cy + 4.6 * s);
    pb.line_to(cx, cy + 9.2 * s);
    pb.line_to(cx, cy - 9.2 * s);
    pb.line_to(cx + 4.8 * s, cy - 4.6 * s);
    pb.line_to(cx - 4.5 * s, cy + 4.5 * s);
    if let Some(p) = pb.finish() {
        let st_out = Stroke {
            width: 3.8 * s,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint_solid(stroke_c), &st_out, Transform::identity(), None);
        let st_fg = Stroke {
            width: 2.1 * s,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&p, &paint_solid(fg), &st_fg, Transform::identity(), None);
    }
}

fn draw_charging_bolt(pm: &mut Pixmap, cx: f32, cy: f32, s: f32) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx + 1.0 * s, cy - 5.2 * s);
    pb.line_to(cx - 3.0 * s, cy + 0.5 * s);
    pb.line_to(cx + 0.2 * s, cy + 0.5 * s);
    pb.line_to(cx - 1.2 * s, cy + 5.2 * s);
    pb.line_to(cx + 3.0 * s, cy - 0.6 * s);
    pb.line_to(cx - 0.2 * s, cy - 0.6 * s);
    pb.close();
    if let Some(p) = pb.finish() {
        let st = Stroke { width: 1.5 * s, line_join: LineJoin::Round, ..Stroke::default() };
        pm.stroke_path(&p, &paint_solid(c_rgba(12, 16, 22, 240)), &st, Transform::identity(), None);
        pm.fill_path(&p, &paint_solid(c_rgba(61, 230, 154, 255)), FillRule::Winding, Transform::identity(), None);
    }
}

fn draw_text_centered(pm: &mut Pixmap, cx: f32, cy: f32, text: &str, px_size: f32, color: (u8, u8, u8)) {
    with_glyph_map(px_size, "0123456789%-CHGFUL", |map| {
        let glyphs: Vec<&(Metrics, Vec<u8>)> = text.chars().filter_map(|ch| map.get(&ch)).collect();
        if glyphs.is_empty() {
            return;
        }
        let total_w: i32 = glyphs.iter().map(|(m, _)| m.advance_width.round() as i32).sum();
        let max_h = glyphs.iter().map(|(m, _)| m.height as i32).max().unwrap_or(0);
        let baseline = cy + max_h as f32 * 0.5;
        let mut pen_x = cx - total_w as f32 * 0.5;
        let pw = pm.width() as i32;
        let ph = pm.height() as i32;
        let data = pm.data_mut();

        for (m, bmp) in glyphs {
            let gx = (pen_x + m.xmin as f32).round() as i32;
            let gy = (baseline - m.ymin as f32 - m.height as f32).round() as i32;
            for row in 0..m.height as i32 {
                let py = gy + row;
                if py < 0 || py >= ph {
                    continue;
                }
                for col in 0..m.width as i32 {
                    let px = gx + col;
                    if px < 0 || px >= pw {
                        continue;
                    }
                    let cov = bmp[(row * m.width as i32 + col) as usize] as f32 / 255.0;
                    if cov <= 0.004 {
                        continue;
                    }
                    let idx = ((py * pw + px) * 4) as usize;
                    let inv = 1.0 - cov;
                    data[idx] = (color.0 as f32 * cov + data[idx] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 1] = (color.1 as f32 * cov + data[idx + 1] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 2] = (color.2 as f32 * cov + data[idx + 2] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                    data[idx + 3] = (255.0 * cov + data[idx + 3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
                }
            }
            pen_x += m.advance_width;
        }
    });
}

fn pct_text_color(pct: Option<u8>, charging: ChargingState, connected: bool, dark_theme: bool) -> (u8, u8, u8) {
    if !connected {
        return (0x90, 0x96, 0xA0);
    }
    if charging.is_powered() {
        return (0x57, 0xF0, 0xAA);
    }
    match pct {
        Some(p) if p <= 15 => (0xFF, 0x5C, 0x5C),
        Some(p) if p <= 30 => (0xFF, 0xD1, 0x3E),
        Some(_) => {
            if dark_theme {
                (0xF5, 0xF7, 0xFA)
            } else {
                (0x16, 0x1A, 0x22)
            }
        }
        None => (0xA6, 0xAC, 0xB6),
    }
}

struct RenderItem {
    glyph: DeviceGlyph,
    battery: Option<u8>,
    charging: ChargingState,
    connected: bool,
    profile: Option<MouseProfile>,
    tooltip: String,
    width_units: f32,
}

fn build_items(snap: &Snapshot) -> Vec<RenderItem> {
    let mut items = Vec::with_capacity(2 + snap.bt_others.len());

    for &kind in crate::config::strip_order() {
        match kind {
            crate::config::StripKind::Keyboard => {
                // Keyboard (K8 Max) — show only while connected.
                if snap.keyboard.connected {
                    let kb_tip = if snap.keyboard.unpatched_hid {
                        format!("Keychron K8 Max ({}) — Battery N/A", snap.keyboard.transport.label())
                    } else if snap.keyboard.charging == ChargingState::Charging {
                        let mv = snap.keyboard.voltage_mv.map(|v| format!(" · {v} mV")).unwrap_or_default();
                        format!("Keychron K8 Max: Charging\n{}{mv}", snap.keyboard.transport.label())
                    } else if snap.keyboard.charging == ChargingState::Full {
                        let mv = snap.keyboard.voltage_mv.map(|v| format!(" · {v} mV")).unwrap_or_default();
                        format!("Keychron K8 Max: Full\n{}{mv}", snap.keyboard.transport.label())
                    } else {
                        let p = snap.keyboard.battery.map(|v| format!("{v}%")).unwrap_or_else(|| "--".into());
                        let mv = snap.keyboard.voltage_mv.map(|v| format!(" · {v} mV")).unwrap_or_default();
                        format!("Keychron K8 Max: {p}\n{}{mv}", snap.keyboard.transport.label())
                    };
                    items.push(RenderItem {
                        glyph: DeviceGlyph::Keyboard,
                        battery: snap.keyboard.battery,
                        charging: snap.keyboard.charging,
                        connected: true,
                        profile: None,
                        tooltip: kb_tip,
                        width_units: 39.0,
                    });
                }
            }
            crate::config::StripKind::Mouse => {
                // Mouse (G6 HE) — show only while connected.
                if snap.mouse.connected {
                    let m_tip = if snap.mouse.charging == ChargingState::Charging {
                        let prof = snap.mouse.profile.map(|x| format!(" · {}", x.name())).unwrap_or_default();
                        format!("Keychron G6 HE: Charging\n{}{prof}", snap.mouse.transport.label())
                    } else if snap.mouse.charging == ChargingState::Full {
                        let prof = snap.mouse.profile.map(|x| format!(" · {}", x.name())).unwrap_or_default();
                        format!("Keychron G6 HE: Full\n{}{prof}", snap.mouse.transport.label())
                    } else {
                        let p = snap.mouse.battery.map(|v| format!("{v}%")).unwrap_or_else(|| "--".into());
                        let prof = snap.mouse.profile.map(|x| format!(" · {}", x.name())).unwrap_or_default();
                        format!("Keychron G6 HE: {p}\n{}{prof}", snap.mouse.transport.label())
                    };
                    items.push(RenderItem {
                        glyph: DeviceGlyph::Mouse,
                        battery: snap.mouse.battery,
                        charging: snap.mouse.charging,
                        connected: true,
                        profile: snap.mouse.profile,
                        tooltip: m_tip,
                        width_units: 41.0,
                    });
                }
            }
            crate::config::StripKind::Bt => {
                // Other connected Bluetooth devices
                for bt in &snap.bt_others {
                    let p = bt.battery.map(|v| format!("{v}%")).unwrap_or_else(|| "Connected".into());
                    items.push(RenderItem {
                        glyph: bt.glyph,
                        battery: bt.battery,
                        charging: ChargingState::NotCharging,
                        connected: true,
                        profile: None,
                        tooltip: format!("{}: {p}", bt.name),
                        width_units: 39.0,
                    });
                }
            }
        }
    }

    items
}

pub fn render_taskbar_strip(snap: &Snapshot, taskbar_h: u32, dark_theme: bool) -> RenderedStrip {
    let h = taskbar_h.clamp(36, 96);
    // Reference vertical design height = 48 px (Windows 11 logical taskbar height).
    let s = h as f32 / 48.0;
    let items = build_items(snap);
    if items.is_empty() {
        return RenderedStrip {
            pixmap: Pixmap::new(1, 1).expect("empty pixmap"),
            slots: Vec::new(),
        };
    }
    let pad_x = 3.0 * s;
    let gap = 3.5 * s;

    let mut total_w = pad_x * 2.0;
    for (i, item) in items.iter().enumerate() {
        total_w += item.width_units * s;
        if i + 1 < items.len() {
            total_w += gap;
        }
    }
    let w = total_w.ceil().max(1.0) as u32;
    let mut pm = Pixmap::new(w, h).expect("create pixmap");
    // Tiny alpha=1 fill keeps the whole strip visually transparent while remaining
    // hit-testable for hover tooltips & right-click inside UpdateLayeredWindow.
    pm.fill(Color::from_rgba8(0, 0, 0, 1));

    let bg_cut = if dark_theme {
        c_rgba(0x18, 0x1C, 0x24, 255)
    } else {
        c_rgba(0xE8, 0xEC, 0xF2, 255)
    };
    let halo = if dark_theme {
        c_rgba(0x0E, 0x11, 0x16, 235)
    } else {
        c_rgba(0xFF, 0xFF, 0xFF, 230)
    };
    let stroke_c = if dark_theme {
        c_rgba(0x0D, 0x10, 0x15, 220)
    } else {
        c_rgba(0x28, 0x30, 0x3D, 160)
    };
    let pill_bg = if dark_theme {
        c_rgba(0x1E, 0x22, 0x2B, 225)
    } else {
        c_rgba(0xF5, 0xF7, 0xFA, 235)
    };
    let pill_bg_charge = if dark_theme {
        c_rgba(0x12, 0x34, 0x26, 235)
    } else {
        c_rgba(0xD8, 0xF5, 0xE7, 240)
    };
    let pill_border = if dark_theme {
        c_rgba(0x4E, 0x57, 0x69, 200)
    } else {
        c_rgba(0x8D, 0x99, 0xAE, 190)
    };
    let pill_border_charge = c_rgba(0x3D, 0xE6, 0x9A, 220);

    let mut cur_x = pad_x;
    let mut slots = Vec::with_capacity(items.len());
    let icon_cy = 16.5 * s;
    let pill_h = 13.0 * s;
    let pill_y = 29.0 * s;
    let font_px = 10.0 * s;

    for item in &items {
        let slot_w = item.width_units * s;
        let cx = cur_x + slot_w * 0.5;
        let fg = if !item.connected {
            if dark_theme {
                c_rgba(0x74, 0x7A, 0x86, 220)
            } else {
                c_rgba(0x84, 0x8B, 0x96, 220)
            }
        } else if dark_theme {
            c_rgba(0xF0, 0xF3, 0xF8, 255)
        } else {
            c_rgba(0x1C, 0x21, 0x2B, 255)
        };

        match item.glyph {
            DeviceGlyph::Keyboard => draw_keyboard_icon(&mut pm, cx, icon_cy, 0.78 * s, fg, bg_cut, stroke_c),
            DeviceGlyph::Mouse => {
                // Mouse slightly left to make room for bare profile icon overlapping bottom-right!
                let mcx = cx - 3.6 * s;
                draw_mouse_icon(&mut pm, mcx, icon_cy, 0.78 * s, fg, bg_cut, stroke_c);
                if let Some(prof) = item.profile {
                    draw_profile_overlay(&mut pm, mcx + 8.6 * s, icon_cy + 3.2 * s, 0.74 * s, prof, halo);
                }
            }
            DeviceGlyph::Headphones => draw_headphones_icon(&mut pm, cx, icon_cy, 0.78 * s, fg, stroke_c),
            DeviceGlyph::Earbuds => draw_earbuds_icon(&mut pm, cx, icon_cy, 0.78 * s, fg, stroke_c),
            DeviceGlyph::Gamepad => draw_gamepad_icon(&mut pm, cx, icon_cy, 0.78 * s, fg, bg_cut, stroke_c),
            DeviceGlyph::GenericBt => draw_generic_bt_icon(&mut pm, cx, icon_cy, 0.78 * s, fg, stroke_c),
        }

        if item.charging.is_powered() && item.connected {
            draw_charging_bolt(&mut pm, cur_x + 5.2 * s, 9.5 * s, 0.72 * s);
        }

        // Rounded battery / charging pill underneath (no misleading % while charging!).
        let pill_w = slot_w - 4.0 * s;
        let pill_x = cur_x + 2.0 * s;
        if let Some(pill) = build_round_rect(pill_x, pill_y, pill_w, pill_h, 4.4 * s) {
            let fill = if item.charging.is_powered() && item.connected {
                pill_bg_charge
            } else {
                pill_bg
            };
            let border = if item.charging.is_powered() && item.connected {
                pill_border_charge
            } else {
                pill_border
            };
            pm.fill_path(&pill, &paint_solid(fill), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0 * s, ..Stroke::default() };
            pm.stroke_path(&pill, &paint_solid(border), &st, Transform::identity(), None);
        }

        let label = match item.charging {
            ChargingState::Charging if item.connected => "CHG".to_string(),
            ChargingState::Full if item.connected => "FULL".to_string(),
            _ => match item.battery {
                Some(p) => format!("{p}%"),
                None => "--".to_string(),
            },
        };
        let txt_rgb = pct_text_color(item.battery, item.charging, item.connected, dark_theme);
        let text_px = if item.charging.is_powered() && item.connected {
            8.8 * s
        } else {
            font_px
        };
        draw_text_centered(&mut pm, cx, pill_y + pill_h * 0.5 - 0.3 * s, &label, text_px, txt_rgb);

        slots.push(SlotHitbox {
            x0: cur_x.floor() as i32,
            x1: (cur_x + slot_w).ceil() as i32,
            tooltip: item.tooltip.clone(),
        });
        cur_x += slot_w + gap;
    }

    RenderedStrip { pixmap: pm, slots }
}

/// Renders a crisp multi-resolution app icon tile (used to generate assets/key_bat.ico).
pub fn render_app_icon(size: u32) -> Pixmap {
    let mut pm = Pixmap::new(size, size).expect("app icon pixmap");
    let s = size as f32 / 64.0;
    // Deep slate rounded square tile with subtle indigo-purple border glow.
    if let Some(bg) = build_round_rect(2.0 * s, 2.0 * s, 60.0 * s, 60.0 * s, 14.0 * s) {
        pm.fill_path(&bg, &paint_solid(c_rgba(0x16, 0x1A, 0x24, 255)), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 2.2 * s, ..Stroke::default() };
        pm.stroke_path(&bg, &paint_solid(c_rgba(0x98, 0x4D, 0xFF, 210)), &st, Transform::identity(), None);
    }
    // Crisp battery shell outline
    if let Some(body) = build_round_rect(12.0 * s, 21.0 * s, 36.0 * s, 22.0 * s, 4.5 * s) {
        let st = Stroke { width: 3.0 * s, ..Stroke::default() };
        pm.stroke_path(&body, &paint_solid(c_rgba(0xE8, 0xEC, 0xF5, 255)), &st, Transform::identity(), None);
    }
    // Positive battery cap
    if let Some(cap) = build_round_rect(49.5 * s, 27.0 * s, 4.0 * s, 10.0 * s, 1.5 * s) {
        pm.fill_path(&cap, &paint_solid(c_rgba(0xE8, 0xEC, 0xF5, 255)), FillRule::Winding, Transform::identity(), None);
    }
    // Gradient-style dual charge bars (K8 blue + G6 purple)
    if let Some(bar1) = build_round_rect(16.5 * s, 25.5 * s, 12.5 * s, 13.0 * s, 2.2 * s) {
        pm.fill_path(&bar1, &paint_solid(c_rgba(0x4D, 0xA6, 0xFF, 255)), FillRule::Winding, Transform::identity(), None);
    }
    if let Some(bar2) = build_round_rect(31.0 * s, 25.5 * s, 12.5 * s, 13.0 * s, 2.2 * s) {
        pm.fill_path(&bar2, &paint_solid(c_rgba(0x98, 0x4D, 0xFF, 255)), FillRule::Winding, Transform::identity(), None);
    }
    // Mint lightning bolt across center
    draw_charging_bolt(&mut pm, 30.0 * s, 32.0 * s, 1.9 * s);
    pm
}

/// Writes a multi-size PNG-in-ICO file (16, 24, 32, 48, 64, 256 px).
pub fn save_app_ico(out_path: &str) {
    let sizes = [16u32, 24, 32, 48, 64, 256];
    let mut pngs: Vec<(u32, Vec<u8>)> = Vec::with_capacity(sizes.len());
    for &sz in &sizes {
        let pm = render_app_icon(sz);
        if let Ok(bytes) = pm.encode_png() {
            pngs.push((sz, bytes));
        }
    }
    let mut ico = Vec::new();
    // ICONDIR header (6 bytes)
    ico.extend_from_slice(&0u16.to_le_bytes()); // reserved
    ico.extend_from_slice(&1u16.to_le_bytes()); // type = icon
    ico.extend_from_slice(&(pngs.len() as u16).to_le_bytes());

    let mut offset = 6 + 16 * pngs.len() as u32;
    for (sz, bytes) in &pngs {
        let dim_b = if *sz >= 256 { 0u8 } else { *sz as u8 };
        ico.push(dim_b);
        ico.push(dim_b);
        ico.push(0); // color count
        ico.push(0); // reserved
        ico.extend_from_slice(&1u16.to_le_bytes()); // planes
        ico.extend_from_slice(&32u16.to_le_bytes()); // bpp
        ico.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
        ico.extend_from_slice(&offset.to_le_bytes());
        offset += bytes.len() as u32;
    }
    for (_, bytes) in pngs {
        ico.extend_from_slice(&bytes);
    }
    let _ = std::fs::write(out_path, ico);
}
