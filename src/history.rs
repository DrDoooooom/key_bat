use std::collections::{HashMap, HashSet};
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

#[repr(C)]
#[derive(Clone, Copy)]
struct FileTime {
    low: u32,
    high: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct SystemTimeW {
    year: u16,
    month: u16,
    day_of_week: u16,
    day: u16,
    hour: u16,
    minute: u16,
    second: u16,
    milliseconds: u16,
}

extern "system" {
    fn GetTickCount64() -> u64;
    fn FileTimeToLocalFileTime(ft: *const FileTime, local_ft: *mut FileTime) -> i32;
    fn FileTimeToSystemTime(ft: *const FileTime, st: *mut SystemTimeW) -> i32;
}

fn format_local_clock(unix_ts: u64) -> Option<String> {
    let ticks = unix_ts
        .checked_mul(10_000_000)?
        .checked_add(116_444_736_000_000_000)?;
    let ft = FileTime {
        low: ticks as u32,
        high: (ticks >> 32) as u32,
    };
    let mut local = FileTime { low: 0, high: 0 };
    let mut st = SystemTimeW::default();
    if unsafe { FileTimeToLocalFileTime(&ft, &mut local) } == 0 {
        return None;
    }
    if unsafe { FileTimeToSystemTime(&local, &mut st) } == 0 {
        return None;
    }
    let mon = match st.month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => return None,
    };
    let (h12, ampm) = match st.hour {
        0 => (12, "AM"),
        1..=11 => (st.hour, "AM"),
        12 => (12, "PM"),
        _ => (st.hour - 12, "PM"),
    };
    Some(format!("{mon} {}, {h12:02}:{:02} {ampm}", st.day, st.minute))
}

static HAS_BACKUP: AtomicBool = AtomicBool::new(false);
const BACKUP_BOOT_PREFIX: &str = "# boot_epoch=";
const CSV_HEADER: &str = "unix_ts,device,transport,pct,charging,mv,profile";
const HEARTBEAT_INTERVAL_SECS: u64 = 30 * 60;
const GAP_BREAK_SECS: u64 = 90 * 60;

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

pub fn history_backup_path() -> Option<PathBuf> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    Some(PathBuf::from(base).join("KeyBatMonitor").join("history.backup.csv"))
}

fn current_boot_epoch() -> u64 {
    let uptime_secs = unsafe { GetTickCount64() / 1000 };
    now_unix().saturating_sub(uptime_secs)
}

fn is_same_boot_session(saved_boot: u64, current_boot: u64) -> bool {
    saved_boot.abs_diff(current_boot) <= 10
}

fn parse_backup_boot_epoch(text: &str) -> Option<u64> {
    let first = text.lines().next()?.trim();
    first.strip_prefix(BACKUP_BOOT_PREFIX)?.trim().parse::<u64>().ok()
}

fn merge_csv_backup(backup_text: &str, current_text: &str) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut rows: Vec<String> = Vec::new();
    for src in [backup_text, current_text] {
        for raw in src.lines() {
            let line = raw.trim();
            if line.is_empty() || line.starts_with("unix_ts") || line.starts_with('#') {
                continue;
            }
            if seen.insert(line.to_string()) {
                rows.push(line.to_string());
            }
        }
    }
    let mut out = String::from(CSV_HEADER);
    out.push('\n');
    for r in rows {
        out.push_str(&r);
        out.push('\n');
    }
    out
}

/// Checks for a disk backup from the current boot session; deletes stale backups from prior boots.
pub fn refresh_backup_state() -> bool {
    let Some(bak) = history_backup_path() else {
        HAS_BACKUP.store(false, Ordering::Relaxed);
        return false;
    };
    let Ok(text) = fs::read_to_string(&bak) else {
        HAS_BACKUP.store(false, Ordering::Relaxed);
        return false;
    };
    let cur_boot = current_boot_epoch();
    let valid = parse_backup_boot_epoch(&text)
        .map(|saved| is_same_boot_session(saved, cur_boot))
        .unwrap_or(false);
    if !valid {
        let _ = fs::remove_file(&bak);
    }
    HAS_BACKUP.store(valid, Ordering::Relaxed);
    valid
}

pub fn has_history_backup() -> bool {
    HAS_BACKUP.load(Ordering::Relaxed)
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
                } else if dt >= HEARTBEAT_INTERVAL_SECS {
                    // Periodic keepalive while PC is awake so real shutdown/sleep gaps stand out clearly.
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

pub fn load_last_full_map() -> HashMap<String, u64> {
    let mut out = HashMap::new();
    for e in load_history(MAX_HISTORY_AGE_SECS) {
        if e.charging == 2 || e.pct >= 100 {
            let entry = out.entry(e.device).or_insert(0);
            if e.ts > *entry {
                *entry = e.ts;
            }
        }
    }
    out
}

pub fn clear_history() {
    let Some(path) = history_csv_path() else {
        return;
    };
    if let (Some(bak), Ok(existing)) = (history_backup_path(), fs::read_to_string(&path)) {
        if existing.lines().any(|l| {
            let t = l.trim();
            !t.is_empty() && !t.starts_with("unix_ts") && !t.starts_with('#')
        }) {
            if let Some(parent) = bak.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let payload = format!("{BACKUP_BOOT_PREFIX}{}\n{existing}", current_boot_epoch());
            if fs::write(&bak, payload).is_ok() {
                HAS_BACKUP.store(true, Ordering::Relaxed);
            }
        }
    }
    let _ = fs::remove_file(path);
}

pub fn restore_history_backup() -> bool {
    let (Some(path), Some(bak)) = (history_csv_path(), history_backup_path()) else {
        return false;
    };
    let Ok(bak_text) = fs::read_to_string(&bak) else {
        HAS_BACKUP.store(false, Ordering::Relaxed);
        return false;
    };
    if !parse_backup_boot_epoch(&bak_text)
        .map(|saved| is_same_boot_session(saved, current_boot_epoch()))
        .unwrap_or(false)
    {
        let _ = fs::remove_file(&bak);
        HAS_BACKUP.store(false, Ordering::Relaxed);
        return false;
    }
    let cur_text = fs::read_to_string(&path).unwrap_or_default();
    let merged = merge_csv_backup(&bak_text, &cur_text);
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if fs::write(&path, merged).is_ok() {
        let _ = fs::remove_file(&bak);
        HAS_BACKUP.store(false, Ordering::Relaxed);
        return true;
    }
    false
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
    if let Some((r, g, b)) = crate::config::profile_color_by_name(profile) {
        return c_rgba(r, g, b, 255);
    }
    c_rgba(0xC8, 0xCF, 0xDC, 255)
}

fn short_legend_label(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("Profile ") {
        if rest.chars().all(|c| c.is_ascii_digit()) {
            return format!("P{rest}");
        }
    }
    let before_slash = trimmed.split('/').next().unwrap_or(trimmed).trim();
    let first = before_slash.split_whitespace().next().unwrap_or(before_slash);
    first.chars().take(10).collect()
}

fn short_transport(tr: &str) -> &'static str {
    let t = tr.to_ascii_lowercase();
    if t.contains("2.4") {
        "2.4G"
    } else if t.contains("blue") || t == "bt" {
        "BT"
    } else if t.contains("usb") {
        "USB"
    } else {
        "?"
    }
}

fn transport_color(tr: &str, base: Color) -> Color {
    match short_transport(tr) {
        "BT" => c_rgba(0x38, 0xBD, 0xF8, 255),   // crisp sky-cyan for Bluetooth
        "2.4G" => base,                           // device accent for 2.4 GHz
        "USB" => c_rgba(0x3D, 0xE6, 0x9A, 255),  // mint for USB
        _ => base,
    }
}

fn is_gap_secs(prev_ts: u64, next_ts: u64) -> bool {
    next_ts.saturating_sub(prev_ts) > GAP_BREAK_SECS
}

/// Computes per-transport discharging drain rates (%/h) from contiguous same-transport spans,
/// breaking sessions on offline/shutdown gaps and using net start->end drain to ignore RGB bounce.
fn transport_drain_summary(entries: &[HistoryEntry]) -> Option<String> {
    if entries.len() < 2 {
        return None;
    }
    let last = entries.last()?;
    if last.charging != 0 {
        return Some("Charging".to_string());
    }
    let mut totals: HashMap<&'static str, (f32, f32)> = HashMap::new(); // (dp, dt_h)
    let mut sess: Option<(&'static str, u64, u8, u64, u8)> = None;

    let flush_sess = |s: (&'static str, u64, u8, u64, u8), map: &mut HashMap<&'static str, (f32, f32)>| {
        let (tr, t0, p0, t1, p1) = s;
        let dt_h = t1.saturating_sub(t0) as f32 / 3600.0;
        let dp = p0 as f32 - p1 as f32;
        if dt_h >= 0.25 && dp > 0.0 {
            let e = map.entry(tr).or_insert((0.0, 0.0));
            e.0 += dp;
            e.1 += dt_h;
        }
    };

    for e in entries {
        if e.charging != 0 {
            if let Some(s) = sess.take() {
                flush_sess(s, &mut totals);
            }
            continue;
        }
        let tr = short_transport(&e.transport);
        if tr == "USB" || tr == "?" {
            if let Some(s) = sess.take() {
                flush_sess(s, &mut totals);
            }
            continue;
        }
        match sess {
            Some((cur_tr, t0, p0, t1, _)) if cur_tr == tr && !is_gap_secs(t1, e.ts) => {
                sess = Some((cur_tr, t0, p0, e.ts, e.pct));
            }
            Some(s) => {
                flush_sess(s, &mut totals);
                sess = Some((tr, e.ts, e.pct, e.ts, e.pct));
            }
            None => {
                sess = Some((tr, e.ts, e.pct, e.ts, e.pct));
            }
        }
    }
    if let Some(s) = sess.take() {
        flush_sess(s, &mut totals);
    }

    let mut parts: Vec<String> = Vec::new();
    for tr in ["2.4G", "BT"] {
        if let Some(&(dp, dt_h)) = totals.get(tr) {
            if dt_h >= 0.25 && dp >= 0.5 {
                let rate = dp / dt_h;
                if rate > 0.05 && rate < 40.0 {
                    let hrs = last.pct as f32 / rate;
                    parts.push(format!("{tr}: {rate:.1}%/h (~{hrs:.0}h)"));
                }
            }
        }
    }
    if parts.is_empty() {
        estimate_drain(entries)
    } else {
        Some(parts.join("  ·  "))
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
    let mut start: Option<&HistoryEntry> = None;
    let mut prev_ts = end.ts;
    for e in entries.iter().rev().skip(1) {
        if is_gap_secs(e.ts, prev_ts) || e.charging != 0 {
            break;
        }
        prev_ts = e.ts;
        if e.pct >= end.pct {
            start = Some(e);
        }
    }
    let start = start?;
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
    Range30d,
    OpenCsv,
    ClearHistory,
    UndoClear,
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
    let w = width as f32;
    let clear_or_undo = if has_history_backup() {
        HistoryButton { action: HistoryAction::UndoClear, label: "Undo Clear", x: w - 210.0, y: by, w: 94.0, h: bh }
    } else {
        HistoryButton { action: HistoryAction::ClearHistory, label: "Clear Log", x: w - 210.0, y: by, w: 94.0, h: bh }
    };
    vec![
        HistoryButton { action: HistoryAction::Range24h, label: "24 Hours", x: 20.0, y: by, w: 82.0, h: bh },
        HistoryButton { action: HistoryAction::Range7d, label: "7 Days", x: 108.0, y: by, w: 70.0, h: bh },
        HistoryButton { action: HistoryAction::Range30d, label: "30 Days", x: 184.0, y: by, w: 76.0, h: bh },
        clear_or_undo,
        HistoryButton { action: HistoryAction::OpenCsv, label: "Open CSV", x: w - 108.0, y: by, w: 88.0, h: bh },
    ]
}

fn format_relative_age(ts: u64, now: u64) -> String {
    let diff = now.saturating_sub(ts);
    if diff < 60 {
        "Just now".to_string()
    } else if diff < 3_600 {
        format!("{}m ago", diff / 60)
    } else if diff < 86_400 {
        let h = diff / 3_600;
        let m = (diff % 3_600) / 60;
        if m == 0 {
            format!("{h}h ago")
        } else {
            format!("{h}h {m}m ago")
        }
    } else {
        let d = diff / 86_400;
        let h = (diff % 86_400) / 3_600;
        if h == 0 {
            format!("{d}d ago")
        } else {
            format!("{d}d {h}h ago")
        }
    }
}

/// Identifies the hovered `(device_index, sample_index)` inside the rendered history cards.
pub fn hit_history_sample(
    width: u32,
    height: u32,
    range_secs: u64,
    entries: &[HistoryEntry],
    now: u64,
    cx: f32,
    cy: f32,
) -> Option<(usize, usize)> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<&HistoryEntry>> = HashMap::new();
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
        return None;
    }

    let w = width as f32;
    let pad = 20.0;
    let t_min = now.saturating_sub(range_secs);
    let span = (range_secs as f32).max(1.0);
    let avail_h = (height as f32 - 56.0 - 54.0).max(140.0);
    let count = order.len().min(4);
    let gap = 12.0;
    let card_h = ((avail_h - gap * (count as f32 - 1.0)) / count as f32).clamp(90.0, 146.0);
    let mut y = 50.0;

    for (dev_idx, name) in order.iter().take(count).enumerate() {
        let gx = pad + 40.0;
        let gy = y + 34.0;
        let gw = (w - pad * 2.0 - 54.0).max(80.0);
        let gh = (card_h - 60.0).max(32.0);
        if cx >= gx - 8.0 && cx <= gx + gw + 8.0 && cy >= gy - 6.0 && cy <= gy + gh + 6.0 {
            let list = &grouped[name];
            let mut best: Option<(usize, f32)> = None;
            for (i, e) in list.iter().enumerate() {
                let tx = ((e.ts.saturating_sub(t_min)) as f32 / span).clamp(0.0, 1.0);
                let px = gx + tx * gw;
                let dist = (px - cx).abs();
                if best.map_or(true, |(_, bd)| dist <= bd) {
                    best = Some((i, dist));
                }
            }
            return best.map(|(i, _)| (dev_idx, i));
        }
        y += card_h + gap;
    }
    None
}

pub fn render_history_with_hover(
    width: u32,
    height: u32,
    range_secs: u64,
    dark: bool,
    hovered: Option<HistoryAction>,
    hover_sample: Option<(usize, usize)>,
    entries: Vec<HistoryEntry>,
    last_full_map: &HashMap<String, u64>,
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
    let badge_text = if range_secs <= 86_400 {
        "Last 24h"
    } else if range_secs <= 7 * 86_400 {
        "Last 7d"
    } else {
        "Last 30d"
    };
    let btw = measure_text_width(badge_text, 11.5);
    let bw = btw + 22.0;
    if let Some(badge) = rr_path(pad + 148.0, 16.0, bw, 22.0, 11.0) {
        let bf = if dark { c_rgba(0x28, 0x30, 0x3F, 255) } else { c_rgba(0xE4, 0xE9, 0xF2, 255) };
        pm.fill_path(&badge, &paint_solid(bf), FillRule::Winding, Transform::identity(), None);
        let st = Stroke { width: 1.0, ..Stroke::default() };
        pm.stroke_path(&badge, &paint_solid(border), &st, Transform::identity(), None);
    }
    draw_text_at(&mut pm, pad + 159.0, 19.0, badge_text, 11.5, text_dim);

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
    let mut deferred_tooltip: Option<(f32, f32, f32, f32, f32, f32, Color, String, String)> = None;

    for (dev_idx, name) in order.iter().take(count).enumerate() {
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
        if last.charging == 0 {
            if let Some(&full_ts) = last_full_map.get(name) {
                let title_w = measure_text_width(&title, 13.0);
                let full_lbl = format!("Full {}", format_relative_age(full_ts, now));
                let fx = pad + 28.0 + title_w + 12.0;
                let fw = measure_text_width(&full_lbl, 10.2);
                if fx + fw < w - pad - 220.0 {
                    draw_text_at(&mut pm, fx, y + 12.0, &full_lbl, 10.2, text_dim);
                }
            }
        }

        if is_g6 {
            // Dynamically lay out configured profile legend right-aligned on the G6 HE header.
            let mut right_edge = w - pad - 14.0;
            for (raw_lbl, (r, g, b)) in crate::config::profile_legend().into_iter().rev() {
                let lbl = short_legend_label(&raw_lbl);
                let tw = measure_text_width(&lbl, 10.5);
                let lx = right_edge - tw - 7.0;
                draw_dot(&mut pm, lx, y + 17.5, 3.2, c_rgba(r, g, b, 255));
                draw_text_at(&mut pm, lx + 7.0, y + 11.0, &lbl, 10.5, text_dim);
                right_edge = lx - 12.0;
            }
        } else if let Some(est) = transport_drain_summary(list) {
            let ew = measure_text_width(&est, 11.0);
            draw_text_at(&mut pm, w - pad - 14.0 - ew, y + 11.0, &est, 11.0, text_dim);
        }

        // Chart plot box with bottom room for X-axis labels + drain summary row.
        let gx = pad + 40.0;
        let gy = y + 34.0;
        let gw = (w - pad * 2.0 - 54.0).max(80.0);
        let gh = (card_h - 60.0).max(32.0);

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

        // X-axis labels + per-transport drain summary centered between midpoint and Now for G6 HE.
        let (t_left, t_mid) = if range_secs <= 86_400 {
            ("-24h", "-12h")
        } else if range_secs <= 7 * 86_400 {
            ("-7d", "-3.5d")
        } else {
            ("-30d", "-15d")
        };
        let axis_y = gy + gh + 5.0;
        draw_text_at(&mut pm, gx, axis_y, t_left, 10.0, text_dim);
        draw_text_at(&mut pm, gx + gw * 0.5 - 12.0, axis_y, t_mid, 10.0, text_dim);
        draw_text_at(&mut pm, gx + gw - 22.0, axis_y, "Now", 10.0, text_dim);
        if is_g6 {
            if let Some(est) = transport_drain_summary(list) {
                let ew = measure_text_width(&est, 9.8);
                let ex = gx + gw * 0.75 - ew * 0.5;
                if ex > gx + gw * 0.5 + 24.0 && ex + ew < gx + gw - 28.0 {
                    draw_text_at(&mut pm, ex, axis_y, &est, 9.8, text_dim);
                } else {
                    draw_text_at(&mut pm, gx + 42.0, axis_y, &est, 9.8, text_dim);
                }
            }
        }

        // Plot points (carrying timestamp to break lines/fills/pills across offline/shutdown gaps).
        let span = (range_secs as f32).max(1.0);
        let pts: Vec<(f32, f32, u8, Color, &'static str, u64)> = list
            .iter()
            .map(|e| {
                let tx = ((e.ts.saturating_sub(t_min)) as f32 / span).clamp(0.0, 1.0);
                let px = gx + tx * gw;
                let py = gy + gh * (1.0 - e.pct as f32 / 100.0);
                let tr_tag = if e.charging != 0 { "USB" } else { short_transport(&e.transport) };
                let col = if e.charging != 0 {
                    c_rgba(0x3D, 0xE6, 0x9A, 255)
                } else if is_g6 && !e.profile.is_empty() {
                    profile_color(&e.profile)
                } else {
                    transport_color(&e.transport, device_accent(name))
                };
                (px, py, e.charging, col, tr_tag, e.ts)
            })
            .collect();

        if pts.len() >= 2 {
            // Soft area fill per connected segment (leave shutdown/offline gaps blank).
            for win in pts.windows(2) {
                let (x0, y0, _, col0, _, t0) = win[0];
                let (x1, y1, _, _, _, t1) = win[1];
                if is_gap_secs(t0, t1) {
                    continue;
                }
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

            // Crisp line segments colored by active profile (G6 HE) or transport (K8 Max / others).
            for win in pts.windows(2) {
                let (x0, y0, ch0, col0, _, t0) = win[0];
                let (x1, y1, _ch1, _, _, t1) = win[1];
                if is_gap_secs(t0, t1) {
                    let gap_w = x1 - x0;
                    if gap_w >= 82.0 {
                        let lbl = "Asleep / Off";
                        let tw = measure_text_width(lbl, 9.4);
                        let pw = tw + 14.0;
                        let ph = 16.0;
                        let px = x0 + (gap_w - pw) * 0.5;
                        let py = gy + (gh - ph) * 0.5;
                        if let Some(pill) = rr_path(px, py, pw, ph, 5.0) {
                            let pf = if dark {
                                c_rgba(0x16, 0x1A, 0x23, 210)
                            } else {
                                c_rgba(0xEB, 0xEF, 0xF6, 225)
                            };
                            let pb_c = if dark {
                                c_rgba(0x36, 0x3E, 0x4E, 170)
                            } else {
                                c_rgba(0xC5, 0xCD, 0xDB, 200)
                            };
                            pm.fill_path(&pill, &paint_solid(pf), FillRule::Winding, Transform::identity(), None);
                            let st = Stroke { width: 0.9, ..Stroke::default() };
                            pm.stroke_path(&pill, &paint_solid(pb_c), &st, Transform::identity(), None);
                            draw_text_at(&mut pm, px + 7.0, py + 2.8, lbl, 9.4, text_dim);
                        }
                    }
                    continue;
                }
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

            // Contiguous transport span pills inside plot, broken at offline/shutdown gaps.
            let mut i = 0usize;
            while i < pts.len() - 1 {
                if is_gap_secs(pts[i].5, pts[i + 1].5) {
                    i += 1;
                    continue;
                }
                let tag = pts[i].4;
                let mut j = i + 1;
                while j < pts.len() - 1 && pts[j].4 == tag && !is_gap_secs(pts[j].5, pts[j + 1].5) {
                    j += 1;
                }
                let x_start = pts[i].0;
                let x_end = pts[j].0;
                let span_w = x_end - x_start;
                if span_w >= 34.0 && tag != "?" {
                    let tw = measure_text_width(tag, 9.2);
                    let pw = tw + 10.0;
                    let ph = 13.5;
                    let px = x_start + (span_w - pw) * 0.5;
                    let py = gy + gh - ph - 3.0;
                    if let Some(pill) = rr_path(px, py, pw, ph, 4.0) {
                        let pf = if dark { c_rgba(0x13, 0x17, 0x20, 210) } else { c_rgba(0xFF, 0xFF, 0xFF, 220) };
                        let pb_col = match tag {
                            "BT" => c_rgba(0x38, 0xBD, 0xF8, 190),
                            "USB" => c_rgba(0x3D, 0xE6, 0x9A, 190),
                            _ => border,
                        };
                        pm.fill_path(&pill, &paint_solid(pf), FillRule::Winding, Transform::identity(), None);
                        let st = Stroke { width: 0.9, ..Stroke::default() };
                        pm.stroke_path(&pill, &paint_solid(pb_col), &st, Transform::identity(), None);
                        draw_text_at(&mut pm, px + 5.0, py + 1.8, tag, 9.2, text_dim);
                    }
                }
                i = j;
            }

            if is_g6 {
                for &(px, py, _, col, _, _) in &pts {
                    draw_dot(&mut pm, px, py, 2.5, col);
                }
            } else {
                // Draw subtle endpoint dots around offline gaps so isolated/end samples remain visible.
                for idx in 0..pts.len() {
                    let gap_before = idx == 0 || is_gap_secs(pts[idx - 1].5, pts[idx].5);
                    let gap_after = idx + 1 == pts.len() || is_gap_secs(pts[idx].5, pts[idx + 1].5);
                    if gap_before && gap_after {
                        draw_dot(&mut pm, pts[idx].0, pts[idx].1, 3.0, pts[idx].3);
                    } else if gap_after && idx + 1 < pts.len() {
                        draw_dot(&mut pm, pts[idx].0, pts[idx].1, 2.4, pts[idx].3);
                    }
                }
            }
        }

        if let Some(&(lx, ly, _, lcol, _, _)) = pts.last() {
            draw_dot(&mut pm, lx, ly, 4.2, card_bg);
            draw_dot(&mut pm, lx, ly, 3.2, lcol);
        }

        // Crosshair + highlighted point + deferred tooltip pill when hovering a sample on this card.
        if let Some((h_dev, h_idx)) = hover_sample {
            if h_dev == dev_idx {
                if let (Some(e), Some(&(hx, hy, _, hcol, _, _))) = (list.get(h_idx), pts.get(h_idx)) {
                    let mut pb = PathBuilder::new();
                    pb.move_to(hx, gy);
                    pb.line_to(hx, gy + gh);
                    if let Some(vline) = pb.finish() {
                        let vc = if dark {
                            c_rgba(0xFF, 0xFF, 0xFF, 72)
                        } else {
                            c_rgba(0x18, 0x1C, 0x24, 58)
                        };
                        let st = Stroke { width: 1.0, ..Stroke::default() };
                        pm.stroke_path(&vline, &paint_solid(vc), &st, Transform::identity(), None);
                    }
                    draw_dot(&mut pm, hx, hy, 5.6, hcol);
                    draw_dot(&mut pm, hx, hy, 3.4, card_bg);
                    draw_dot(&mut pm, hx, hy, 2.2, hcol);

                    let head = match e.charging {
                        1 => {
                            if let Some(mv) = e.mv {
                                format!("Charging · {} · {mv} mV", e.transport)
                            } else {
                                format!("Charging · {}", e.transport)
                            }
                        }
                        2 => {
                            if let Some(mv) = e.mv {
                                format!("Full · {} · {mv} mV", e.transport)
                            } else {
                                format!("Full · {}", e.transport)
                            }
                        }
                        _ => {
                            if let Some(mv) = e.mv {
                                format!("{}% · {} · {mv} mV", e.pct, e.transport)
                            } else {
                                format!("{}% · {}", e.pct, e.transport)
                            }
                        }
                    };
                    let age = format_relative_age(e.ts, now);
                    let time_lbl = format_local_clock(e.ts)
                        .map(|clk| format!("{clk} · {age}"))
                        .unwrap_or(age);
                    let sub = if is_g6 && !e.profile.is_empty() {
                        format!("{} · {time_lbl}", e.profile)
                    } else {
                        time_lbl
                    };
                    deferred_tooltip = Some((hx, hy, gx, gy, gw, gh, hcol, head, sub));
                }
            }
        }

        y += card_h + gap;
    }

    // Draw hover tooltip on top of all cards so it is never clipped or occluded.
    if let Some((hx, hy, gx, gy, gw, gh, accent, line1, line2)) = deferred_tooltip {
        let w1 = measure_text_width(&line1, 11.2);
        let w2 = measure_text_width(&line2, 9.8);
        let pw = w1.max(w2) + 18.0;
        let ph = 35.0;
        let tx = if hx + 10.0 + pw <= gx + gw {
            hx + 10.0
        } else {
            (hx - 10.0 - pw).max(gx)
        };
        let ty = if hy - ph - 8.0 >= gy {
            hy - ph - 8.0
        } else {
            (hy + 10.0).min((gy + gh - ph).max(gy))
        };
        if let Some(box_p) = rr_path(tx, ty, pw, ph, 7.0) {
            let tf = if dark {
                c_rgba(0x11, 0x15, 0x1E, 245)
            } else {
                c_rgba(0xFF, 0xFF, 0xFF, 248)
            };
            pm.fill_path(&box_p, &paint_solid(tf), FillRule::Winding, Transform::identity(), None);
            let st = Stroke { width: 1.2, ..Stroke::default() };
            pm.stroke_path(&box_p, &paint_solid(accent), &st, Transform::identity(), None);
        }
        draw_text_at(&mut pm, tx + 9.0, ty + 4.5, &line1, 11.2, text_main);
        draw_text_at(&mut pm, tx + 9.0, ty + 19.5, &line2, 9.8, text_dim);
    }

    // Sleek custom anti-aliased pill buttons along bottom bar (replaces classic grey Win32 BUTTONs).
    for b in history_buttons(width, height) {
        let is_active = (b.action == HistoryAction::Range24h && range_secs <= 86_400)
            || (b.action == HistoryAction::Range7d && range_secs > 86_400 && range_secs <= 7 * 86_400)
            || (b.action == HistoryAction::Range30d && range_secs > 7 * 86_400);
        let is_hover = hovered == Some(b.action);
        let is_danger = b.action == HistoryAction::ClearHistory;
        let is_undo = b.action == HistoryAction::UndoClear;

        let (fill, stroke, txt_col) = if is_active {
            let f = if is_hover {
                c_rgba(0x4F, 0x92, 0xFF, 255)
            } else {
                c_rgba(0x3B, 0x82, 0xF6, 255)
            };
            (f, c_rgba(0x60, 0xA5, 0xFA, 255), (0xFF, 0xFF, 0xFF))
        } else if is_undo {
            if is_hover {
                (c_rgba(0x16, 0x4E, 0x3A, 255), c_rgba(0x3D, 0xE6, 0x9A, 240), (0x86, 0xEF, 0xAC))
            } else if dark {
                (c_rgba(0x13, 0x33, 0x28, 255), c_rgba(0x3D, 0xE6, 0x9A, 175), (0x6E, 0xE7, 0xB7))
            } else {
                (c_rgba(0xE8, 0xFA, 0xF1, 255), c_rgba(0x16, 0xA3, 0x4A, 180), (0x15, 0x80, 0x3D))
            }
        } else if is_danger {
            if is_hover {
                (c_rgba(0x4B, 0x1D, 0x24, 255), c_rgba(0xF5, 0x42, 0x42, 230), (0xFF, 0x8A, 0x8A))
            } else if dark {
                (c_rgba(0x2B, 0x1D, 0x22, 255), c_rgba(0xB8, 0x44, 0x4A, 165), (0xE5, 0x8A, 0x8E))
            } else {
                (c_rgba(0xFE, 0xF2, 0xF2, 255), c_rgba(0xDC, 0x62, 0x62, 180), (0xB9, 0x1C, 0x1C))
            }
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
    hover_sample: Option<(usize, usize)>,
    entries: Vec<HistoryEntry>,
    last_full_map: &HashMap<String, u64>,
    now: u64,
) -> Pixmap {
    render_history_with_hover(width, height, range_secs, dark, hovered, hover_sample, entries, last_full_map, now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk(ts: u64, tr: &str, pct: u8, charging: u8) -> HistoryEntry {
        HistoryEntry {
            ts,
            device: "K8 Max".into(),
            transport: tr.into(),
            pct,
            charging,
            mv: None,
            profile: String::new(),
        }
    }

    #[test]
    fn median3_suppresses_rgb_voltage_spikes() {
        assert_eq!(median3(&[90]), 90);
        assert_eq!(median3(&[90, 92]), 91);
        assert_eq!(median3(&[90, 95, 90]), 90);
        assert_eq!(median3(&[91, 90, 91]), 91);
        assert_eq!(median3(&[88, 92, 90]), 90);
    }

    #[test]
    fn short_transport_labels() {
        assert_eq!(short_transport("2.4 GHz"), "2.4G");
        assert_eq!(short_transport("Bluetooth"), "BT");
        assert_eq!(short_transport("USB"), "USB");
        assert_eq!(short_transport("unknown"), "?");
    }

    #[test]
    fn history_logger_deadband_and_debounce() {
        let mut log = HistoryLogger::default();
        // First sample always recorded.
        assert!(log.should_record(1000, "K8 Max", 91, 0, "2.4 GHz", ""));
        // ±1% jitter 45s later is rejected.
        assert!(!log.should_record(1045, "K8 Max", 90, 0, "2.4 GHz", ""));
        // ±1% after 300s is accepted.
        assert!(log.should_record(1305, "K8 Max", 90, 0, "2.4 GHz", ""));
        // Charging flip is always accepted immediately.
        assert!(log.should_record(1310, "K8 Max", 90, 1, "USB", ""));
        // Profile bounce within 15s is rejected; after 15s accepted.
        assert!(log.should_record(2000, "G6 HE", 93, 0, "2.4 GHz", "DDM"));
        assert!(!log.should_record(2005, "G6 HE", 93, 0, "2.4 GHz", "Hero Shooters"));
        assert!(log.should_record(2020, "G6 HE", 93, 0, "2.4 GHz", "Hero Shooters"));
    }

    #[test]
    fn transport_drain_summary_separates_24g_and_bt() {
        let entries = vec![
            mk(0, "2.4 GHz", 100, 0),
            mk(1800, "2.4 GHz", 99, 0),
            mk(3600, "2.4 GHz", 98, 0), // 2%/h on 2.4G
            mk(3660, "Bluetooth", 98, 0),
            mk(5460, "Bluetooth", 97, 0),
            mk(7260, "Bluetooth", 97, 0), // 1%/h on BT
        ];
        let summary = transport_drain_summary(&entries).unwrap();
        assert!(summary.contains("2.4G: 2.0%/h"), "got: {summary}");
        assert!(summary.contains("BT: 1.0%/h"), "got: {summary}");

        let chg = vec![mk(0, "2.4 GHz", 90, 0), mk(3600, "USB", 90, 1)];
        assert_eq!(transport_drain_summary(&chg).as_deref(), Some("Charging"));
    }

    #[test]
    fn offline_gap_breaks_drain_and_ignores_bounce() {
        // Real K8 Max style bounce (85 -> 86 -> 84 -> 85 -> 84) followed by 20h PC shutdown.
        let entries = vec![
            mk(0, "2.4 GHz", 85, 0),
            mk(1500, "2.4 GHz", 86, 0),
            mk(2000, "2.4 GHz", 84, 0),
            mk(2500, "2.4 GHz", 86, 0),
            mk(3600, "2.4 GHz", 84, 0), // net 1% / 1h = 1.0%/h (not inflated!)
            mk(3600 + 73_000, "2.4 GHz", 85, 0), // 20h shutdown gap
        ];
        assert!(is_gap_secs(3600, 3600 + 73_000));
        assert!(!is_gap_secs(0, 3600));
        let summary = transport_drain_summary(&entries).unwrap();
        assert!(summary.contains("2.4G: 1.0%/h"), "got: {summary}");
    }

    #[test]
    fn hover_age_and_hit_testing() {
        assert_eq!(format_relative_age(1000, 1020), "Just now");
        assert_eq!(format_relative_age(1000, 1600), "10m ago");
        assert_eq!(format_relative_age(1000, 8200), "2h ago");
        assert_eq!(format_relative_age(1000, 9100), "2h 15m ago");
        assert_eq!(format_relative_age(1000, 91_000), "1d 1h ago");

        let entries = vec![mk(0, "2.4 GHz", 100, 0), mk(86_400, "2.4 GHz", 90, 0)];
        // Near left end of card 0 plot box (gx = 60, gy = 84) -> sample 0
        assert_eq!(hit_history_sample(720, 480, 86_400, &entries, 86_400, 65.0, 120.0), Some((0, 0)));
        // Near right end -> sample 1
        assert_eq!(hit_history_sample(720, 480, 86_400, &entries, 86_400, 640.0, 120.0), Some((0, 1)));
        // Outside plot area -> None
        assert_eq!(hit_history_sample(720, 480, 86_400, &entries, 86_400, 10.0, 10.0), None);
    }

    #[test]
    fn backup_boot_check_and_merge() {
        assert!(is_same_boot_session(1_700_000_000, 1_700_000_005));
        assert!(!is_same_boot_session(1_700_000_000, 1_700_000_120));
        assert_eq!(parse_backup_boot_epoch("# boot_epoch=1700000000\nunix_ts,..."), Some(1_700_000_000));
        assert_eq!(parse_backup_boot_epoch("unix_ts,..."), None);

        let bak = "# boot_epoch=100\nunix_ts,device,transport,pct,charging,mv,profile\n10,K8 Max,2.4 GHz,90,0,4020,\n20,G6 HE,2.4 GHz,93,0,,DDM\n";
        let cur = "unix_ts,device,transport,pct,charging,mv,profile\n20,G6 HE,2.4 GHz,93,0,,DDM\n30,K8 Max,2.4 GHz,88,0,4010,\n";
        let merged = merge_csv_backup(bak, cur);
        let lines: Vec<&str> = merged.lines().collect();
        assert_eq!(lines.len(), 4); // header + 3 unique rows
        assert_eq!(lines[0], CSV_HEADER);
        assert_eq!(lines[1], "10,K8 Max,2.4 GHz,90,0,4020,");
        assert_eq!(lines[2], "20,G6 HE,2.4 GHz,93,0,,DDM");
        assert_eq!(lines[3], "30,K8 Max,2.4 GHz,88,0,4010,");
    }

    #[test]
    fn local_clock_formats_valid_timestamp() {
        let s = format_local_clock(1_798_554_000).expect("clock format");
        assert!(s.contains(':') && (s.ends_with("AM") || s.ends_with("PM")), "got: {s}");
    }
}
