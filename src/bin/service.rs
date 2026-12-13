#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::time::Duration;

use anyhow::Result;
use harddisk_watcher::collector::SnapshotCollector;
use harddisk_watcher::config::{default_config_path, default_db_path, default_log_path};
use harddisk_watcher::ipc::{
    attach_parent_console, disable_windows_startup, enable_windows_startup, is_service_running,
    is_startup_enabled, signal_capture_now, signal_stop_service,
};
use harddisk_watcher::models::{format_bytes_iec, format_capacity_si};
use harddisk_watcher::service_runner::{
    ServiceOptions, run_background_service, run_windows_scm_service,
};
use harddisk_watcher::storage::SnapshotStore;

enum Action {
    RunDaemon,
    RunConsole,
    RunWindowsScm,
    InstallStartup,
    UninstallStartup,
    Status,
    Stop,
    CaptureNow,
    Once,
    ExportCsv(PathBuf),
    Help,
}

struct Cli {
    action: Action,
    db_path: PathBuf,
    config_path: PathBuf,
    log_path: PathBuf,
    interval_override: Option<u64>,
}

fn parse_args() -> Cli {
    let mut args = std::env::args().skip(1);
    let mut cli = Cli {
        action: Action::RunDaemon,
        db_path: default_db_path(),
        config_path: default_config_path(),
        log_path: default_log_path(),
        interval_override: None,
    };

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--console" => cli.action = Action::RunConsole,
            "--windows-service" => cli.action = Action::RunWindowsScm,
            "--install-startup" => cli.action = Action::InstallStartup,
            "--uninstall-startup" => cli.action = Action::UninstallStartup,
            "--status" => cli.action = Action::Status,
            "--stop" => cli.action = Action::Stop,
            "--capture-now" => cli.action = Action::CaptureNow,
            "--once" => cli.action = Action::Once,
            "--help" | "-h" => cli.action = Action::Help,
            "--interval" => {
                if let Some(v) = args.next()
                    && let Ok(secs) = v.parse::<u64>()
                {
                    cli.interval_override = Some(secs.max(5));
                }
            }
            "--db" => {
                if let Some(v) = args.next() {
                    let p = PathBuf::from(v);
                    if let Some(parent) = p.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        cli.config_path = parent.join("config.json");
                        cli.log_path = parent.join("service.log");
                    }
                    cli.db_path = p;
                }
            }
            "--export-csv" => {
                if let Some(v) = args.next() {
                    cli.action = Action::ExportCsv(PathBuf::from(v));
                }
            }
            _ => {}
        }
    }
    cli
}

fn main() -> Result<()> {
    let cli = parse_args();

    if !matches!(cli.action, Action::RunDaemon | Action::RunWindowsScm) {
        attach_parent_console();
    }

    match cli.action {
        Action::Help => {
            println!(
                "HardDisk Watcher Background Service\n\
                 Usage: harddisk-watcher-service [OPTIONS]\n\
                   (no flags)            Run silently in the background (for Windows Startup)\n\
                   --console             Run in foreground with live terminal logs\n\
                   --windows-service     Run under Windows Service Control Manager (SCM)\n\
                   --install-startup     Register service to auto-start on Windows login\n\
                   --uninstall-startup   Remove service from Windows login startup\n\
                   --status              Print service status, startup state, and DB stats\n\
                   --capture-now         Trigger an immediate snapshot on the running service\n\
                   --stop                Gracefully stop the running background service\n\
                   --once                Take a single snapshot and exit\n\
                   --interval <SECS>     Override snapshot interval in seconds (default: 60)\n\
                   --db <PATH>           Custom SQLite database path\n\
                   --export-csv <PATH>   Export stored telemetry to CSV and exit"
            );
            Ok(())
        }
        Action::InstallStartup => {
            let exe = std::env::current_exe()?;
            enable_windows_startup(&exe, Some(&cli.db_path))?;
            println!(
                "Enabled Windows Startup for: {}\nShared DB path: {}",
                exe.display(),
                cli.db_path.display()
            );
            Ok(())
        }
        Action::UninstallStartup => {
            disable_windows_startup()?;
            println!("Removed HardDisk Watcher from Windows Startup.");
            Ok(())
        }
        Action::Status => {
            let running = is_service_running();
            let startup = is_startup_enabled();
            println!("Service running : {}", if running { "YES" } else { "NO" });
            println!(
                "Windows startup : {}",
                if startup { "ENABLED" } else { "DISABLED" }
            );
            println!("Database path   : {}", cli.db_path.display());
            if cli.db_path.exists() {
                let store = SnapshotStore::open(&cli.db_path)?;
                let count = store.snapshot_count()?;
                println!("Stored snapshots: {count}");
                if let Some(hb) = store.read_service_heartbeat()? {
                    println!(
                        "Last heartbeat  : {} (PID {}, interval {}s, state={})",
                        hb.last_heartbeat.format("%Y-%m-%d %H:%M:%S UTC"),
                        hb.pid,
                        hb.interval_secs,
                        hb.state
                    );
                }
            }
            Ok(())
        }
        Action::Stop => {
            if signal_stop_service() {
                println!("Sent stop signal to HardDisk Watcher service.");
            } else {
                println!("HardDisk Watcher service is not running.");
            }
            Ok(())
        }
        Action::CaptureNow => {
            if signal_capture_now() {
                println!("Triggered immediate snapshot on running service.");
            } else {
                println!("HardDisk Watcher service is not running.");
            }
            Ok(())
        }
        Action::ExportCsv(csv_path) => {
            let store = SnapshotStore::open(&cli.db_path)?;
            let rows = store.export_csv(&csv_path)?;
            println!("Exported {rows} rows to {}", csv_path.display());
            Ok(())
        }
        Action::Once => {
            let mut store = SnapshotStore::open(&cli.db_path)?;
            let mut collector = SnapshotCollector::new();
            let _baseline = collector.collect();
            std::thread::sleep(Duration::from_secs(1));
            let mut snap = collector.collect();
            let id = store.insert_snapshot(&snap)?;
            snap.id = id;
            println!(
                "Snapshot #{id} saved to {} ({} drives, {} processes)",
                cli.db_path.display(),
                snap.drives.len(),
                snap.processes.len()
            );
            for d in &snap.drives {
                println!(
                    "  Drive {}: [{}] {} ({}) | {} | Health: {}% | Temp: {}°C | Reads: {} | Writes: {}",
                    d.disk_index,
                    d.drive_letters.join(","),
                    d.model,
                    format_capacity_si(d.capacity_bytes),
                    d.bus_type.label(),
                    d.health_percent
                        .map(|p| p.to_string())
                        .unwrap_or_else(|| "?".into()),
                    d.temperature_c
                        .map(|t| t.to_string())
                        .unwrap_or_else(|| "?".into()),
                    d.smart_read_bytes
                        .map(format_bytes_iec)
                        .unwrap_or_else(|| "-".into()),
                    d.smart_write_bytes
                        .map(format_bytes_iec)
                        .unwrap_or_else(|| "-".into()),
                );
            }
            Ok(())
        }
        Action::RunWindowsScm => run_windows_scm_service(ServiceOptions {
            db_path: cli.db_path,
            config_path: cli.config_path,
            log_path: cli.log_path,
            interval_override: cli.interval_override,
            console_echo: false,
        }),
        Action::RunDaemon => run_background_service(ServiceOptions {
            db_path: cli.db_path,
            config_path: cli.config_path,
            log_path: cli.log_path,
            interval_override: cli.interval_override,
            console_echo: false,
        }),
        Action::RunConsole => run_background_service(ServiceOptions {
            db_path: cli.db_path,
            config_path: cli.config_path,
            log_path: cli.log_path,
            interval_override: cli.interval_override,
            console_echo: true,
        }),
    }
}
