use std::env;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiEnumDeviceInterfaces,
    SetupDiGetClassDevsW, SetupDiGetDeviceInstanceIdW, SetupDiGetDeviceInterfaceDetailW,
    SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetFeature, HidD_GetHidGuid,
    HidD_GetManufacturerString, HidD_GetPreparsedData, HidD_GetProductString, HidP_GetCaps,
    HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_Class, DEVPKEY_Device_ContainerId, DEVPKEY_Device_FriendlyName, DEVPKEY_NAME,
    DEVPROPKEY, DEVPROPTYPE, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_FILETIME,
    DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_INSUFFICIENT_BUFFER, ERROR_IO_PENDING, HANDLE,
    INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{CreateEventW, ResetEvent, WaitForSingleObject};

const KEYCHRON_VID: u16 = 0x3434;
const G6_HE_DONGLE_PID: u16 = 0xD05A;
const G6_HE_WIRED_PID: u16 = 0xD09D;
const K8_MAX_DONGLE_PID: u16 = 0xD030;
const K8_MAX_WIRED_PID: u16 = 0x0A80;

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;

const PKEY_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29),
    pid: 15,
};
const PKEY_BATTERY_PCT: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
const PKEY_BATTERY_FLAG3: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 3,
};
const PKEY_BATTERY_TS: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 7,
};

#[derive(Clone, Debug)]
struct HidEntry {
    path: String,
    vid: u16,
    pid: u16,
    version: u16,
    usage_page: u16,
    usage: u16,
    in_len: u16,
    out_len: u16,
    feat_len: u16,
    manufacturer: String,
    product: String,
}

fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

fn fmt_hex(bytes: &[u8]) -> String {
    bytes
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fmt_guid(g: &GUID) -> String {
    format!(
        "{{{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}}}",
        g.data1,
        g.data2,
        g.data3,
        g.data4[0],
        g.data4[1],
        g.data4[2],
        g.data4[3],
        g.data4[4],
        g.data4[5],
        g.data4[6],
        g.data4[7],
    )
}

fn open_hid(path: &str, access: u32, overlapped: bool) -> Result<HANDLE, u32> {
    let wide = to_wide_null(path);
    let flags = if overlapped { FILE_FLAG_OVERLAPPED } else { 0 };
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            null(),
            OPEN_EXISTING,
            flags,
            null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        Err(unsafe { GetLastError() })
    } else {
        Ok(h)
    }
}

fn enumerate_keychron_hid() -> Vec<HidEntry> {
    let mut results = Vec::new();
    let mut hid_guid: GUID = unsafe { zeroed() };
    unsafe { HidD_GetHidGuid(&mut hid_guid) };

    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            &hid_guid,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if dev_info == -1 {
        eprintln!("SetupDiGetClassDevsW(HID) failed: {}", unsafe {
            GetLastError()
        });
        return results;
    }

    let mut idx = 0u32;
    loop {
        let mut if_data: SP_DEVICE_INTERFACE_DATA = unsafe { zeroed() };
        if_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        let ok = unsafe {
            SetupDiEnumDeviceInterfaces(dev_info, null(), &hid_guid, idx, &mut if_data)
        };
        if ok == 0 {
            break;
        }
        idx += 1;

        let mut req_len = 0u32;
        unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                null_mut(),
                0,
                &mut req_len,
                null_mut(),
            );
        }
        if req_len == 0 {
            continue;
        }

        let mut detail_buf = vec![0u8; req_len as usize];
        let detail_ptr = detail_buf.as_mut_ptr() as *mut SP_DEVICE_INTERFACE_DETAIL_DATA_W;
        unsafe {
            (*detail_ptr).cbSize = size_of::<SP_DEVICE_INTERFACE_DETAIL_DATA_W>() as u32;
        }
        let ok = unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                detail_ptr,
                req_len,
                null_mut(),
                null_mut(),
            )
        };
        if ok == 0 {
            continue;
        }

        let path_ptr = unsafe { (*detail_ptr).DevicePath.as_ptr() };
        let path_offset = unsafe { path_ptr.offset_from(detail_buf.as_ptr() as *const u16) } as usize;
        let total_u16 = detail_buf.len() / 2;
        let path_slice =
            unsafe { std::slice::from_raw_parts(path_ptr, total_u16.saturating_sub(path_offset)) };
        let path = from_wide_nul(path_slice);

        // Quick string pre-filter before opening handle.
        if !path.to_ascii_lowercase().contains("vid_3434") {
            continue;
        }

        let h = match open_hid(&path, 0, false) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("  [warn] open(0) failed for {path}: err={e}");
                continue;
            }
        };

        let mut attrs: HIDD_ATTRIBUTES = unsafe { zeroed() };
        attrs.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
        if unsafe { HidD_GetAttributes(h, &mut attrs) } == 0 || attrs.VendorID != KEYCHRON_VID {
            unsafe { CloseHandle(h) };
            continue;
        }

        let mut preparsed: PHIDP_PREPARSED_DATA = 0;
        let mut caps: HIDP_CAPS = unsafe { zeroed() };
        if unsafe { HidD_GetPreparsedData(h, &mut preparsed) } != 0 {
            let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
            unsafe { HidD_FreePreparsedData(preparsed) };
            if status != HIDP_STATUS_SUCCESS {
                caps = unsafe { zeroed() };
            }
        }

        let mut mfg_buf = [0u16; 128];
        let mut prod_buf = [0u16; 128];
        let manufacturer = if unsafe {
            HidD_GetManufacturerString(h, mfg_buf.as_mut_ptr() as *mut c_void, 256)
        } != 0
        {
            from_wide_nul(&mfg_buf)
        } else {
            String::new()
        };
        let product = if unsafe {
            HidD_GetProductString(h, prod_buf.as_mut_ptr() as *mut c_void, 256)
        } != 0
        {
            from_wide_nul(&prod_buf)
        } else {
            String::new()
        };

        unsafe { CloseHandle(h) };

        results.push(HidEntry {
            path,
            vid: attrs.VendorID,
            pid: attrs.ProductID,
            version: attrs.VersionNumber,
            usage_page: caps.UsagePage,
            usage: caps.Usage,
            in_len: caps.InputReportByteLength,
            out_len: caps.OutputReportByteLength,
            feat_len: caps.FeatureReportByteLength,
            manufacturer,
            product,
        });
    }

    unsafe { SetupDiDestroyDeviceInfoList(dev_info) };
    results.sort_by_key(|e| (e.pid, e.usage_page, e.usage, e.path.clone()));
    results
}

fn get_dev_prop_raw(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Option<(DEVPROPTYPE, Vec<u8>)> {
    let mut prop_type: DEVPROPTYPE = 0;
    let mut req_len = 0u32;
    unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            null_mut(),
            0,
            &mut req_len,
            0,
        );
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_INSUFFICIENT_BUFFER || req_len == 0 {
        return None;
    }
    let mut buf = vec![0u8; req_len as usize];
    let ok = unsafe {
        SetupDiGetDevicePropertyW(
            dev_info,
            dev_data,
            key,
            &mut prop_type,
            buf.as_mut_ptr(),
            req_len,
            &mut req_len,
            0,
        )
    };
    if ok == 0 {
        return None;
    }
    buf.truncate(req_len as usize);
    Some((prop_type, buf))
}

fn prop_string(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = get_dev_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_STRING {
        return None;
    }
    let u16s: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    Some(from_wide_nul(&u16s))
}

fn prop_bool(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<bool> {
    let (ty, buf) = get_dev_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_BOOLEAN || buf.is_empty() {
        return None;
    }
    Some(buf[0] != 0)
}

fn prop_u8(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let (ty, buf) = get_dev_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_BYTE || buf.is_empty() {
        return None;
    }
    Some(buf[0])
}

fn prop_guid(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = get_dev_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_GUID || buf.len() < 16 {
        return None;
    }
    let g = GUID {
        data1: u32::from_le_bytes(buf[0..4].try_into().ok()?),
        data2: u16::from_le_bytes(buf[4..6].try_into().ok()?),
        data3: u16::from_le_bytes(buf[6..8].try_into().ok()?),
        data4: buf[8..16].try_into().ok()?,
    };
    Some(fmt_guid(&g))
}

fn prop_filetime_raw(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u64> {
    let (ty, buf) = get_dev_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_FILETIME || buf.len() < 8 {
        return None;
    }
    Some(u64::from_le_bytes(buf[0..8].try_into().ok()?))
}

fn enumerate_bt_pnp() {
    println!("\n=== Bluetooth PnP Nodes (Present) ===");
    let dev_info = unsafe {
        SetupDiGetClassDevsW(
            null(),
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    if dev_info == -1 {
        eprintln!("SetupDiGetClassDevsW(ALLCLASSES) failed: {}", unsafe {
            GetLastError()
        });
        return;
    }

    let mut idx = 0u32;
    let mut id_buf = vec![0u16; 512];
    loop {
        let mut dev_data: SP_DEVINFO_DATA = unsafe { zeroed() };
        dev_data.cbSize = size_of::<SP_DEVINFO_DATA>() as u32;
        if unsafe { SetupDiEnumDeviceInfo(dev_info, idx, &mut dev_data) } == 0 {
            break;
        }
        idx += 1;

        let mut req_chars = 0u32;
        if unsafe {
            SetupDiGetDeviceInstanceIdW(
                dev_info,
                &dev_data,
                id_buf.as_mut_ptr(),
                id_buf.len() as u32,
                &mut req_chars,
            )
        } == 0
        {
            continue;
        }
        let instance_id = from_wide_nul(&id_buf);
        let upper = instance_id.to_ascii_uppercase();
        let is_bt = upper.starts_with("BTHENUM\\") || upper.starts_with("BTHLE");
        let batt = prop_u8(dev_info, &dev_data, &PKEY_BATTERY_PCT);
        if !is_bt && batt.is_none() {
            continue;
        }

        let class_name = prop_string(dev_info, &dev_data, &DEVPKEY_Device_Class).unwrap_or_default();
        let name = prop_string(dev_info, &dev_data, &DEVPKEY_Device_FriendlyName)
            .or_else(|| prop_string(dev_info, &dev_data, &DEVPKEY_NAME))
            .unwrap_or_default();
        let container = prop_guid(dev_info, &dev_data, &DEVPKEY_Device_ContainerId).unwrap_or_default();
        let connected = prop_bool(dev_info, &dev_data, &PKEY_IS_CONNECTED);
        let flag3 = prop_bool(dev_info, &dev_data, &PKEY_BATTERY_FLAG3);
        let ts = prop_filetime_raw(dev_info, &dev_data, &PKEY_BATTERY_TS);

        if batt.is_some() || connected == Some(true) || upper.starts_with("BTHENUM\\DEV_") || upper.starts_with("BTHLE\\DEV_") {
            println!(
                "  [{class_name}] {name} | connected={connected:?} | batt={batt:?} | flag3={flag3:?} | ts={ts:?} | container={container}\n    id={instance_id}"
            );
        }
    }

    unsafe { SetupDiDestroyDeviceInfoList(dev_info) };
}

fn overlapped_read(h: HANDLE, ev: HANDLE, len: usize, timeout_ms: u32) -> Result<Option<Vec<u8>>, u32> {
    let mut buf = vec![0u8; len];
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = ev;
    unsafe { ResetEvent(ev) };

    let mut read = 0u32;
    let ok = unsafe { ReadFile(h, buf.as_mut_ptr(), len as u32, &mut read, &mut ov) };
    if ok != 0 {
        buf.truncate(read as usize);
        return Ok(Some(buf));
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_IO_PENDING {
        return Err(err);
    }

    let wait = unsafe { WaitForSingleObject(ev, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let ok2 = unsafe { GetOverlappedResult(h, &ov, &mut read, 0) };
        if ok2 == 0 {
            return Err(unsafe { GetLastError() });
        }
        buf.truncate(read as usize);
        Ok(Some(buf))
    } else {
        unsafe {
            CancelIoEx(h, &ov);
            let mut dummy = 0u32;
            GetOverlappedResult(h, &ov, &mut dummy, 1);
        }
        Ok(None)
    }
}

fn overlapped_write(h: HANDLE, ev: HANDLE, data: &[u8], timeout_ms: u32) -> Result<usize, u32> {
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = ev;
    unsafe { ResetEvent(ev) };

    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut written, &mut ov) };
    if ok != 0 {
        return Ok(written as usize);
    }
    let err = unsafe { GetLastError() };
    if err != ERROR_IO_PENDING {
        return Err(err);
    }

    let wait = unsafe { WaitForSingleObject(ev, timeout_ms) };
    if wait == WAIT_OBJECT_0 {
        let ok2 = unsafe { GetOverlappedResult(h, &ov, &mut written, 0) };
        if ok2 == 0 {
            Err(unsafe { GetLastError() })
        } else {
            Ok(written as usize)
        }
    } else {
        unsafe {
            CancelIoEx(h, &ov);
            let mut dummy = 0u32;
            GetOverlappedResult(h, &ov, &mut dummy, 1);
        }
        Err(1460) // ERROR_TIMEOUT
    }
}

fn try_feature_report(h: HANDLE, feat_len: usize, report_id: u8) {
    if feat_len == 0 {
        return;
    }
    let mut buf = vec![0u8; feat_len];
    buf[0] = report_id;
    let ok = unsafe { HidD_GetFeature(h, buf.as_mut_ptr() as *mut c_void, feat_len as u32) };
    if ok != 0 {
        println!("    GET_FEATURE(0x{report_id:02X}) OK: {}", fmt_hex(&buf));
    } else {
        println!(
            "    GET_FEATURE(0x{report_id:02X}) ERR: win32={}",
            unsafe { GetLastError() }
        );
    }
}

fn send_and_read(h: HANDLE, ev: HANDLE, label: &str, out_len: usize, in_len: usize, payload: &[u8]) {
    let mut pkt = vec![0u8; out_len];
    let n = payload.len().min(out_len);
    pkt[..n].copy_from_slice(&payload[..n]);
    println!("  -> {label} ({out_len}B): {}", fmt_hex(&pkt[..n.max(8).min(out_len)]));
    match overlapped_write(h, ev, &pkt, 500) {
        Ok(w) => println!("     wrote {w}B"),
        Err(e) => {
            println!("     WRITE ERR: win32={e}");
            return;
        }
    }
    // Drain up to 3 replies in case unsolicited reports are queued.
    for attempt in 0..3 {
        match overlapped_read(h, ev, in_len, 450) {
            Ok(Some(r)) => println!("     <- reply[{attempt}] ({}B): {}", r.len(), fmt_hex(&r)),
            Ok(None) => {
                if attempt == 0 {
                    println!("     <- timeout (no reply)");
                }
                break;
            }
            Err(e) => {
                println!("     READ ERR: win32={e}");
                break;
            }
        }
    }
}

fn probe_g6(entries: &[HidEntry]) {
    println!("\n=== Keychron G6 HE Probe (3434:D05A / 3434:D09D, 0xFFC1:0x0001) ===");
    let matches: Vec<&HidEntry> = entries
        .iter()
        .filter(|e| (e.pid == G6_HE_DONGLE_PID || e.pid == G6_HE_WIRED_PID) && e.usage_page == 0xFFC1)
        .collect();
    if matches.is_empty() {
        println!("  No 3434:D05A 0xFFC1 interface found.");
        return;
    }

    let ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    for e in matches {
        println!(
            "  Opening {:04X}:{:04X} UP={:04X} U={:04X} in={} out={} feat={} rev={:04X}",
            e.vid, e.pid, e.usage_page, e.usage, e.in_len, e.out_len, e.feat_len, e.version
        );
        let h = match open_hid(&e.path, GENERIC_READ | GENERIC_WRITE, true) {
            Ok(h) => h,
            Err(err) => {
                println!("    OPEN ERR: win32={err}");
                continue;
            }
        };

        try_feature_report(h, e.feat_len as usize, 0x51);
        try_feature_report(h, e.feat_len as usize, 0x52);

        if e.out_len > 0 && e.in_len > 0 {
            let out_len = e.out_len as usize;
            let in_len = e.in_len as usize;
            // Test both with report-ID byte at [0] = 0xB3 and with leading 0x00 report ID.
            send_and_read(h, ev, "0xB3 0x06 (raw)", out_len, in_len, &[0xB3, 0x06]);
            send_and_read(h, ev, "0x00 0xB3 0x06", out_len, in_len, &[0x00, 0xB3, 0x06]);
            send_and_read(h, ev, "0xB5 0x03 (raw)", out_len, in_len, &[0xB5, 0x03]);
            send_and_read(h, ev, "0x00 0xB5 0x03", out_len, in_len, &[0x00, 0xB5, 0x03]);
        }

        unsafe { CloseHandle(h) };
    }
    unsafe { CloseHandle(ev) };
}

fn probe_k8(entries: &[HidEntry]) {
    println!("\n=== Keychron K8 Max Probe (3434:D030 / 3434:0A80, 0xFF60:0x0061) ===");
    let matches: Vec<&HidEntry> = entries
        .iter()
        .filter(|e| {
            (e.pid == K8_MAX_DONGLE_PID || e.pid == K8_MAX_WIRED_PID) && e.usage_page == 0xFF60
        })
        .collect();
    if matches.is_empty() {
        println!("  No K8 Max 0xFF60 interface found.");
        return;
    }

    let ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    for e in matches {
        println!(
            "  Opening {:04X}:{:04X} UP={:04X} U={:04X} in={} out={} feat={} rev={:04X}",
            e.vid, e.pid, e.usage_page, e.usage, e.in_len, e.out_len, e.feat_len, e.version
        );
        let h = match open_hid(&e.path, GENERIC_READ | GENERIC_WRITE, true) {
            Ok(h) => h,
            Err(err) => {
                println!("    OPEN ERR: win32={err}");
                continue;
            }
        };

        try_feature_report(h, e.feat_len as usize, 0x51);
        try_feature_report(h, e.feat_len as usize, 0x52);

        if e.out_len > 0 && e.in_len > 0 {
            let out_len = e.out_len as usize;
            let in_len = e.in_len as usize;
            // Standard VIA get_protocol_version (0x01) — read-only sanity check that Raw HID responds.
            send_and_read(h, ev, "VIA 0x01 (protocol ver)", out_len, in_len, &[0x00, 0x01]);
            // Custom k8_max_battery.patch command KC_GET_BATTERY (0xA4).
            send_and_read(h, ev, "KC_GET_BATTERY 0xA4", out_len, in_len, &[0x00, 0xA4]);
            // Alternate without leading 0x00 report ID in case device uses numbered reports.
            send_and_read(h, ev, "KC_GET_BATTERY 0xA4 (no 0x00)", out_len, in_len, &[0xA4]);
        }

        unsafe { CloseHandle(h) };
    }
    unsafe { CloseHandle(ev) };
}

fn listen_g6(entries: &[HidEntry], seconds: u64) {
    println!("\n=== Passive Listen on 3434:D05A 0xFFC1 ({seconds}s) ===");
    println!("  Press each of the 3 profile puck keys now while this runs...");
    let Some(e) = entries
        .iter()
        .find(|e| e.pid == G6_HE_DONGLE_PID && e.usage_page == 0xFFC1)
    else {
        println!("  No 3434:D05A 0xFFC1 interface found.");
        return;
    };

    let h = match open_hid(&e.path, GENERIC_READ, true) {
        Ok(h) => h,
        Err(err) => {
            println!("  OPEN ERR: win32={err}");
            return;
        }
    };
    let ev = unsafe { CreateEventW(null(), 1, 0, null()) };
    let start = Instant::now();
    let deadline = start + Duration::from_secs(seconds);
    let mut count = 0usize;

    while Instant::now() < deadline {
        match overlapped_read(h, ev, e.in_len as usize, 250) {
            Ok(Some(r)) => {
                count += 1;
                println!(
                    "  [+{:>6.3}s] ({}B) {}",
                    start.elapsed().as_secs_f32(),
                    r.len(),
                    fmt_hex(&r)
                );
            }
            Ok(None) => {}
            Err(err) => {
                println!("  READ ERR: win32={err}");
                break;
            }
        }
    }

    println!("  Done. Received {count} unsolicited report(s).");
    unsafe {
        CloseHandle(ev);
        CloseHandle(h);
    }
}

fn print_enum(entries: &[HidEntry]) {
    println!("=== Keychron HID Interfaces (VID 0x3434) ===");
    if entries.is_empty() {
        println!("  (none found)");
    }
    for e in entries {
        println!(
            "  {:04X}:{:04X} rev={:04X} UP={:04X} U={:04X} in={} out={} feat={} | {} - {}",
            e.vid, e.pid, e.version, e.usage_page, e.usage, e.in_len, e.out_len, e.feat_len, e.manufacturer, e.product
        );
        println!("    path={}", e.path);
    }
}

fn main() {
    let args: Vec<String> = env::args().skip(1).collect();
    let mode = args.first().map(String::as_str).unwrap_or("--enum");
    let entries = enumerate_keychron_hid();

    match mode {
        "--enum" => {
            print_enum(&entries);
            enumerate_bt_pnp();
        }
        "--g6" => probe_g6(&entries),
        "--k8" => probe_k8(&entries),
        "--listen" => {
            let secs = args
                .get(1)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(15);
            listen_g6(&entries, secs);
        }
        "--all" => {
            print_enum(&entries);
            enumerate_bt_pnp();
            probe_g6(&entries);
            probe_k8(&entries);
        }
        other => {
            eprintln!("Unknown flag: {other}. Use --enum | --g6 | --k8 | --listen [secs] | --all");
            std::process::exit(2);
        }
    }
}
