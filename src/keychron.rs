use std::ffi::c_void;
use std::mem::zeroed;
use std::ptr::null;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{CloseHandle, GetLastError, HANDLE, WAIT_OBJECT_0};
use windows_sys::Win32::System::Threading::{
    CreateEventW, ResetEvent, SetEvent, WaitForMultipleObjects, INFINITE,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::Storage::FileSystem::ReadFile;

use crate::bluetooth::{scan_connected_bt_devices, ConnectedBtDevice};
use crate::hid::{
    enumerate_hid_by_vid, open_hid, overlapped_read, overlapped_write, HidDeviceInfo,
    OwnedHandle, GENERIC_READ, GENERIC_WRITE,
};
use crate::history::HistoryLogger;
use crate::model::{
    BtDeviceState, ChargingState, KeyboardState, MouseProfile, MouseState, Snapshot, Transport,
};

const KEYCHRON_VID: u16 = 0x3434;
const G6_HE_DONGLE_PID: u16 = 0xD05A;
const G6_HE_WIRED_PID: u16 = 0xD09D;
const K8_MAX_DONGLE_PID: u16 = 0xD030;
const K8_MAX_WIRED_PID: u16 = 0x0A80;

const WAIT_OBJECT_1: u32 = WAIT_OBJECT_0 + 1;
const WAIT_OBJECT_2: u32 = WAIT_OBJECT_0 + 2;

fn is_g6_he_bt(dev: &ConnectedBtDevice) -> bool {
    let n = dev.name.to_ascii_lowercase();
    let id = dev.instance_id.to_ascii_uppercase();
    n.contains("keychron g6 he") || id.contains("VID&023434_PID&D09D")
}

fn is_k8_max_bt(dev: &ConnectedBtDevice) -> bool {
    let n = dev.name.to_ascii_lowercase();
    n.contains("keychron k8 max")
}

fn parse_b4_06(pkt: &[u8]) -> Option<(MouseProfile, u8, ChargingState)> {
    if pkt.len() < 21 || pkt[0] != 0xB4 || pkt[1] != 0x06 {
        return None;
    }
    let profile = MouseProfile::from_raw(pkt[2]);
    let raw_batt = pkt[20];
    let pct = raw_batt & 0x7F;
    if pct > 100 {
        return None;
    }
    let charging = if raw_batt & 0x80 != 0 {
        ChargingState::Charging
    } else {
        ChargingState::NotCharging
    };
    Some((profile, pct, charging))
}

fn parse_b6_e5(pkt: &[u8]) -> Option<MouseProfile> {
    if pkt.len() < 3 || pkt[0] != 0xB6 || pkt[1] != 0xE5 {
        return None;
    }
    Some(MouseProfile::from_raw(pkt[2]))
}

fn parse_b6_03_link(pkt: &[u8]) -> Option<bool> {
    if pkt.len() < 8 || pkt[0] != 0xB6 || pkt[1] != 0x03 {
        return None;
    }
    // Verified: byte[7] = 0x01 when 2.4 GHz mouse is linked, 0x00 when away/BT.
    Some(pkt[7] != 0)
}

fn parse_k8_a4(pkt: &[u8]) -> Option<(u8, u16, ChargingState, Transport)> {
    // 33-byte report: [0]=0x00 report ID, [1]=0xA4 echo, [2]=pct, [3..5]=mV LE, [5]=charging, [6]=transport.
    if pkt.len() < 8 || pkt[0] != 0x00 || pkt[1] != 0xA4 {
        return None;
    }
    let pct = pkt[2];
    if pct > 100 {
        return None;
    }
    let mv = u16::from_le_bytes([pkt[3], pkt[4]]);
    let charging = match pkt[5] {
        1 => ChargingState::Charging,
        2 => ChargingState::Full,
        _ => ChargingState::NotCharging,
    };
    let transport = match pkt[6] {
        1 => Transport::Usb,
        2 => Transport::Bluetooth,
        4 => Transport::Wireless24g,
        _ => Transport::None,
    };
    Some((pct, mv, charging, transport))
}

struct ActiveK8 {
    handle: OwnedHandle,
    path: String,
    pid: u16,
    in_len: usize,
    out_len: usize,
}

fn find_k8_hid(entries: &[HidDeviceInfo]) -> Option<&HidDeviceInfo> {
    // Prefer wired USB (3434:0A80), then 2.4 GHz (3434:D030), then any other
    // Keychron QMK raw-HID (0xFF60) device excluding G6 HE PIDs.
    entries
        .iter()
        .find(|e| e.pid == K8_MAX_WIRED_PID && e.usage_page == 0xFF60 && e.out_len > 0 && e.in_len > 0)
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.pid == K8_MAX_DONGLE_PID && e.usage_page == 0xFF60 && e.out_len > 0 && e.in_len > 0)
        })
        .or_else(|| {
            entries.iter().find(|e| {
                e.pid != G6_HE_WIRED_PID
                    && e.pid != G6_HE_DONGLE_PID
                    && e.usage_page == 0xFF60
                    && e.out_len > 0
                    && e.in_len > 0
            })
        })
}

fn query_k8_open(k8: &ActiveK8, ev: HANDLE) -> Result<Option<KeyboardState>, ()> {
    if k8.out_len < 2 || k8.in_len == 0 {
        return Err(());
    }
    // Drain any stale queued RX reply (verified in live probe poll [5]!) before writing 0xA4.
    let _ = overlapped_read(k8.handle.0, ev, k8.in_len, 5);

    let mut pkt = vec![0u8; k8.out_len];
    pkt[0] = 0x00;
    pkt[1] = 0xA4;

    for _attempt in 0..2 {
        if !overlapped_write(k8.handle.0, ev, &pkt, 250) {
            return Err(());
        }
        for _ in 0..2 {
            match overlapped_read(k8.handle.0, ev, k8.in_len, 550) {
                Ok(Some(r)) => {
                    if let Some((pct, mv, charging, tr)) = parse_k8_a4(&r) {
                        let transport = if tr == Transport::None {
                            if k8.pid == K8_MAX_WIRED_PID {
                                Transport::Usb
                            } else {
                                Transport::Wireless24g
                            }
                        } else {
                            tr
                        };
                        return Ok(Some(KeyboardState {
                            connected: true,
                            transport,
                            battery: Some(pct),
                            voltage_mv: if (2500..=5000).contains(&mv) { Some(mv) } else { None },
                            charging,
                            unpatched_hid: false,
                        }));
                    } else if r.len() >= 2 && r[0] == 0x00 && r[1] == 0xFF {
                        return Ok(Some(KeyboardState {
                            connected: true,
                            transport: if k8.pid == K8_MAX_WIRED_PID {
                                Transport::Usb
                            } else {
                                Transport::Wireless24g
                            },
                            battery: None,
                            voltage_mv: None,
                            charging: ChargingState::NotCharging,
                            unpatched_hid: true,
                        }));
                    }
                    // Otherwise stale echo (e.g. 0x01 VIA), loop to read next packet.
                }
                Ok(None) => break,
                Err(_) => return Err(()),
            }
        }
    }
    Ok(None)
}

fn find_g6_hid(entries: &[HidDeviceInfo]) -> Option<&HidDeviceInfo> {
    // Prefer wired USB (3434:D09D) over 2.4 GHz receiver (3434:D05A).
    entries
        .iter()
        .find(|e| e.pid == G6_HE_WIRED_PID && e.usage_page == 0xFFC1 && e.in_len == 64 && e.out_len == 64)
        .or_else(|| {
            entries
                .iter()
                .find(|e| e.pid == G6_HE_DONGLE_PID && e.usage_page == 0xFFC1 && e.in_len == 64 && e.out_len == 64)
        })
}

pub struct Worker {
    stop_event: HANDLE,
    poll_event: HANDLE,
    stopped: Arc<AtomicBool>,
    need_rescan: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

unsafe impl Send for Worker {}

impl Worker {
    pub fn start<F>(snapshot: Arc<Mutex<Snapshot>>, on_update: F) -> Self
    where
        F: Fn() + Send + 'static,
    {
        let stop_event = unsafe { CreateEventW(null(), 1, 0, null()) };
        let poll_event = unsafe { CreateEventW(null(), 0, 1, null()) }; // auto-reset, initially signaled
        let stopped = Arc::new(AtomicBool::new(false));
        let need_rescan = Arc::new(AtomicBool::new(true));
        let stop_raw = stop_event as usize;
        let poll_raw = poll_event as usize;
        let stopped_c = Arc::clone(&stopped);
        let rescan_c = Arc::clone(&need_rescan);

        let handle = thread::Builder::new()
            .name("key_bat_worker".to_string())
            .spawn(move || {
                let stop_ev = stop_raw as HANDLE;
                let poll_ev = poll_raw as HANDLE;
                let io_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
                let read_ev = unsafe { CreateEventW(null(), 1, 0, null()) };
                worker_loop(stop_ev, poll_ev, io_ev, read_ev, stopped_c, rescan_c, snapshot, on_update);
                unsafe {
                    CloseHandle(read_ev);
                    CloseHandle(io_ev);
                }
            })
            .expect("spawn worker");

        Self {
            stop_event,
            poll_event,
            stopped,
            need_rescan,
            handle: Some(handle),
        }
    }

    pub fn trigger_poll(&self, force_rescan: bool) {
        if force_rescan {
            self.need_rescan.store(true, Ordering::SeqCst);
        }
        unsafe { SetEvent(self.poll_event) };
    }
}

impl Drop for Worker {
    fn drop(&mut self) {
        self.stopped.store(true, Ordering::SeqCst);
        unsafe { SetEvent(self.stop_event) };
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
        unsafe {
            CloseHandle(self.poll_event);
            CloseHandle(self.stop_event);
        }
    }
}

fn update_snapshot<F>(snapshot: &Arc<Mutex<Snapshot>>, on_update: &F, next: Snapshot)
where
    F: Fn(),
{
    let mut guard = snapshot.lock().unwrap();
    if *guard != next {
        *guard = next;
        drop(guard);
        on_update();
    }
}

struct ActiveG6 {
    handle: OwnedHandle,
    path: String,
    pid: u16,
}

fn cancel_pending_read(h: HANDLE, ov: &mut OVERLAPPED) {
    unsafe {
        CancelIoEx(h, ov);
        let mut dummy = 0u32;
        GetOverlappedResult(h, ov, &mut dummy, 1);
    }
}

fn worker_loop<F>(
    stop_ev: HANDLE,
    poll_ev: HANDLE,
    io_ev: HANDLE,
    read_ev: HANDLE,
    stopped: Arc<AtomicBool>,
    need_rescan: Arc<AtomicBool>,
    snapshot: Arc<Mutex<Snapshot>>,
    on_update: F,
) where
    F: Fn(),
{
    let mut active_g6: Option<ActiveG6> = None;
    let mut active_k8: Option<ActiveK8> = None;
    let mut history_logger = HistoryLogger::default();
    let mut last_profile: Option<MouseProfile> = None;
    let mut last_mouse_batt: Option<u8> = None;
    let mut last_mouse_state: Option<MouseState> = None;
    let mut g6_misses: u32 = 0;
    let mut last_kb_batt: Option<u8> = None;
    let mut last_kb_state: Option<KeyboardState> = None;
    let mut kb_misses: u32 = 0;
    let mut last_bt_scan = Instant::now() - Duration::from_secs(60);
    let mut bt_cache: Vec<ConnectedBtDevice> = Vec::new();
    let mut read_buf = [0u8; 64];
    let mut read_ov: OVERLAPPED = unsafe { zeroed() };
    let mut read_pending = false;

    loop {
        if stopped.load(Ordering::SeqCst) {
            break;
        }

        // Start an overlapped read on G6 HE 0xFFC1 if open and not already pending.
        if let Some(ref g6) = active_g6 {
            if !read_pending {
                read_ov = unsafe { zeroed() };
                read_ov.hEvent = read_ev;
                unsafe { ResetEvent(read_ev) };
                let mut got = 0u32;
                let ok = unsafe {
                    ReadFile(
                        g6.handle.0,
                        read_buf.as_mut_ptr(),
                        read_buf.len() as u32,
                        &mut got,
                        &mut read_ov,
                    )
                };
                if ok != 0 {
                    // Completed synchronously!
                    handle_g6_input(&read_buf[..got as usize], g6.pid, &mut last_profile, &mut last_mouse_batt, &snapshot, &on_update);
                    continue;
                } else {
                    let err = unsafe { GetLastError() };
                    if err == 997 {
                        // ERROR_IO_PENDING
                        read_pending = true;
                    } else {
                        // Device disconnected / error.
                        active_g6 = None;
                        read_pending = false;
                    }
                }
            }
        }

        let wait_result = if read_pending {
            let handles = [stop_ev, poll_ev, read_ev];
            unsafe { WaitForMultipleObjects(3, handles.as_ptr(), 0, INFINITE) }
        } else {
            let handles = [stop_ev, poll_ev];
            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, INFINITE) }
        };

        if wait_result == WAIT_OBJECT_0 {
            if read_pending {
                if let Some(ref g6) = active_g6 {
                    cancel_pending_read(g6.handle.0, &mut read_ov);
                }
            }
            break;
        }

        // Instant unsolicited input report (e.g., 0xB6 0xE5 profile switch or delayed 0xB4 0x06).
        if read_pending && wait_result == WAIT_OBJECT_2 {
            read_pending = false;
            if let Some(ref g6) = active_g6 {
                let mut got = 0u32;
                if unsafe { GetOverlappedResult(g6.handle.0, &read_ov, &mut got, 0) } != 0 {
                    handle_g6_input(
                        &read_buf[..got as usize],
                        g6.pid,
                        &mut last_profile,
                        &mut last_mouse_batt,
                        &snapshot,
                        &on_update,
                    );
                } else {
                    active_g6 = None;
                }
            }
            continue;
        }

        // Poll event signaled (startup, 10 s timer, WM_DEVICECHANGE, WM_POWERBROADCAST, Refresh Now).
        if wait_result == WAIT_OBJECT_1 {
            if read_pending {
                if let Some(ref g6) = active_g6 {
                    cancel_pending_read(g6.handle.0, &mut read_ov);
                }
                read_pending = false;
            }

            let forced = need_rescan.swap(false, Ordering::SeqCst);

            // Only run expensive SetupDi HID enumeration when forced or a handle is missing.
            if forced || active_g6.is_none() || active_k8.is_none() {
                let hid_entries = enumerate_hid_by_vid(KEYCHRON_VID);

                let desired_g6 = find_g6_hid(&hid_entries);
                let g6_reopen = match (&active_g6, desired_g6) {
                    (Some(cur), Some(des)) => cur.path != des.path,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if desired_g6.is_none() {
                    active_g6 = None;
                } else if g6_reopen {
                    active_g6 = desired_g6.and_then(|d| {
                        open_hid(&d.path, GENERIC_READ | GENERIC_WRITE, true).map(|h| ActiveG6 {
                            handle: h,
                            path: d.path.clone(),
                            pid: d.pid,
                        })
                    });
                }

                let desired_k8 = find_k8_hid(&hid_entries);
                let k8_reopen = match (&active_k8, desired_k8) {
                    (Some(cur), Some(des)) => cur.path != des.path,
                    (None, Some(_)) => true,
                    _ => false,
                };
                if desired_k8.is_none() {
                    active_k8 = None;
                } else if k8_reopen {
                    active_k8 = desired_k8.and_then(|d| {
                        open_hid(&d.path, GENERIC_READ | GENERIC_WRITE, true).map(|h| ActiveK8 {
                            handle: h,
                            path: d.path.clone(),
                            pid: d.pid,
                            in_len: d.in_len as usize,
                            out_len: d.out_len as usize,
                        })
                    });
                }
            }

            // Scan BT PnP on forced events (instant WM_DEVICECHANGE!) or every 30s — slashes SetupDi work by 3x.
            if forced || last_bt_scan.elapsed() >= Duration::from_secs(30) {
                bt_cache = scan_connected_bt_devices();
                last_bt_scan = Instant::now();
            }

            let bt_g6 = bt_cache.iter().find(|d| is_g6_he_bt(d));
            let bt_k8 = bt_cache.iter().find(|d| is_k8_max_bt(d));

            // Query G6 HE HID (wired or 2.4 GHz).
            let mut mouse = MouseState {
                connected: false,
                transport: Transport::None,
                battery: last_mouse_batt,
                charging: ChargingState::NotCharging,
                profile: last_profile,
            };

            let mut hid_online = false;
            let mut mouse_explicitly_offline = false;
            let mut g6_io_err = false;
            if let Some(ref g6) = active_g6 {
                let mut linked = true;
                if g6.pid == G6_HE_DONGLE_PID {
                    let mut q = [0u8; 64];
                    q[0] = 0xB5;
                    q[1] = 0x03;
                    if overlapped_write(g6.handle.0, io_ev, &q, 150) {
                        for _ in 0..3 {
                            match overlapped_read(g6.handle.0, io_ev, 64, 180) {
                                Ok(Some(r)) => {
                                    if let Some(p) = parse_b6_e5(&r) {
                                        last_profile = Some(p);
                                    } else if let Some(l) = parse_b6_03_link(&r) {
                                        linked = l;
                                        if !l {
                                            mouse_explicitly_offline = true;
                                        }
                                        break;
                                    }
                                }
                                Ok(None) => break,
                                Err(_) => {
                                    linked = false;
                                    g6_io_err = true;
                                    break;
                                }
                            }
                        }
                    } else {
                        linked = false;
                        g6_io_err = true;
                    }
                }

                if linked {
                    let mut q = [0u8; 64];
                    q[0] = 0xB3;
                    q[1] = 0x06;
                    if overlapped_write(g6.handle.0, io_ev, &q, 200) {
                        for _ in 0..3 {
                            match overlapped_read(g6.handle.0, io_ev, 64, 280) {
                                Ok(Some(r)) => {
                                    if let Some(p) = parse_b6_e5(&r) {
                                        last_profile = Some(p);
                                    } else if let Some((p, pct, ch)) = parse_b4_06(&r) {
                                        last_profile = Some(p);
                                        last_mouse_batt = Some(pct);
                                        mouse = MouseState {
                                            connected: true,
                                            transport: if g6.pid == G6_HE_WIRED_PID {
                                                Transport::Usb
                                            } else {
                                                Transport::Wireless24g
                                            },
                                            battery: Some(pct),
                                            charging: ch,
                                            profile: Some(p),
                                        };
                                        hid_online = true;
                                        break;
                                    }
                                }
                                Ok(None) => break,
                                Err(_) => {
                                    g6_io_err = true;
                                    break;
                                }
                            }
                        }
                    } else {
                        g6_io_err = true;
                    }
                }
            }
            if g6_io_err {
                active_g6 = None;
            }

            if hid_online {
                g6_misses = 0;
                last_mouse_state = Some(mouse.clone());
            } else if let Some(bt) = bt_g6 {
                g6_misses = 0;
                if let Some(pct) = bt.battery {
                    last_mouse_batt = Some(pct);
                }
                mouse = MouseState {
                    connected: true,
                    transport: Transport::Bluetooth,
                    battery: bt.battery.or(last_mouse_batt),
                    charging: ChargingState::NotCharging,
                    profile: last_profile,
                };
                last_mouse_state = Some(mouse.clone());
            } else if mouse_explicitly_offline {
                g6_misses = 0;
                last_mouse_state = None;
            } else {
                // Require 2 consecutive missed timeouts before hiding (prevents transient flicker).
                g6_misses = g6_misses.saturating_add(1);
                if g6_misses < 2 {
                    if let Some(prev) = last_mouse_state.as_ref() {
                        mouse = prev.clone();
                    }
                } else {
                    last_mouse_state = None;
                }
            }

            // Query K8 Max (cached handle: USB > 2.4 GHz > Bluetooth).
            let mut k8_result: Option<KeyboardState> = None;
            let mut k8_io_err = false;
            if let Some(ref k8) = active_k8 {
                match query_k8_open(k8, io_ev) {
                    Ok(res) => k8_result = res,
                    Err(()) => k8_io_err = true,
                }
            }
            if k8_io_err {
                active_k8 = None;
            }

            let keyboard = if let Some(kb) = k8_result {
                kb_misses = 0;
                if kb.battery.is_some() {
                    last_kb_batt = kb.battery;
                }
                last_kb_state = Some(kb.clone());
                kb
            } else if let Some(bt) = bt_k8 {
                kb_misses = 0;
                if bt.battery.is_some() {
                    last_kb_batt = bt.battery;
                }
                let kb = KeyboardState {
                    connected: true,
                    transport: Transport::Bluetooth,
                    battery: bt.battery.or(last_kb_batt),
                    voltage_mv: None,
                    charging: ChargingState::NotCharging,
                    unpatched_hid: false,
                };
                last_kb_state = Some(kb.clone());
                kb
            } else {
                // Require 2 consecutive missed polls so 1 wireless hiccup NEVER blinks the keyboard icon!
                kb_misses = kb_misses.saturating_add(1);
                if kb_misses < 2 {
                    if let Some(prev) = last_kb_state.as_ref() {
                        prev.clone()
                    } else {
                        KeyboardState::default()
                    }
                } else {
                    last_kb_state = None;
                    KeyboardState {
                        connected: false,
                        transport: Transport::None,
                        battery: last_kb_batt,
                        voltage_mv: None,
                        charging: ChargingState::NotCharging,
                        unpatched_hid: false,
                    }
                }
            };

            let bt_others: Vec<BtDeviceState> = bt_cache
                .iter()
                .filter(|d| !is_g6_he_bt(d) && !is_k8_max_bt(d) && !crate::config::is_bt_ignored(&d.name))
                .map(|d| BtDeviceState {
                    key: d.container_id.clone(),
                    name: d.name.clone(),
                    battery: d.battery,
                    glyph: d.glyph,
                })
                .collect();

            let next_snap = Snapshot {
                mouse,
                keyboard,
                bt_others,
            };
            history_logger.record_snapshot(&next_snap);
            update_snapshot(&snapshot, &on_update, next_snap);
        }
    }
    let _ = null::<c_void>();
}

fn handle_g6_input<F>(
    pkt: &[u8],
    pid: u16,
    last_profile: &mut Option<MouseProfile>,
    last_mouse_batt: &mut Option<u8>,
    snapshot: &Arc<Mutex<Snapshot>>,
    on_update: &F,
) where
    F: Fn(),
{
    if let Some(p) = parse_b6_e5(pkt) {
        *last_profile = Some(p);
        let mut next = snapshot.lock().unwrap().clone();
        next.mouse.connected = true;
        next.mouse.transport = if pid == G6_HE_WIRED_PID {
            Transport::Usb
        } else {
            Transport::Wireless24g
        };
        next.mouse.profile = Some(p);
        update_snapshot(snapshot, on_update, next);
    } else if let Some((p, pct, ch)) = parse_b4_06(pkt) {
        *last_profile = Some(p);
        *last_mouse_batt = Some(pct);
        let mut next = snapshot.lock().unwrap().clone();
        next.mouse = MouseState {
            connected: true,
            transport: if pid == G6_HE_WIRED_PID {
                Transport::Usb
            } else {
                Transport::Wireless24g
            },
            battery: Some(pct),
            charging: ch,
            profile: Some(p),
        };
        update_snapshot(snapshot, on_update, next);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_g6_b4_06_captures() {
        let mut ddm = [0u8; 64];
        ddm[0] = 0xB4;
        ddm[1] = 0x06;
        ddm[2] = 0x00;
        ddm[20] = 0x5D; // 93%, discharging
        assert_eq!(parse_b4_06(&ddm), Some((MouseProfile::Ddm, 93, ChargingState::NotCharging)));

        let mut hero = ddm;
        hero[2] = 0x01;
        assert_eq!(parse_b4_06(&hero), Some((MouseProfile::Hero, 93, ChargingState::NotCharging)));

        let mut tac = ddm;
        tac[2] = 0x02;
        assert_eq!(parse_b4_06(&tac), Some((MouseProfile::Tac, 93, ChargingState::NotCharging)));

        let mut melee = ddm;
        melee[2] = 0x03;
        assert_eq!(parse_b4_06(&melee), Some((MouseProfile::Melee, 93, ChargingState::NotCharging)));

        let mut chg = hero;
        chg[20] = 0xDD; // 93% | 0x80
        assert_eq!(parse_b4_06(&chg), Some((MouseProfile::Hero, 93, ChargingState::Charging)));

        // Reject bad header, short slice, and >100% battery.
        let mut bad_pct = ddm;
        bad_pct[20] = 0x65; // 101%
        assert_eq!(parse_b4_06(&bad_pct), None);
        assert_eq!(parse_b4_06(&ddm[..20]), None);
        let mut bad_hdr = ddm;
        bad_hdr[0] = 0xB6;
        assert_eq!(parse_b4_06(&bad_hdr), None);
    }

    #[test]
    fn parses_g6_profile_events_and_link_state() {
        assert_eq!(parse_b6_e5(&[0xB6, 0xE5, 0x00]), Some(MouseProfile::Ddm));
        assert_eq!(parse_b6_e5(&[0xB6, 0xE5, 0x02]), Some(MouseProfile::Tac));
        assert_eq!(parse_b6_e5(&[0xB6, 0xE5, 0x01]), Some(MouseProfile::Hero));
        assert_eq!(parse_b6_e5(&[0xB6, 0xE5, 0x03]), Some(MouseProfile::Melee));
        assert_eq!(parse_b6_e5(&[0xB6, 0x03, 0x01]), None);
        assert_eq!(parse_b6_e5(&[0xB6, 0xE5]), None);

        // Live 3434:D05A B5 03 -> B6 03 captures
        assert_eq!(parse_b6_03_link(&[0xB6, 0x03, 0x01, 0x34, 0x34, 0x9D, 0xD0, 0x01]), Some(true));
        assert_eq!(parse_b6_03_link(&[0xB6, 0x03, 0x01, 0x34, 0x34, 0x9D, 0xD0, 0x00]), Some(false));
        assert_eq!(parse_b6_03_link(&[0xB6, 0x03, 0x01]), None);
    }

    #[test]
    fn parses_real_k8_a4_captures() {
        // USB full: 00 A4 64 37 10 02 01 00
        let usb_full = [0x00, 0xA4, 0x64, 0x37, 0x10, 0x02, 0x01, 0x00];
        assert_eq!(parse_k8_a4(&usb_full), Some((100, 4151, ChargingState::Full, Transport::Usb)));

        // USB charging: 00 A4 64 22 10 01 01 00
        let usb_chg = [0x00, 0xA4, 0x64, 0x22, 0x10, 0x01, 0x01, 0x00];
        assert_eq!(parse_k8_a4(&usb_chg), Some((100, 4130, ChargingState::Charging, Transport::Usb)));

        // 2.4 GHz discharging: 00 A4 62 FA 0F 00 04 00
        let rf = [0x00, 0xA4, 0x62, 0xFA, 0x0F, 0x00, 0x04, 0x00];
        assert_eq!(parse_k8_a4(&rf), Some((98, 4090, ChargingState::NotCharging, Transport::Wireless24g)));

        // Unhandled / bad values
        assert_eq!(parse_k8_a4(&[0x00, 0xFF, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00]), None);
        assert_eq!(parse_k8_a4(&[0x00, 0xA4, 0x65, 0x00, 0x10, 0x00, 0x04, 0x00]), None);
        assert_eq!(parse_k8_a4(&[0x00, 0xA4, 0x50]), None);
    }
}
