use std::fs::OpenOptions;
use std::io::Write;
use std::path::PathBuf;
use std::ptr;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use anyhow::Result;
use chrono::{DateTime, Local, Utc};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_STOP, SERVICE_CONTROL_STOP, SERVICE_RUNNING,
    SERVICE_START_PENDING, SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING,
    SERVICE_STOPPED, SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
    StartServiceCtrlDispatcherW,
};
use windows_sys::Win32::System::Threading::SetEvent;

use crate::collector::SnapshotCollector;
use crate::collector::win32::to_wide_null;
use crate::config::{load_config, save_config};
use crate::ipc::{ServiceEvents, ServiceLock, WaitOutcome};
use crate::storage::SnapshotStore;

/// Options for running the background collector service.
#[derive(Debug, Clone)]
pub struct ServiceOptions {
    pub db_path: PathBuf,
    pub config_path: PathBuf,
    pub log_path: PathBuf,
    pub interval_override: Option<u64>,
    pub console_echo: bool,
}

static SCM_CTX: OnceLock<(PathBuf, PathBuf, PathBuf, Option<u64>)> = OnceLock::new();
static SCM_STOP_HANDLE: AtomicUsize = AtomicUsize::new(0);
static SCM_STATUS_HANDLE: AtomicUsize = AtomicUsize::new(0);

/// Runs the background collector loop in the current process until signaled to stop.
pub fn run_background_service(opts: ServiceOptions) -> Result<()> {
    let Some(_lock) = ServiceLock::try_acquire()? else {
        log_line(
            &opts.log_path,
            opts.console_echo,
            "Another HardDisk Watcher service instance is already running. Exiting.",
        );
        return Ok(());
    };

    let events = ServiceEvents::create()?;
    SCM_STOP_HANDLE.store(events.stop_handle() as usize, Ordering::SeqCst);

    let mut cfg = load_config(&opts.config_path);
    if let Some(secs) = opts.interval_override {
        cfg.interval_secs = secs.max(5);
        let _ = save_config(&opts.config_path, &cfg);
    } else if !opts.config_path.exists() {
        let _ = save_config(&opts.config_path, &cfg);
    }

    let mut store = SnapshotStore::open(&opts.db_path)?;
    let mut collector = SnapshotCollector::new();
    let pid = std::process::id();
    let started_at: DateTime<Utc> = Utc::now();

    log_line(
        &opts.log_path,
        opts.console_echo,
        &format!(
            "Service started (PID={pid}, interval={}s, db={})",
            cfg.interval_secs,
            opts.db_path.display()
        ),
    );

    let mut is_first_capture = true;
    let mut cycle_count: u64 = 0;

    loop {
        cfg = load_config(&opts.config_path);
        let mut snap = collector.collect();
        match store.insert_snapshot(&snap) {
            Ok(id) => {
                snap.id = id;
                let _ =
                    store.update_service_heartbeat(pid, started_at, cfg.interval_secs, "running");
                cycle_count += 1;
                if cycle_count == 1 || cycle_count.is_multiple_of(10) {
                    log_line(
                        &opts.log_path,
                        opts.console_echo,
                        &format!(
                            "Captured snapshot #{id} ({} drives, {} procs, ΔW={:.2} MB, ΔR={:.2} MB)",
                            snap.drives.len(),
                            snap.processes.len(),
                            snap.total_delta_write_bytes as f64 / (1024.0 * 1024.0),
                            snap.total_delta_read_bytes as f64 / (1024.0 * 1024.0),
                        ),
                    );
                }
                // Prune old snapshots once per ~hour (60 cycles)
                if cycle_count.is_multiple_of(60) {
                    let _ = store.prune_older_than_days(cfg.retention_days);
                }
            }
            Err(e) => {
                log_line(
                    &opts.log_path,
                    opts.console_echo,
                    &format!("Error storing snapshot: {e}"),
                );
            }
        }

        let wait_secs = if is_first_capture {
            is_first_capture = false;
            3
        } else {
            cfg.interval_secs.max(5)
        };
        let timeout_ms = (wait_secs.saturating_mul(1000)).min(u32::MAX as u64 - 1) as u32;

        match events.wait(timeout_ms) {
            WaitOutcome::Stop => {
                let _ =
                    store.update_service_heartbeat(pid, started_at, cfg.interval_secs, "stopped");
                log_line(
                    &opts.log_path,
                    opts.console_echo,
                    "Stop signal received. Service shutting down cleanly.",
                );
                break;
            }
            WaitOutcome::CaptureNow => {
                log_line(
                    &opts.log_path,
                    opts.console_echo,
                    "Immediate capture requested by UI/client.",
                );
            }
            WaitOutcome::Timeout => {}
        }
    }

    Ok(())
}

/// Runs inside the Windows Service Control Manager (SCM) when registered via `sc.exe create`.
pub fn run_windows_scm_service(opts: ServiceOptions) -> Result<()> {
    let _ = SCM_CTX.set((
        opts.db_path,
        opts.config_path,
        opts.log_path,
        opts.interval_override,
    ));

    let svc_name = to_wide_null("HardDiskWatcherService");
    let table = [
        SERVICE_TABLE_ENTRYW {
            lpServiceName: svc_name.as_ptr() as *mut u16,
            lpServiceProc: Some(scm_service_main),
        },
        SERVICE_TABLE_ENTRYW {
            lpServiceName: ptr::null_mut(),
            lpServiceProc: None,
        },
    ];

    // SAFETY: valid null-terminated SERVICE_TABLE_ENTRYW array.
    let ok = unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) };
    if ok == 0 {
        anyhow::bail!("StartServiceCtrlDispatcherW failed (must be started by Windows SCM)");
    }
    Ok(())
}

unsafe extern "system" fn scm_service_main(_argc: u32, _argv: *mut *mut u16) {
    let svc_name = to_wide_null("HardDiskWatcherService");
    // SAFETY: registers the SCM control handler for this service.
    let status_handle =
        unsafe { RegisterServiceCtrlHandlerExW(svc_name.as_ptr(), Some(scm_handler), ptr::null()) };
    if status_handle.is_null() {
        return;
    }
    SCM_STATUS_HANDLE.store(status_handle as usize, Ordering::SeqCst);

    set_scm_state(status_handle, SERVICE_START_PENDING, 0);
    set_scm_state(status_handle, SERVICE_RUNNING, SERVICE_ACCEPT_STOP);

    if let Some((db_path, config_path, log_path, interval_override)) = SCM_CTX.get() {
        let _ = run_background_service(ServiceOptions {
            db_path: db_path.clone(),
            config_path: config_path.clone(),
            log_path: log_path.clone(),
            interval_override: *interval_override,
            console_echo: false,
        });
    }

    set_scm_state(status_handle, SERVICE_STOPPED, 0);
}

unsafe extern "system" fn scm_handler(
    control: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    if control == SERVICE_CONTROL_STOP {
        let sh = SCM_STATUS_HANDLE.load(Ordering::SeqCst) as SERVICE_STATUS_HANDLE;
        if !sh.is_null() {
            set_scm_state(sh, SERVICE_STOP_PENDING, 0);
        }
        let stop_h = SCM_STOP_HANDLE.load(Ordering::SeqCst) as HANDLE;
        if !stop_h.is_null() {
            // SAFETY: valid event handle stored while service is running.
            unsafe {
                SetEvent(stop_h);
            }
        }
    }
    0
}

fn set_scm_state(handle: SERVICE_STATUS_HANDLE, state: u32, accepted: u32) {
    let status = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accepted,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 2000,
    };
    // SAFETY: valid `SERVICE_STATUS_HANDLE` and initialized `SERVICE_STATUS`.
    unsafe {
        SetServiceStatus(handle, &status);
    }
}

fn log_line(log_path: &PathBuf, console_echo: bool, msg: &str) {
    let ts = Local::now().format("%Y-%m-%d %H:%M:%S");
    let line = format!("[{ts}] {msg}");
    if console_echo {
        println!("{line}");
    }
    if let Some(parent) = log_path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(log_path) {
        let _ = writeln!(file, "{line}");
    }
}
