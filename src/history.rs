use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use tiny_skia::{
    Color, FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, Stroke, Transform,
};

use crate::model::{ChargingState, Snapshot, Transport};
use crate::render::{draw_text_at, measure_text_width, push_round_rect};

#[derive(Clone, Debug)]
pub struct HistoryEntry {
    pub ts: u64,
    pub device: String,
    pub transport: String,
    pub pct: u8,
    pub charging: u8,
    pub mv: Option<u16>,
    pub profile: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct LastSample {
    ts: u64,
    pct: u8,
    charging: u8,
    transport: &'static str,
    profile: String,
}

pub fn history_csv_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("KeyBatMonitor").join("history.csv"))
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const MIN_SAMPLE_INTERVAL_SECS: u64 = 300; // 5 minutes for minor ±1% jitter
const FLUSH_INTERVAL_SECS: u64 = 600;      // Batch disk flushes to at most every 10 minutes
const MAX_HISTORY_ROWS: usize = 2000;
const MAX_HISTORY_AGE_SECS: u64 = 30 * 86_400;

fn median3(buf: &[u8]) -> u8 {
    match buf.len() {
        0 => 0,
        1 => buf[0],
        2 => ((buf[0] as u16 + buf[1] as u16) / 2) as u8,
        _ => {
            let mut tmp = [buf[buf.len() - 3], buf[buf.len() - 2], buf[buf.len() - 1]];
            tmp.sort_unstable();
            tmp[1]
        }
    }
}

#[derive(Default)]
pub struct HistoryLogger {
    last_written: HashMap<String, LastSample>,
    last_unplugged_pct: HashMap<String, u8>,
    kb_pct_window: Vec<u8>,
    pending_rows: Vec<String>,
    last_flush_ts: u64,
}

impl HistoryLogger {
    pub fn record_snapshot(&mut self, snap: &Snapshot) {
        let ts = now_unix();
        if ts == 0 {
            return;
        }

        if snap.keyboard.connected && !snap.keyboard.unpatched_hid {
            if let Some(raw_pct) = snap.keyboard.battery {
                let ch = match snap.keyboard.charging {
                    ChargingState::NotCharging => {
                        self.kb_pct_window.push(raw_pct);
                        if self.kb_pct_window.len() > 3 {
                            self.kb_pct_window.remove(0);
                        }
                        let smoothed = median3(&self.kb_pct_window);
                        self.last_unplugged_pct.insert("K8 Max".into(), smoothed);
                        0
                    }
                    ChargingState::Charging => 1,
                    ChargingState::Full => 2,
                };
                // Avoid fake voltage-inflation 100% spikes while USB charging; smooth ±5% RGB sag.
                let pct = if ch == 1 {
                    *self.last_unplugged_pct.get("K8 Max").unwrap_or(&raw_pct)
                } else if ch == 0 {
                    *self.last_unplugged_pct.get("K8 Max").unwrap_or(&raw_pct)
                } else {
                    raw_pct
                };
                let tr = snap.keyboard.transport.label();
                if self.should_record(ts, "K8 Max", pct, ch, tr, "") {
                    let mv = snap
                        .keyboard
                        .voltage_mv
                        .map(|v| v.to_string())
                        .unwrap_or_default();
                    self.pending_rows
                        .push(format!("{ts},K8 Max,{tr},{pct},{ch},{mv},"));
                }
            }
        }

        if snap.mouse.connected {
            if let Some(raw_pct) = snap.mouse.battery {
                let ch = match snap.mouse.charging {
                    ChargingState::NotCharging => {
                        self.last_unplugged_pct.insert("G6 HE".into(), raw_pct);
                        0
                    }
                    ChargingState::Charging => 1,
                    ChargingState::Full => 2,
                };
                let pct = if ch == 1 {
                    *self.last_unplugged_pct.get("G6 HE").unwrap_or(&raw_pct)
                } else {
                    raw_pct
                };
                let tr = snap.mouse.transport.label();
                let prof = snap.mouse.profile.map(|p| p.name()).unwrap_or_default();
                if self.should_record(ts, "G6 HE", pct, ch, tr, &prof) {
                    self.pending_rows
                        .push(format!("{ts},G6 HE,{tr},{pct},{ch},,{prof}"));
                }
            }
        }

        for bt in &snap.bt_others {
            if let Some(pct) = bt.battery {
                let dev_name = bt.name.replace(',', " ");
                if self.should_record(ts, &dev_name, pct, 0, Transport::Bluetooth.label(), "") {
                    self.pending_rows
                        .push(format!("{ts},{dev_name},Bluetooth,{pct},0,,"));
                }
            }
        }

        // Write immediately on the very first sample; afterwards batch disk writes every 5 min!
        if !self.pending_rows.is_empty()
            && (self.last_flush_ts == 0 || ts.saturating_sub(self.last_flush_ts) >= FLUSH_INTERVAL_SECS)
        {
            self.flush();
        }
    }

    pub fn flush(&mut self) {
        if self.pending_rows.is_empty() {
            return;
        }
        let Some(path) = history_csv_path() else {
            self.pending_rows.clear();
            return;
        };
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let need_header = !path.exists();
        if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
            if need_header {
                let _ = writeln!(file, "unix_ts,device,transport,pct,charging,mv,profile");
            }
            for line in self.pending_rows.drain(..) {
                let _ = writeln!(file, "{line}");
            }
            self.last_flush_ts = now_unix();
        }
        // Keep history.csv permanently tiny (<100 KB): prune rows older than 30d or >2000 rows.
        if let Ok(meta) = fs::metadata(&path) {
            if meta.len() > 64 * 1024 {
                if let Ok(text) = fs::read_to_string(&path) {
                    let cutoff = now_unix().saturating_sub(MAX_HISTORY_AGE_SECS);
                    let mut kept: Vec<&str> = text
                        .lines()
                        .filter(|l| {
                            !l.is_empty()
                                && !l.starts_with("unix_ts")
                                && l.split(',')
                                    .next()
                                    .and_then(|s| s.parse::<u64>().ok())
                                    .map(|t| t >= cutoff)
                                    .unwrap_or(false)
                        })
                        .collect();
                    if kept.len() > MAX_HISTORY_ROWS {
                        kept = kept[kept.len() - MAX_HISTORY_ROWS..].to_vec();
                    }
                    let mut out = String::from("unix_ts,device,transport,pct,charging,mv,profile\n");
                    for r in kept {
                        out.push_str(r);
                        out.push('\n');
                    }
                    let _ = fs::write(&path, out);
                }
            }
        }
    }

    fn should_record(
        &mut self,
        ts: u64,
        device: &str,
        pct: u8,
        charging: u8,
        transport: &'static str,
        profile: &str,
    ) -> bool {
        let should = match self.last_written.get(device) {
            None => true,
            Some(prev) => {
                let dt = ts.saturating_sub(prev.ts);
                let dp = prev.pct.abs_diff(pct);
                if prev.charging != charging {
                    true
                } else if prev.profile != profile && dt >= 15 {
                    // Debounce rapid puck flips; still capture real profile sessions.
                    true
                } else if dp >= 2 && dt >= 60 {
                    true
                } else if prev.transport != transport && dt >= 60 {
                    true
                } else {
                    dp >= 1 && dt >= MIN_SAMPLE_INTERVAL_SECS
                }
            }
        };
        if should {
            self.last_written.insert(
                device.to_string(),
                LastSample {
                    ts,
                    pct,
                    charging,
                    transport,
                    profile: profile.to_string(),
                },
            );
        }
        should
    }
}

impl Drop for HistoryLogger {
    fn drop(&mut self) {
        self.flush();
    }
}

pub fn load_history(range_secs: u64) -> Vec<HistoryEntry> {
    let Some(path) = history_csv_path() else {
        return Vec::new();
    };
    let Ok(text) = fs::read_to_string(path) else {
        return Vec::new();
    };
    let cutoff = now_unix().saturating_sub(range_secs);
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with("unix_ts") {
            continue;
        }
        let parts: Vec<&str> = line.split(',').collect();
        if parts.len() < 5 {
            continue;
        }
        let Ok(ts) = parts[0].parse::<u64>() else {
            continue;
        };
        if ts < cutoff {
            continue;
        }
        let Ok(pct) = parts[3].parse::<u8>() else {
            continue;
        };
        let charging = parts[4].parse::<u8>().unwrap_or(0);
        let mv = parts.get(5).and_then(|s| s.parse::<u16>().ok());
        let profile = parts.get(6).copied().unwrap_or("").to_string();
        out.push(HistoryEntry {
            ts,
            device: parts[1].to_string(),
            transport: parts[2].to_string(),
            pct: pct.min(100),
            charging,
            mv,
            profile,
        });
    }
    out
}

pub fn clear_history() {
    if let Some(path) = history_csv_path() {
        let _ = fs::remove_file(path);
    }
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

fn rr_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    push_round_rect(&mut pb, x, y, w, h, r);
    pb.finish()
}

fn draw_dot(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, col: Color) {
    if let Some(p) = rr_path(cx - r, cy - r, r * 2.0, r * 2.0, r) {
        pm.fill_path(&p, &paint_solid(col), FillRule::Winding, Transform::identity(), None);
    }
}

fn profile_color(profile: &str) -> Color {
    let p = profile.to_ascii_lowercase();
    if p.contains("ddm") {
        c_rgba(0x98, 0x4D, 0xFF, 255) // #984DFF
    } else if p.contains("tac") {
        c_rgba(0xFF, 0xD1, 0x2E, 255) // #FFD12E
    } else if p.contains("hero") {
        c_rgba(0xF5, 0x42, 0x42, 255) // #F54242
    } else if p.contains("melee") || p.contains("souls") {
        c_rgba(0x0D, 0x99, 0xFF, 255) // #0D99FF
    } else {
        c_rgba(0xC8, 0xCF, 0xDC, 255)
    }
}

fn estimate_drain(entries: &[HistoryEntry]) -> Option<String> {
    if entries.len() < 2 {
        return None;
    }
    let end = entries.last()?;
    if end.charging != 0 {
        return Some("Charging".to_string());
    }
    let start = entries.iter().rev().skip(1).find(|e| e.charging == 0 && e.pct >= end.pct)?;
    let dt_h = (end.ts.saturating_sub(start.ts)) as f32 / 3600.0;
    let dp = start.pct.saturating_sub(end.pct) as f32;
    if dt_h < 0.2 || dp < 1.0 {
        return None;
    }
    let rate = dp / dt_h;
    if rate > 0.05 && rate < 40.0 {
        let hours_left = end.pct as f32 / rate;
        Some(format!("~{rate:.1}%/h · ~{hours_left:.0}h left"))
    } else {
        None
    }
}

fn device_accent(name: &str) -> Color {
    if name.contains("K8") {
        c_rgba(0x4D, 0xA6, 0xFF, 255)
    } else if name.contains("G6") {
        c_rgba(0x98, 0x4D, 0xFF, 255)
    } else if name.to_ascii_lowercase().contains("buds") {
        c_rgba(0xFF, 0xC8, 0x3D, 255)
    } else {
        c_rgba(0x4D, 0xE0, 0xB0, 255)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HistoryAction {
    Range24h,
    Range7d,
    OpenCsv,
    ClearHistory,
}

#[derive(Clone, Debug)]
pub struct HistoryButton {
    pub action: HistoryAction,
    pub label: &'static str,
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

pub fn history_buttons(width: u32, height: u32) -> Vec<HistoryButton> {
    let by = height as f32 - 42.0;
    let bh = 28.0;
    vec![
        HistoryButton { action: HistoryAction::Range24h, label: "24 Hours", x: 20.0, y: by, w: 86.0, h: bh },
        HistoryButton { action: HistoryAction::Range7d, label: "7 Days", x: 114.0, y: by, w: 76.0, h: bh },
        HistoryButton { action: HistoryAction::OpenCsv, label: "Open CSV", x: width as f32 - 210.0, y: by, w: 88.0, h: bh },
        HistoryButton { action: HistoryAction::ClearHistory, label: "Clear", x: width as f32 - 112.0, y: by, w: 92.0, h: bh },
    ]
}

pub fn render_history_with_entries(
    width: u32,
    height: u32,
    range_secs: u64,
    dark: bool,
    hovered: Option<HistoryAction>,
    entries: Vec<HistoryEntry>,
    now: u64,
) -> Pixmap {
    let mut pm = Pixmap::new(width.max(360), height.max(260)).expect("history pixmap");
    let bg = if dark {
        c_rgba(0x13, 0x16, 0x1C, 255)
    } else {
        c_rgba(0xF3, 0xF5, 0xF9, 255)
    };
    let card_bg = if dark {
        c_rgba(0x1C, 0x20, 0x29, 255)
    } else {
        c_rgba(0xFF, 0xFF, 0xFF, 255)
    };
    let border = if dark {
        c_rgba(0x30, 0x37, 0x46, 255)
    } else {
        c_rgba(0xD2, 0xD8, 0xE3, 255)
    };
    let grid_col = if dark {
        c_rgba(0x2D, 0x34, 0x42, 185)
    } else {
        c_rgba(0xE0, 0xE5, 0xEE, 220)
    };
    let text_main = if dark {
        (0xF2, 0xF4, 0xF8)
    } else {
        (0x18, 0x1C, 0x24)
    };
    let text_dim = if dark {
        (0x95, 0x9E, 0xB0)
    } else {
        (0x5C, 0x65, 0x76)
    };

    pm.fill(bg);
    let w = width as f32;
    let pad = 20.0;

    // Header bar
    draw_text_at(&mut pm, pad, 14.0, "Battery History", 19.0, text_main);
    let badge_text = if range_secs <= 86_400 { "Last 24h" } else { "Last 7d" };
    if let Some(badge) = rr_path(pad + 148.0, 16.0, 68.0, 22.0, 11.0) {
        let bf = if dark { c_rgba(0x28, 0x30, 0x3F, 255) } else { c_rgba(0xE4, 0xE9, 0xF2, 255) };
        pm.fill_path(&badge, &paint_solid(bf), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 1.0, ..Stroke::default() };
        pm.stroke_path(&badge, &paint_solid(border), &st, Transform::identity(), None);
    }
    draw_text_at(&mut pm, pad + 160.0, 19.0, badge_text, 11.5, text_dim);

    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<HistoryEntry>> = HashMap::new();
    for e in entries {
        if !grouped.contains_key(&e.device) {
            order.push(e.device.clone());
        }
        grouped.entry(e.device.clone()).or_default().push(e);
    }
    order.sort_by_key(|n| {
        if n.contains("K8") {
            (0, n.clone())
        } else if n.contains("G6") {
            (1, n.clone())
        } else {
            (2, n.clone())
        }
    });

    if order.is_empty() {
        let card_y = 54.0;
        let card_h = (height as f32 - card_y - 62.0).max(120.0);
        if let Some(p) = rr_path(pad, card_y, w - pad * 2.0, card_h, 12.0) {
            pm.fill_path(&p, &paint_solid(card_bg), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0, ..Stroke::default() };
            pm.stroke_path(&p, &paint_solid(border), &st, Transform::identity(), None);
        }
        draw_text_at(
            &mut pm,
            pad + 22.0,
            card_y + card_h * 0.44,
            "No history samples yet — KeyBat logs whenever %, transport, or profile changes.",
            12.5,
            text_dim,
        );
        return pm;
    }

    let t_min = now.saturating_sub(range_secs);
    let avail_h = (height as f32 - 56.0 - 54.0).max(140.0);
    let count = order.len().min(4);
    let gap = 12.0;
    let card_h = ((avail_h - gap * (count as f32 - 1.0)) / count as f32).clamp(90.0, 146.0);
    let mut y = 50.0;

    for name in order.iter().take(count) {
        let list = &grouped[name];
        let last = list.last().unwrap();
        let is_g6 = name.contains("G6");
        let base_accent = if is_g6 && !last.profile.is_empty() {
            profile_color(&last.profile)
        } else {
            device_accent(name)
        };

        if let Some(p) = rr_path(pad, y, w - pad * 2.0, card_h, 12.0) {
            pm.fill_path(&p, &paint_solid(card_bg), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0, ..Stroke::default() };
            pm.stroke_path(&p, &paint_solid(border), &st, Transform::identity(), None);
        }

        // Card header: colored status dot + title + live values
        draw_dot(&mut pm, pad + 16.0, y + 18.0, 4.0, base_accent);
        let title = if last.charging == 1 {
            if is_g6 && !last.profile.is_empty() {
                format!("{name}   Charging  ·  {}  ·  {}", last.transport, last.profile)
            } else {
                format!("{name}   Charging  ·  {}", last.transport)
            }
        } else if last.charging == 2 {
            format!("{name}   Full  ·  {}", last.transport)
        } else if let Some(mv) = last.mv {
            format!("{name}   {}%  ·  {}  ·  {mv} mV", last.pct, last.transport)
        } else if is_g6 && !last.profile.is_empty() {
            format!("{name}   {}%  ·  {}  ·  {}", last.pct, last.transport, last.profile)
        } else {
            format!("{name}   {}%  ·  {}", last.pct, last.transport)
        };
        draw_text_at(&mut pm, pad + 28.0, y + 9.5, &title, 13.0, text_main);

        if let Some(est) = estimate_drain(list) {
            draw_text_at(&mut pm, w - pad - 134.0, y + 10.5, &est, 11.2, text_dim);
        } else if is_g6 {
            // Compact inline legend showing all 4 profile colors right on the G6 HE card!
            let legend = [
                ("DDM", c_rgba(0x98, 0x4D, 0xFF, 255), 210.0),
                ("Tac", c_rgba(0xFF, 0xD1, 0x2E, 255), 160.0),
                ("Hero", c_rgba(0xF5, 0x42, 0x42, 255), 114.0),
                ("Melee", c_rgba(0x0D, 0x99, 0xFF, 255), 62.0),
            ];
            for (lbl, col, right_off) in legend {
                let lx = w - pad - right_off;
                draw_dot(&mut pm, lx, y + 17.5, 3.2, col);
                draw_text_at(&mut pm, lx + 7.0, y + 11.0, lbl, 10.5, text_dim);
            }
        }

        // If G6 HE ALSO has drain estimate, put the compact profile legend along the top-middle? Keep tidy!
        if is_g6 && estimate_drain(list).is_some() {
            let legend = [
                ("DDM", c_rgba(0x98, 0x4D, 0xFF, 255), 220.0),
                ("Tac", c_rgba(0xFF, 0xD1, 0x2E, 255), 178.0),
                ("Hero", c_rgba(0xF5, 0x42, 0x42, 255), 138.0),
                ("Melee", c_rgba(0x0D, 0x99, 0xFF, 255), 92.0),
            ];
            for (lbl, col, right_off) in legend {
                let lx = w - pad - right_off - 115.0;
                if lx > pad + 210.0 {
                    draw_dot(&mut pm, lx, y + 17.5, 2.8, col);
                    draw_text_at(&mut pm, lx + 6.0, y + 11.0, lbl, 10.0, text_dim);
                }
            }
        }

        // Chart plot box with bottom room for X-axis labels.
        let gx = pad + 40.0;
        let gy = y + 32.0;
        let gw = (w - pad * 2.0 - 54.0).max(80.0);
        let gh = (card_h - 56.0).max(32.0);

        // Horizontal gridlines: 100%, 50%, 0%
        for (pct_lvl, lbl) in [(100.0, "100"), (50.0, "50"), (0.0, "0")] {
            let ly = gy + gh * (1.0 - pct_lvl / 100.0);
            let mut pb = PathBuilder::new();
            pb.move_to(gx, ly);
            pb.line_to(gx + gw, ly);
            if let Some(line) = pb.finish() {
                let st = Stroke { width: 1.0, ..Stroke::default() };
                pm.stroke_path(&line, &paint_solid(grid_col), &st, Transform::identity(), None);
            }
            draw_text_at(&mut pm, pad + 11.0, ly - 6.0, lbl, 10.0, text_dim);
        }

        // X-axis labels
        let (t_left, t_mid) = if range_secs <= 86_400 {
            ("-24h", "-12h")
        } else {
            ("-7d", "-3.5d")
        };
        let axis_y = gy + gh + 5.0;
        draw_text_at(&mut pm, gx, axis_y, t_left, 10.0, text_dim);
        draw_text_at(&mut pm, gx + gw * 0.5 - 12.0, axis_y, t_mid, 10.0, text_dim);
        draw_text_at(&mut pm, gx + gw - 22.0, axis_y, "Now", 10.0, text_dim);

        // Plot points
        let span = (range_secs as f32).max(1.0);
        let pts: Vec<(f32, f32, u8, Color)> = list
            .iter()
            .map(|e| {
                let tx = ((e.ts.saturating_sub(t_min)) as f32 / span).clamp(0.0, 1.0);
                let px = gx + tx * gw;
                let py = gy + gh * (1.0 - e.pct as f32 / 100.0);
                let col = if e.charging != 0 {
                    c_rgba(0x3D, 0xE6, 0x9A, 255)
                } else if is_g6 && !e.profile.is_empty() {
                    profile_color(&e.profile)
                } else {
                    device_accent(name)
                };
                (px, py, e.charging, col)
            })
            .collect();

        if pts.len() >= 2 {
            // Soft area fill per segment so G6 HE shows subtle profile-colored bands underneath the line!
            for win in pts.windows(2) {
                let (x0, y0, _, col0) = win[0];
                let (x1, y1, _, _) = win[1];
                let mut area = PathBuilder::new();
                area.move_to(x0, gy + gh);
                area.line_to(x0, y0);
                area.line_to(x1, y1);
                area.line_to(x1, gy + gh);
                area.close();
                if let Some(ap) = area.finish() {
                    let mut fc = col0;
                    fc.set_alpha(0.16);
                    pm.fill_path(&ap, &paint_solid(fc), FillRule::Winding, Transform::identity(), None);
                }
            }

            // Crisp line segments colored by active profile (or mint when charging).
            for win in pts.windows(2) {
                let (x0, y0, ch0, col0) = win[0];
                let (x1, y1, _ch1, _) = win[1];
                let mut pb = PathBuilder::new();
                pb.move_to(x0, y0);
                pb.line_to(x1, y1);
                if let Some(seg) = pb.finish() {
                    let seg_col = if ch0 != 0 {
                        c_rgba(0x3D, 0xE6, 0x9A, 255)
                    } else {
                        col0
                    };
                    let st = Stroke {
                        width: 2.4,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Stroke::default()
                    };
                    pm.stroke_path(&seg, &paint_solid(seg_col), &st, Transform::identity(), None);
                }
            }

            // Small transition dots where profile/charging switches on G6 HE.
            if is_g6 {
                for &(px, py, _, col) in &pts {
                    draw_dot(&mut pm, px, py, 2.5, col);
                }
            }
        }

        if let Some(&(lx, ly, _, lcol)) = pts.last() {
            draw_dot(&mut pm, lx, ly, 4.2, card_bg);
            draw_dot(&mut pm, lx, ly, 3.2, lcol);
        }

        y += card_h + gap;
    }

    // Sleek custom anti-aliased pill buttons along bottom bar (replaces classic grey Win32 BUTTONs).
    for b in history_buttons(width, height) {
        let is_active = (b.action == HistoryAction::Range24h && range_secs <= 86_400)
            || (b.action == HistoryAction::Range7d && range_secs > 86_400);
        let is_hover = hovered == Some(b.action);
        let is_danger = b.action == HistoryAction::ClearHistory;

        let (fill, stroke, txt_col) = if is_active {
            let f = if is_hover {
                c_rgba(0x4F, 0x92, 0xFF, 255)
            } else {
                c_rgba(0x3B, 0x82, 0xF6, 255)
            };
            (f, c_rgba(0x60, 0xA5, 0xFA, 255), (0xFF, 0xFF, 0xFF))
        } else if is_danger && is_hover {
            (c_rgba(0x4B, 0x1D, 0x24, 255), c_rgba(0xF5, 0x42, 0x42, 220), (0xFF, 0x8A, 0x8A))
        } else if is_hover {
            if dark {
                (c_rgba(0x2D, 0x35, 0x45, 255), c_rgba(0x52, 0x5E, 0x76, 255), (0xF5, 0xF7, 0xFA))
            } else {
                (c_rgba(0xE2, 0xE8, 0xF0, 255), c_rgba(0xB0, 0xBB, 0xCC, 255), (0x18, 0x1C, 0x24))
            }
        } else if dark {
            (c_rgba(0x21, 0x26, 0x32, 255), c_rgba(0x38, 0x41, 0x52, 255), (0xD6, 0xDC, 0xE6))
        } else {
            (c_rgba(0xFF, 0xFF, 0xFF, 255), c_rgba(0xCC, 0xD3, 0xE0, 255), (0x24, 0x2A, 0x36))
        };

        if let Some(p) = rr_path(b.x, b.y, b.w, b.h, 8.0) {
            pm.fill_path(&p, &paint_solid(fill), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.0, ..Stroke::default() };
            pm.stroke_path(&p, &paint_solid(stroke), &st, Transform::identity(), None);
        }
        let tw = measure_text_width(b.label, 11.8);
        let tx = b.x + (b.w - tw) * 0.5;
        let ty = b.y + 6.5;
        draw_text_at(&mut pm, tx, ty, b.label, 11.8, txt_col);
    }

    pm
}

pub fn render_history_window(
    width: u32,
    height: u32,
    range_secs: u64,
    dark: bool,
    hovered: Option<HistoryAction>,
) -> Pixmap {
    let entries = load_history(range_secs);
    render_history_with_entries(width, height, range_secs, dark, hovered, entries, now_unix())
}
