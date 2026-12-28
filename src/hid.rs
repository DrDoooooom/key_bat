use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Devices::DeviceAndDriverInstallation::{
    SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW,
    SetupDiGetDeviceInterfaceDetailW, DIGCF_DEVICEINTERFACE, DIGCF_PRESENT, HDEVINFO,
    SP_DEVICE_INTERFACE_DATA, SP_DEVICE_INTERFACE_DETAIL_DATA_W,
};
use windows_sys::Win32::Devices::HumanInterfaceDevice::{
    HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetHidGuid, HidD_GetPreparsedData,
    HidP_GetCaps, HIDD_ATTRIBUTES, HIDP_CAPS, HIDP_STATUS_SUCCESS, PHIDP_PREPARSED_DATA,
};
use windows_sys::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_IO_PENDING, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_OVERLAPPED, FILE_SHARE_READ, FILE_SHARE_WRITE,
    OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows_sys::Win32::System::Threading::{ResetEvent, WaitForSingleObject};

pub const GENERIC_READ: u32 = 0x8000_0000;
pub const GENERIC_WRITE: u32 = 0x4000_0000;

#[derive(Clone, Debug)]
pub struct HidDeviceInfo {
    pub path: String,
    pub pid: u16,
    pub usage_page: u16,
    pub in_len: u16,
    pub out_len: u16,
}

pub fn to_wide_null(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide_nul(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

pub struct OwnedHandle(pub HANDLE);

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            unsafe { CloseHandle(self.0) };
        }
    }
}

pub fn open_hid(path: &str, access: u32, overlapped: bool) -> Option<OwnedHandle> {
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
        None
    } else {
        Some(OwnedHandle(h))
    }
}

pub fn enumerate_hid_by_vid(target_vid: u16) -> Vec<HidDeviceInfo> {
    let mut results = Vec::new();
    let mut hid_guid: GUID = unsafe { zeroed() };
    unsafe { HidD_GetHidGuid(&mut hid_guid) };

    let dev_info: HDEVINFO = unsafe {
        SetupDiGetClassDevsW(
            &hid_guid,
            null(),
            null_mut(),
            DIGCF_PRESENT | DIGCF_DEVICEINTERFACE,
        )
    };
    if dev_info == -1 {
        return results;
    }

    let vid_needle = format!("vid_{target_vid:04x}");
    let mut idx = 0u32;
    loop {
        let mut if_data: SP_DEVICE_INTERFACE_DATA = unsafe { zeroed() };
        if_data.cbSize = size_of::<SP_DEVICE_INTERFACE_DATA>() as u32;
        if unsafe {
            SetupDiEnumDeviceInterfaces(dev_info, null(), &hid_guid, idx, &mut if_data)
        } == 0
        {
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
        if unsafe {
            SetupDiGetDeviceInterfaceDetailW(
                dev_info,
                &if_data,
                detail_ptr,
                req_len,
                null_mut(),
                null_mut(),
            )
        } == 0
        {
            continue;
        }

        let path_ptr = unsafe { (*detail_ptr).DevicePath.as_ptr() };
        let path_offset =
            unsafe { path_ptr.offset_from(detail_buf.as_ptr() as *const u16) } as usize;
        let total_u16 = detail_buf.len() / 2;
        let path_slice =
            unsafe { std::slice::from_raw_parts(path_ptr, total_u16.saturating_sub(path_offset)) };
        let path = from_wide_nul(path_slice);

        if !path.to_ascii_lowercase().contains(&vid_needle) {
            continue;
        }

        let Some(h) = open_hid(&path, 0, false) else {
            continue;
        };

        let mut attrs: HIDD_ATTRIBUTES = unsafe { zeroed() };
        attrs.Size = size_of::<HIDD_ATTRIBUTES>() as u32;
        if unsafe { HidD_GetAttributes(h.0, &mut attrs) } == 0 || attrs.VendorID != target_vid {
            continue;
        }

        let mut preparsed: PHIDP_PREPARSED_DATA = 0;
        let mut caps: HIDP_CAPS = unsafe { zeroed() };
        if unsafe { HidD_GetPreparsedData(h.0, &mut preparsed) } != 0 {
            let status = unsafe { HidP_GetCaps(preparsed, &mut caps) };
            unsafe { HidD_FreePreparsedData(preparsed) };
            if status != HIDP_STATUS_SUCCESS {
                continue;
            }
        } else {
            continue;
        }

        results.push(HidDeviceInfo {
            path,
            pid: attrs.ProductID,
            usage_page: caps.UsagePage,
            in_len: caps.InputReportByteLength,
            out_len: caps.OutputReportByteLength,
        });
    }

    unsafe { SetupDiDestroyDeviceInfoList(dev_info) };
    let _ = null::<c_void>();
    results
}

pub fn overlapped_write(h: HANDLE, ev: HANDLE, data: &[u8], timeout_ms: u32) -> bool {
    let mut ov: OVERLAPPED = unsafe { zeroed() };
    ov.hEvent = ev;
    unsafe { ResetEvent(ev) };

    let mut written = 0u32;
    let ok = unsafe { WriteFile(h, data.as_ptr(), data.len() as u32, &mut written, &mut ov) };
    if ok != 0 {
        return true;
    }
    if unsafe { GetLastError() } != ERROR_IO_PENDING {
        return false;
    }
    if unsafe { WaitForSingleObject(ev, timeout_ms) } == WAIT_OBJECT_0 {
        unsafe { GetOverlappedResult(h, &ov, &mut written, 0) != 0 }
    } else {
        unsafe {
            CancelIoEx(h, &ov);
            let mut dummy = 0u32;
            GetOverlappedResult(h, &ov, &mut dummy, 1);
        }
        false
    }
}

pub fn overlapped_read(h: HANDLE, ev: HANDLE, len: usize, timeout_ms: u32) -> Result<Option<Vec<u8>>, u32> {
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
    if unsafe { WaitForSingleObject(ev, timeout_ms) } == WAIT_OBJECT_0 {
        if unsafe { GetOverlappedResult(h, &ov, &mut read, 0) } == 0 {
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
