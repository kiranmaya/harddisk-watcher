use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::ptr;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_SHARE_READ, FILE_SHARE_WRITE, GetDiskFreeSpaceExW, GetDriveTypeW,
    GetLogicalDriveStringsW, OPEN_EXISTING,
};
use windows_sys::Win32::System::IO::DeviceIoControl;

const DRIVE_FIXED: u32 = 3;

/// RAII wrapper around a Win32 `HANDLE` that closes automatically on drop.
pub struct WinHandle(HANDLE);

impl WinHandle {
    /// Opens a Windows device or volume path (e.g. `\\.\PhysicalDrive0` or `\\.\C:`)
    /// using zero desired access (`FILE_ANY_ACCESS` metadata/query mode, no admin needed for queries).
    pub fn open_device_query(path: &str) -> Option<Self> {
        let wide = to_wide_null(path);
        // SAFETY: `wide` is null-terminated; handle is validated against `INVALID_HANDLE_VALUE` and null.
        let handle = unsafe {
            CreateFileW(
                wide.as_ptr(),
                0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                ptr::null(),
                OPEN_EXISTING,
                0,
                ptr::null_mut(),
            )
        };
        if handle.is_null() || handle == INVALID_HANDLE_VALUE {
            None
        } else {
            Some(Self(handle))
        }
    }

    /// Executes `DeviceIoControl` using a mutable buffer as both input and output,
    /// returning the number of bytes written to `out_buf` on success.
    pub fn ioctl_inout(&self, code: u32, in_buf: &[u8], out_buf: &mut [u8]) -> Option<u32> {
        let mut bytes_returned: u32 = 0;
        let in_ptr = if in_buf.is_empty() {
            ptr::null()
        } else {
            in_buf.as_ptr().cast()
        };
        // SAFETY: valid device handle, bounded input and output buffers, synchronous call (`lpOverlapped = null`).
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                in_ptr,
                in_buf.len() as u32,
                out_buf.as_mut_ptr().cast(),
                out_buf.len() as u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };
        if ok != 0 { Some(bytes_returned) } else { None }
    }

    /// Executes `DeviceIoControl` with an in-place buffer (e.g. `IOCTL_STORAGE_QUERY_PROPERTY` protocol queries).
    pub fn ioctl_shared(&self, code: u32, buf: &mut [u8]) -> Option<u32> {
        let mut bytes_returned: u32 = 0;
        // SAFETY: Win32 `DeviceIoControl` allows aliasing `lpInBuffer` and `lpOutBuffer` for synchronous query IOCTLs.
        let ok = unsafe {
            DeviceIoControl(
                self.0,
                code,
                buf.as_ptr().cast(),
                buf.len() as u32,
                buf.as_mut_ptr().cast(),
                buf.len() as u32,
                &mut bytes_returned,
                ptr::null_mut(),
            )
        };
        if ok != 0 { Some(bytes_returned) } else { None }
    }
}

impl Drop for WinHandle {
    fn drop(&mut self) {
        if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
            // SAFETY: handle is owned exclusively by `WinHandle`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

/// Converts a Rust `&str` to a NUL-terminated UTF-16 `Vec<u16>`.
pub fn to_wide_null(s: &str) -> Vec<u16> {
    OsStr::new(s)
        .encode_wide()
        .chain(std::iter::once(0))
        .collect()
}

/// Returns fixed drive root strings such as `["C:\\", "D:\\"]`.
pub fn fixed_logical_drives() -> Vec<String> {
    let mut buf = vec![0u16; 512];
    // SAFETY: `buf` is valid writable UTF-16 storage of length `buf.len()`.
    let len = unsafe { GetLogicalDriveStringsW(buf.len() as u32, buf.as_mut_ptr()) } as usize;
    if len == 0 || len > buf.len() {
        return Vec::new();
    }

    let mut result = Vec::new();
    for slice in buf[..len].split(|&c| c == 0) {
        if slice.is_empty() {
            continue;
        }
        let wide: Vec<u16> = slice.iter().copied().chain(std::iter::once(0)).collect();
        // SAFETY: `wide` is NUL-terminated.
        let drive_type = unsafe { GetDriveTypeW(wide.as_ptr()) };
        if drive_type == DRIVE_FIXED {
            result.push(String::from_utf16_lossy(slice));
        }
    }
    result
}

/// Queries total and free bytes on a volume root path like `"C:\\"`.
pub fn get_volume_space(root_path: &str) -> Option<(u64, u64)> {
    let wide = to_wide_null(root_path);
    let mut free_avail = 0u64;
    let mut total = 0u64;
    let mut total_free = 0u64;
    // SAFETY: `wide` is NUL-terminated and all out-pointers are valid mutable u64s.
    let ok =
        unsafe { GetDiskFreeSpaceExW(wide.as_ptr(), &mut free_avail, &mut total, &mut total_free) };
    if ok != 0 {
        Some((total, total_free))
    } else {
        None
    }
}

/// Extracts an ASCII NUL-terminated string from a byte slice, trimming whitespace.
pub fn read_c_ascii(bytes: &[u8], offset: usize) -> String {
    if offset == 0 || offset >= bytes.len() {
        return String::new();
    }
    let slice = &bytes[offset..];
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).trim().to_string()
}

pub fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
}

pub fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        bytes[offset],
        bytes[offset + 1],
        bytes[offset + 2],
        bytes[offset + 3],
    ])
}

pub fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
    let mut arr = [0u8; 8];
    arr.copy_from_slice(&bytes[offset..offset + 8]);
    u64::from_le_bytes(arr)
}

pub fn read_u128_le(bytes: &[u8], offset: usize) -> u128 {
    let mut arr = [0u8; 16];
    arr.copy_from_slice(&bytes[offset..offset + 16]);
    u128::from_le_bytes(arr)
}
