//! Windows 稳定 API 的文件身份查询：std 的 `volume_serial_number`/`file_index`
//! 目前是 nightly-only（`windows_by_handle` feature），因此通过 windows-sys 的
//! `GetFileInformationByHandle` 自行实现，语义与 std unstable API 一致。
#![cfg(windows)]

use std::os::windows::io::AsRawHandle;
use std::path::Path;
use windows_sys::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
};

pub fn volume_file_index(path: &Path) -> Option<(u32, u64)> {
    let file = std::fs::File::open(path).ok()?;
    let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetFileInformationByHandle(file.as_raw_handle() as _, &mut info) };
    if ok == 0 {
        return None;
    }
    let index = ((info.nFileIndexHigh as u64) << 32) | info.nFileIndexLow as u64;
    Some((info.dwVolumeSerialNumber, index))
}
