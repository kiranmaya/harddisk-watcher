use std::time::Duration;

use chrono::{Duration as ChronoDuration, Utc};
use harddisk_watcher::collector::SnapshotCollector;
use harddisk_watcher::collector::nvme::parse_nvme_health_log;
use harddisk_watcher::collector::sata::parse_sata_vendor_specific;
use harddisk_watcher::config::{WatcherConfig, load_config, save_config};
use harddisk_watcher::ipc::{
    ServiceEvents, ServiceLock, WaitOutcome, is_service_running, signal_capture_now,
    signal_stop_service,
};
use harddisk_watcher::models::{DriveTimePoint, HealthLevel};
use harddisk_watcher::storage::SnapshotStore;
use harddisk_watcher::storage::analytics::compute_wear_forecast;

#[test]
fn parses_nvme_health_log_matching_crystaldiskinfo_values() {
    let mut log = vec![0u8; 512];
    log[0] = 0; // Critical Warning
    // Composite temp = 314 K (0x013A) -> 41 C
    log[1..3].copy_from_slice(&314u16.to_le_bytes());
    log[3] = 100; // Available Spare 100%
    log[4] = 5; // Available Spare Threshold 5%
    log[5] = 30; // Percentage Used 30% -> 70% Health

    // Data Units Read = 0xAF08D17 (183_536_919 -> 87517 GiB)
    log[32..48].copy_from_slice(&0xAF08D17u128.to_le_bytes());
    // Data Units Written = 0xB8BC894 (193_710_228 -> 92369 GiB)
    log[48..64].copy_from_slice(&0xB8BC894u128.to_le_bytes());
    // Power Cycles = 0xFCF (4047)
    log[112..128].copy_from_slice(&4047u128.to_le_bytes());
    // Power On Hours = 0x3193 (12691)
    log[128..144].copy_from_slice(&12691u128.to_le_bytes());
    // Unsafe Shutdowns = 0x464 (1124)
    log[144..160].copy_from_slice(&1124u128.to_le_bytes());

    let parsed = parse_nvme_health_log(&log).expect("NVMe log should parse");
    assert_eq!(parsed.temperature_c, Some(41));
    assert_eq!(parsed.percentage_used, 30);
    assert_eq!(parsed.health_percent, 70);
    assert_eq!(parsed.available_spare_pct, 100);
    assert_eq!(parsed.power_cycles, 4047);
    assert_eq!(parsed.power_on_hours, 12691);
    assert_eq!(parsed.unsafe_shutdowns, 1124);

    let read_gib = parsed.read_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    let write_gib = parsed.write_bytes as f64 / (1024.0 * 1024.0 * 1024.0);
    assert!((read_gib - 87517.2).abs() < 1.0, "read_gib={read_gib}");
    assert!((write_gib - 92368.8).abs() < 1.0, "write_gib={write_gib}");
    assert!(parsed.attributes.len() >= 17);
}

#[test]
fn parses_sata_vendor_specific_attributes() {
    let mut vendor = vec![0u8; 512];
    // Entry 0: 0x09 Power-On Hours = 18109
    let e0 = 2;
    vendor[e0] = 0x09;
    vendor[e0 + 3] = 100;
    vendor[e0 + 4] = 100;
    vendor[e0 + 5..e0 + 9].copy_from_slice(&18109u32.to_le_bytes());

    // Entry 1: 0xC2 Temperature = 30 C
    let e1 = 2 + 12;
    vendor[e1] = 0xC2;
    vendor[e1 + 3] = 30;
    vendor[e1 + 4] = 47;
    vendor[e1 + 5] = 30;

    // Entry 2: 0xE7 SSD Life Left = 95%
    let e2 = 2 + 24;
    vendor[e2] = 0xE7;
    vendor[e2 + 3] = 95;
    vendor[e2 + 4] = 95;
    vendor[e2 + 5] = 95;

    let parsed = parse_sata_vendor_specific(&vendor, false).expect("SATA SMART should parse");
    assert_eq!(parsed.power_on_hours, Some(18109));
    assert_eq!(parsed.temperature_c, Some(30));
    assert_eq!(parsed.health_percent, Some(95));
    assert_eq!(parsed.wear_percent, Some(5));
    assert_eq!(parsed.attributes.len(), 3);
}

#[test]
fn live_collector_detects_drives_and_current_process() {
    let mut collector = SnapshotCollector::new();
    let _first = collector.collect();
    std::thread::sleep(Duration::from_millis(250));
    let second = collector.collect();

    assert!(
        !second.drives.is_empty(),
        "Expected at least one physical drive on Windows"
    );
    assert!(
        second.drives.iter().any(|d| d.health_percent.is_some()),
        "Expected SMART/NVMe health percentage on at least one drive"
    );
    assert!(
        second.drives.iter().all(|d| d.capacity_bytes > 0),
        "Expected physical capacity bytes on all detected drives"
    );

    let self_pid = std::process::id();
    assert!(
        second.processes.iter().any(|p| p.pid == self_pid),
        "Expected current test process PID {self_pid} in NtQuerySystemInformation list"
    );
    assert!(
        second.processes.len() > 20,
        "Expected running Windows processes (>20), got {}",
        second.processes.len()
    );
}

#[test]
fn sqlite_roundtrip_analytics_and_csv_export() {
    let temp_dir = std::env::temp_dir().join(format!("hdw_test_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&temp_dir);
    std::fs::create_dir_all(&temp_dir).unwrap();
    let db_path = temp_dir.join("test.db");
    let csv_path = temp_dir.join("export.csv");

    let mut collector = SnapshotCollector::new();
    let s1 = collector.collect();
    std::thread::sleep(Duration::from_millis(150));
    let s2 = collector.collect();

    let mut store = SnapshotStore::open(&db_path).unwrap();
    let id1 = store.insert_snapshot(&s1).unwrap();
    let id2 = store.insert_snapshot(&s2).unwrap();
    assert_eq!(store.snapshot_count().unwrap(), 2);

    let loaded = store
        .load_snapshot_by_id(id2)
        .unwrap()
        .expect("snapshot 2 exists");
    assert_eq!(loaded.id, id2);
    assert_eq!(loaded.drives.len(), s2.drives.len());
    assert_eq!(loaded.processes.len(), s2.processes.len());
    assert!(id2 > id1);

    let disk0 = s2.drives[0].disk_index;
    let series = store.load_drive_series(disk0, Some(24)).unwrap();
    assert_eq!(series.len(), 2);

    // Verify wear forecast computation on synthetic 2-hour window
    let now = Utc::now();
    let synth_series = vec![
        DriveTimePoint {
            snapshot_id: 1,
            timestamp: now - ChronoDuration::minutes(120),
            disk_index: disk0,
            health_percent: Some(70),
            wear_percent: Some(30),
            temperature_c: Some(41),
            smart_write_gb: Some(92369.0),
            smart_read_gb: Some(87517.0),
            delta_write_mb: 0.0,
            delta_read_mb: 0.0,
            queue_depth: 0,
        },
        DriveTimePoint {
            snapshot_id: 2,
            timestamp: now,
            disk_index: disk0,
            health_percent: Some(70),
            wear_percent: Some(30),
            temperature_c: Some(42),
            smart_write_gb: Some(92370.2),
            smart_read_gb: Some(87517.5),
            delta_write_mb: 1200.0,
            delta_read_mb: 600.0,
            queue_depth: 1,
        },
    ];
    let forecast = compute_wear_forecast(&s2.drives[0], &synth_series);
    assert!(forecast.avg_write_mb_per_min > 9.0);
    assert!(forecast.projected_gb_per_day > 10.0);
    assert_eq!(HealthLevel::from_health_pct(Some(70), 0), HealthLevel::Good);

    let csv_rows = store.export_csv(&csv_path).unwrap();
    assert!(csv_rows >= 2);
    let csv_content = std::fs::read_to_string(&csv_path).unwrap();
    assert!(csv_content.contains("snapshot_id,timestamp_utc"));

    // Verify service heartbeat & latest_snapshot_id
    assert_eq!(store.latest_snapshot_id().unwrap(), Some(id2));
    store
        .update_service_heartbeat(std::process::id(), now, 60, "running")
        .unwrap();
    let hb = store
        .read_service_heartbeat()
        .unwrap()
        .expect("heartbeat exists");
    assert_eq!(hb.pid, std::process::id());
    assert_eq!(hb.interval_secs, 60);
    assert_eq!(hb.state, "running");

    // Verify config roundtrip
    let cfg_path = temp_dir.join("config.json");
    save_config(
        &cfg_path,
        &WatcherConfig {
            interval_secs: 30,
            retention_days: 14,
        },
    )
    .unwrap();
    let loaded_cfg = load_config(&cfg_path);
    assert_eq!(loaded_cfg.interval_secs, 30);
    assert_eq!(loaded_cfg.retention_days, 14);

    drop(store);
    let _ = std::fs::remove_dir_all(&temp_dir);
}

#[test]
fn service_lock_and_ipc_events_work() {
    let lock = ServiceLock::try_acquire()
        .expect("mutex call ok")
        .expect("lock acquired");
    assert!(is_service_running());
    // Second acquire in same process/session returns None
    assert!(ServiceLock::try_acquire().unwrap().is_none());

    let events = ServiceEvents::create().expect("events created");
    assert!(signal_capture_now());
    assert_eq!(events.wait(500), WaitOutcome::CaptureNow);
    assert!(signal_stop_service());
    assert_eq!(events.wait(500), WaitOutcome::Stop);

    drop(lock);
}
