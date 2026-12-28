use std::collections::HashMap;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo, SetupDiGetClassDevsW,
    SetupDiGetDeviceInstanceIdW, SetupDiGetDevicePropertyW, DIGCF_ALLCLASSES, DIGCF_PRESENT,
    HDEVINFO, SP_DEVINFO_DATA,
};
use windows_sys::Win32::Devices::Properties::{
    DEVPKEY_Device_ContainerId, DEVPKEY_Device_FriendlyName, DEVPKEY_NAME, DEVPROPKEY,
    DEVPROPTYPE, DEVPROP_TYPE_BOOLEAN, DEVPROP_TYPE_BYTE, DEVPROP_TYPE_GUID, DEVPROP_TYPE_STRING,
    DEVPROP_TYPE_STRING_LIST,
};
use windows_sys::Win32::Foundation::{GetLastError, ERROR_INSUFFICIENT_BUFFER};

use crate::hid::from_wide_nul;
use crate::model::DeviceGlyph;

const PKEY_IS_CONNECTED: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x83da6326_97a6_4088_9453_a1923f573b29),
    pid: 15,
};
const PKEY_BATTERY_PCT: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x104ea319_6ee2_4701_bd47_8ddbf425bbe5),
    pid: 2,
};
const PKEY_CONTAINER_CATEGORY: DEVPROPKEY = DEVPROPKEY {
    fmtid: GUID::from_u128(0x78c34fc8_104a_4aca_9ea4_524d52996e57),
    pid: 90,
};

#[derive(Clone, Debug)]
pub struct ConnectedBtDevice {
    pub container_id: String,
    pub instance_id: String,
    pub name: String,
    pub battery: Option<u8>,
    pub glyph: DeviceGlyph,
}

#[derive(Default)]
struct ContainerAgg {
    connected: bool,
    primary_instance: String,
    name: Option<String>,
    battery: Option<u8>,
    categories: Vec<String>,
    is_audio_hfp: bool,
}

fn get_prop_raw(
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
    if unsafe { GetLastError() } != ERROR_INSUFFICIENT_BUFFER || req_len == 0 {
        return None;
    }
    let mut buf = vec![0u8; req_len as usize];
    if unsafe {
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
    } == 0
    {
        return None;
    }
    buf.truncate(req_len as usize);
    Some((prop_type, buf))
}

fn prop_string(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = get_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_STRING {
        return None;
    }
    let u16s: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let s = from_wide_nul(&u16s);
    if s.is_empty() { None } else { Some(s) }
}

fn prop_string_list(
    dev_info: HDEVINFO,
    dev_data: &SP_DEVINFO_DATA,
    key: &DEVPROPKEY,
) -> Vec<String> {
    let Some((ty, buf)) = get_prop_raw(dev_info, dev_data, key) else {
        return Vec::new();
    };
    if ty != DEVPROP_TYPE_STRING_LIST {
        return Vec::new();
    }
    let u16s: Vec<u16> = buf
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    u16s.split(|&c| c == 0)
        .filter(|s| !s.is_empty())
        .map(String::from_utf16_lossy)
        .collect()
}

fn prop_bool(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<bool> {
    let (ty, buf) = get_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_BOOLEAN || buf.is_empty() {
        return None;
    }
    Some(buf[0] != 0)
}

fn prop_u8(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<u8> {
    let (ty, buf) = get_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_BYTE || buf.is_empty() {
        return None;
    }
    Some(buf[0])
}

fn prop_guid(dev_info: HDEVINFO, dev_data: &SP_DEVINFO_DATA, key: &DEVPROPKEY) -> Option<String> {
    let (ty, buf) = get_prop_raw(dev_info, dev_data, key)?;
    if ty != DEVPROP_TYPE_GUID || buf.len() < 16 {
        return None;
    }
    let d1 = u32::from_le_bytes(buf[0..4].try_into().ok()?);
    let d2 = u16::from_le_bytes(buf[4..6].try_into().ok()?);
    let d3 = u16::from_le_bytes(buf[6..8].try_into().ok()?);
    let d4 = &buf[8..16];
    Some(format!(
        "{d1:08x}-{d2:04x}-{d3:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]
    ))
}

fn classify_glyph(name: &str, categories: &[String], is_audio_hfp: bool) -> DeviceGlyph {
    let cats = categories.join(" ").to_ascii_lowercase();
    let n = name.to_ascii_lowercase();
    if cats.contains("mouse") || n.contains("mouse") || n.contains("g6 he") {
        DeviceGlyph::Mouse
    } else if cats.contains("keyboard") || n.contains("keyboard") || n.contains("k8 max") {
        DeviceGlyph::Keyboard
    } else if cats.contains("gamecontroller")
        || cats.contains("gaming")
        || n.contains("controller")
        || n.contains("gamepad")
        || n.contains("xbox")
        || n.contains("dualsense")
        || n.contains("dualshock")
    {
        DeviceGlyph::Gamepad
    } else if n.contains("buds")
        || n.contains("earbud")
        || n.contains("airpod")
        || n.contains("tws")
        || n.contains("freebud")
        || n.contains("cosmobud")
        || n.contains("galaxy bud")
        || n.contains("ear ")
    {
        DeviceGlyph::Earbuds
    } else if is_audio_hfp
        || cats.contains("audio")
        || cats.contains("headset")
        || cats.contains("headphone")
        || n.contains("wh-")
        || n.contains("whch")
        || n.contains("ch520")
        || n.contains("headset")
        || n.contains("headphone")
        || n.contains("speaker")
        || n.contains("zeb-duke")
        || n.contains("sony")
    {
        DeviceGlyph::Headphones
    } else {
        DeviceGlyph::GenericBt
    }
}

pub fn scan_connected_bt_devices() -> Vec<ConnectedBtDevice> {
    let dev_info: HDEVINFO = unsafe {
        SetupDiGetClassDevsW(
            null(),
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_ALLCLASSES,
        )
    };
    if dev_info == -1 {
        return Vec::new();
    }

    let mut by_container: HashMap<String, ContainerAgg> = HashMap::new();
    let mut id_buf = vec![0u16; 512];
    let mut idx = 0u32;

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
        if !upper.starts_with("BTHENUM\\") && !upper.starts_with("BTHLE") {
            continue;
        }
        // Skip noisy non-battery BT service nodes (COM/AVRCP/GATT meta) to keep PnP scans fast.
        if upper.contains("00001101-")
            || upper.contains("0000110C-")
            || upper.contains("0000110E-")
            || upper.contains("00001800-")
            || upper.contains("00001801-")
            || upper.contains("0000180A-")
        {
            continue;
        }
        let Some(container_id) = prop_guid(dev_info, &dev_data, &DEVPKEY_Device_ContainerId) else {
            continue;
        };

        let agg = by_container.entry(container_id).or_default();
        let is_parent = upper.starts_with("BTHENUM\\DEV_") || upper.starts_with("BTHLE\\DEV_");
        if is_parent {
            agg.primary_instance = instance_id.clone();
            if prop_bool(dev_info, &dev_data, &PKEY_IS_CONNECTED) == Some(true) {
                agg.connected = true;
            }
            if let Some(name) = prop_string(dev_info, &dev_data, &DEVPKEY_Device_FriendlyName)
                .or_else(|| prop_string(dev_info, &dev_data, &DEVPKEY_NAME))
            {
                agg.name = Some(name);
            }
            let cats = prop_string_list(dev_info, &dev_data, &PKEY_CONTAINER_CATEGORY);
            if !cats.is_empty() {
                agg.categories = cats;
            }
        }
        if upper.contains("0000111E-0000-1000-8000-00805F9B34FB") {
            agg.is_audio_hfp = true;
        }
        if let Some(b) = prop_u8(dev_info, &dev_data, &PKEY_BATTERY_PCT) {
            if b <= 100 {
                agg.battery = Some(b);
            }
        }
    }

    unsafe { SetupDiDestroyDeviceInfoList(dev_info) };

    let mut out = Vec::new();
    for (container_id, agg) in by_container {
        if !agg.connected || agg.primary_instance.is_empty() {
            continue;
        }
        let name = agg.name.unwrap_or_else(|| "Bluetooth Device".to_string());
        let glyph = classify_glyph(&name, &agg.categories, agg.is_audio_hfp);
        out.push(ConnectedBtDevice {
            container_id,
            instance_id: agg.primary_instance,
            name,
            battery: agg.battery,
            glyph,
        });
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    out
}
