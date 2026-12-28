use std::ptr::{null, null_mut};

use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ,
};

use crate::hid::to_wide_null;

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const VALUE_NAME: &str = "KeyBatMonitor";

pub fn is_autostart_enabled() -> bool {
    let key_w = to_wide_null(RUN_KEY);
    let val_w = to_wide_null(VALUE_NAME);
    let mut hkey: HKEY = null_mut();
    let status = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_READ, &mut hkey)
    };
    if status != 0 {
        return false;
    }
    let mut len = 0u32;
    let mut ty = 0u32;
    let exists = unsafe {
        RegQueryValueExW(hkey, val_w.as_ptr(), null(), &mut ty, null_mut(), &mut len) == 0
            && ty == REG_SZ
            && len > 2
    };
    unsafe { RegCloseKey(hkey) };
    exists
}

pub fn set_autostart(enabled: bool) -> bool {
    let key_w = to_wide_null(RUN_KEY);
    let val_w = to_wide_null(VALUE_NAME);
    let mut hkey: HKEY = null_mut();
    let status = unsafe {
        RegOpenKeyExW(HKEY_CURRENT_USER, key_w.as_ptr(), 0, KEY_WRITE, &mut hkey)
    };
    if status != 0 {
        return false;
    }
    let ok = if enabled {
        let Ok(exe) = std::env::current_exe() else {
            unsafe { RegCloseKey(hkey) };
            return false;
        };
        let cmd = format!("\"{}\"", exe.display());
        let data = to_wide_null(&cmd);
        unsafe {
            RegSetValueExW(
                hkey,
                val_w.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                (data.len() * 2) as u32,
            ) == 0
        }
    } else {
        unsafe { RegDeleteValueW(hkey, val_w.as_ptr()) == 0 }
    };
    unsafe { RegCloseKey(hkey) };
    ok
}
