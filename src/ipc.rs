use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr;

use anyhow::{Result, bail};
use windows_sys::Win32::Foundation::{
    CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, WAIT_OBJECT_0,
};
use windows_sys::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
use windows_sys::Win32::System::Registry::{
    HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_SZ, RegCloseKey, RegDeleteValueW,
    RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateMutexW, EVENT_MODIFY_STATE, OpenEventW, OpenMutexW, ResetEvent, SetEvent,
    WaitForMultipleObjects,
};

use crate::collector::win32::to_wide_null;

const MUTEX_NAME: &str = r"Local\HardDiskWatcherServiceMutex";
const CAPTURE_EVENT_NAME: &str = r"Local\HardDiskWatcherCaptureNow";
const STOP_EVENT_NAME: &str = r"Local\HardDiskWatcherStopService";
const RUN_SUBKEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const STARTUP_VALUE_NAME: &str = "HardDiskWatcherService";
const SYNCHRONIZE: u32 = 0x0010_0000;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const DETACHED_PROCESS: u32 = 0x0000_0008;

/// RAII single-instance mutex held by the running background service.
pub struct ServiceLock {
    handle: HANDLE,
}

impl ServiceLock {
    /// Tries to acquire the single-instance service mutex. Returns `Ok(None)` if another instance is already running.
    pub fn try_acquire() -> Result<Option<Self>> {
        let wide = to_wide_null(MUTEX_NAME);
        // SAFETY: `wide` is NUL-terminated.
        let handle = unsafe { CreateMutexW(ptr::null(), 1, wide.as_ptr()) };
        if handle.is_null() {
            bail!("CreateMutexW failed");
        }
        // SAFETY: immediate check after `CreateMutexW`.
        let err = unsafe { GetLastError() };
        if err == ERROR_ALREADY_EXISTS {
            // SAFETY: handle is valid and not owned exclusively.
            unsafe {
                CloseHandle(handle);
            }
            return Ok(None);
        }
        Ok(Some(Self { handle }))
    }
}

impl Drop for ServiceLock {
    fn drop(&mut self) {
        if !self.handle.is_null() {
            // SAFETY: owned mutex handle.
            unsafe {
                CloseHandle(self.handle);
            }
        }
    }
}

/// Checks whether `harddisk-watcher-service` is currently running by probing its named mutex.
pub fn is_service_running() -> bool {
    let wide = to_wide_null(MUTEX_NAME);
    // SAFETY: `wide` is NUL-terminated.
    let handle = unsafe { OpenMutexW(SYNCHRONIZE, 0, wide.as_ptr()) };
    if handle.is_null() {
        false
    } else {
        // SAFETY: valid handle returned by `OpenMutexW`.
        unsafe {
            CloseHandle(handle);
        }
        true
    }
}

/// Owned Win32 named auto/manual-reset event pair created by the background service.
pub struct ServiceEvents {
    capture: HANDLE,
    stop: HANDLE,
}

impl ServiceEvents {
    pub fn create() -> Result<Self> {
        let cap_wide = to_wide_null(CAPTURE_EVENT_NAME);
        let stop_wide = to_wide_null(STOP_EVENT_NAME);
        // SAFETY: NUL-terminated wide event names.
        let capture = unsafe { CreateEventW(ptr::null(), 0, 0, cap_wide.as_ptr()) };
        let stop = unsafe { CreateEventW(ptr::null(), 1, 0, stop_wide.as_ptr()) };
        if capture.is_null() || stop.is_null() {
            if !capture.is_null() {
                unsafe { CloseHandle(capture) };
            }
            if !stop.is_null() {
                unsafe { CloseHandle(stop) };
            }
            bail!("Failed to create Win32 service IPC events");
        }
        Ok(Self { capture, stop })
    }

    pub fn stop_handle(&self) -> HANDLE {
        self.stop
    }

    /// Waits up to `timeout_ms` for either CaptureNow or StopService.
    pub fn wait(&self, timeout_ms: u32) -> WaitOutcome {
        let handles = [self.stop, self.capture];
        // SAFETY: both handles are valid non-null event handles owned by `self`.
        let res = unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) };
        if res == WAIT_OBJECT_0 {
            WaitOutcome::Stop
        } else if res == WAIT_OBJECT_0 + 1 {
            // SAFETY: valid event handle.
            unsafe {
                ResetEvent(self.capture);
            }
            WaitOutcome::CaptureNow
        } else {
            WaitOutcome::Timeout
        }
    }
}

impl Drop for ServiceEvents {
    fn drop(&mut self) {
        unsafe {
            if !self.capture.is_null() {
                CloseHandle(self.capture);
            }
            if !self.stop.is_null() {
                CloseHandle(self.stop);
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WaitOutcome {
    Timeout,
    CaptureNow,
    Stop,
}

/// Signals the running background service to wake up, reload config, and take an immediate snapshot.
pub fn signal_capture_now() -> bool {
    signal_named_event(CAPTURE_EVENT_NAME)
}

/// Signals the running background service to shut down gracefully.
pub fn signal_stop_service() -> bool {
    signal_named_event(STOP_EVENT_NAME)
}

fn signal_named_event(name: &str) -> bool {
    let wide = to_wide_null(name);
    // SAFETY: NUL-terminated wide string.
    let h = unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, wide.as_ptr()) };
    if h.is_null() {
        return false;
    }
    // SAFETY: valid handle with `EVENT_MODIFY_STATE`.
    let ok = unsafe { SetEvent(h) } != 0;
    unsafe {
        CloseHandle(h);
    }
    ok
}

/// Resolves the path to `harddisk-watcher-service.exe` next to the current executable.
pub fn find_service_exe() -> Option<PathBuf> {
    let cur = std::env::current_exe().ok()?;
    let dir = cur.parent()?;
    let candidate = dir.join("harddisk-watcher-service.exe");
    if candidate.exists() {
        Some(candidate)
    } else {
        None
    }
}

/// Spawns `harddisk-watcher-service.exe` completely detached in the background with no console window.
pub fn spawn_background_service(db_path: Option<&Path>) -> Result<()> {
    if is_service_running() {
        return Ok(());
    }
    let exe = find_service_exe().ok_or_else(|| {
        anyhow::anyhow!("Could not find harddisk-watcher-service.exe next to the UI executable")
    })?;

    let mut cmd = Command::new(&exe);
    if let Some(db) = db_path {
        cmd.arg("--db").arg(db);
    }
    cmd.creation_flags(CREATE_NO_WINDOW | DETACHED_PROCESS);
    cmd.spawn()?;
    Ok(())
}

/// Checks if Windows Startup (`HKCU\...\Run\HardDiskWatcherService`) is enabled.
pub fn is_startup_enabled() -> bool {
    let subkey = to_wide_null(RUN_SUBKEY);
    let val_name = to_wide_null(STARTUP_VALUE_NAME);
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: valid pointers for RegOpenKeyExW.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) };
    if rc != 0 {
        return false;
    }

    let mut size: u32 = 0;
    // SAFETY: valid open HKEY.
    let q = unsafe {
        RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            &mut size,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    q == 0 && size > 0
}

/// Registers `harddisk-watcher-service.exe` in `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
pub fn enable_windows_startup(service_exe: &Path, db_path: Option<&Path>) -> Result<()> {
    let abs_exe = std::fs::canonicalize(service_exe).unwrap_or_else(|_| service_exe.to_path_buf());
    // Strip Windows extended-length prefix `\\?\` if canonicalize added it so Shell/Run executes cleanly.
    let exe_str = abs_exe
        .to_string_lossy()
        .trim_start_matches(r"\\?\")
        .to_string();

    let command_line = match db_path {
        Some(db) => {
            let db_str = db.to_string_lossy().trim_start_matches(r"\\?\").to_string();
            format!("\"{exe_str}\" --db \"{db_str}\"")
        }
        None => format!("\"{exe_str}\""),
    };

    let subkey = to_wide_null(RUN_SUBKEY);
    let val_name = to_wide_null(STARTUP_VALUE_NAME);
    let val_data = to_wide_null(&command_line);

    let mut hkey: HKEY = ptr::null_mut();
    // SAFETY: valid pointers for RegOpenKeyExW.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if rc != 0 {
        bail!("RegOpenKeyExW failed with error {rc}");
    }

    let byte_len = (val_data.len() * 2) as u32;
    // SAFETY: `val_data` is NUL-terminated UTF-16 and `byte_len` matches its byte length.
    let set_rc = unsafe {
        RegSetValueExW(
            hkey,
            val_name.as_ptr(),
            0,
            REG_SZ,
            val_data.as_ptr().cast(),
            byte_len,
        )
    };
    unsafe {
        RegCloseKey(hkey);
    }
    if set_rc != 0 {
        bail!("RegSetValueExW failed with error {set_rc}");
    }
    Ok(())
}

/// Removes the Windows Startup registry entry if present.
pub fn disable_windows_startup() -> Result<()> {
    let subkey = to_wide_null(RUN_SUBKEY);
    let val_name = to_wide_null(STARTUP_VALUE_NAME);
    let mut hkey: HKEY = ptr::null_mut();

    // SAFETY: valid pointers for RegOpenKeyExW.
    let rc = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_WRITE, &mut hkey) };
    if rc != 0 {
        return Ok(());
    }
    // SAFETY: valid open HKEY.
    unsafe {
        RegDeleteValueW(hkey, val_name.as_ptr());
        RegCloseKey(hkey);
    }
    Ok(())
}

/// Attaches to the parent console when a `windows_subsystem = "windows"` binary is invoked with CLI flags.
pub fn attach_parent_console() {
    // SAFETY: safe Win32 call; returns 0 if no parent console exists (ignored).
    unsafe {
        AttachConsole(ATTACH_PARENT_PROCESS);
    }
}
