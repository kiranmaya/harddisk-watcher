use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// Bus interface type of a physical storage drive.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum DiskBusType {
    Nvme,
    Sata,
    Scsi,
    Usb,
    Raid,
    Other(u32),
}

impl DiskBusType {
    pub fn from_windows_bus_type(raw: u32) -> Self {
        match raw {
            17 => Self::Nvme,
            11 => Self::Sata,
            1 => Self::Scsi,
            7 => Self::Usb,
            8 => Self::Raid,
            other => Self::Other(other),
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Nvme => "NVMe",
            Self::Sata => "SATA",
            Self::Scsi => "SCSI/SAS",
            Self::Usb => "USB",
            Self::Raid => "RAID",
            Self::Other(_) => "Unknown",
        }
    }
}

/// Overall health status classification for a drive or SMART attribute.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum HealthLevel {
    Good,
    Caution,
    Critical,
    Unknown,
}

impl HealthLevel {
    pub fn label(self) -> &'static str {
        match self {
            Self::Good => "Good",
            Self::Caution => "Caution",
            Self::Critical => "Critical",
            Self::Unknown => "Unknown",
        }
    }

    pub fn from_health_pct(health_pct: Option<u8>, critical_warning: u8) -> Self {
        if critical_warning != 0 {
            return Self::Critical;
        }
        match health_pct {
            Some(pct) if pct <= 10 => Self::Critical,
            Some(pct) if pct <= 35 => Self::Caution,
            Some(_) => Self::Good,
            None => Self::Unknown,
        }
    }
}

/// A single SMART / NVMe Health Log attribute entry.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SmartAttribute {
    /// Attribute ID (0x01..0xFF for SATA, or NVMe log field index 0x01..0x1D).
    pub id: u8,
    pub name: String,
    pub current: Option<u8>,
    pub worst: Option<u8>,
    pub threshold: Option<u8>,
    /// Raw value as big-endian hex string (matching CrystalDiskInfo display).
    pub raw_hex: String,
    /// Numeric raw value (up to u128 for NVMe 16-byte counters).
    pub raw_value: u128,
    /// Human-readable decoded interpretation (e.g., "41 °C", "92,369 GiB", "100%").
    pub decoded: String,
    pub status: HealthLevel,
}

/// Logical volume space details (e.g., C:\, D:\).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VolumeInfo {
    pub letter: String,
    pub disk_index: Option<u32>,
    pub total_bytes: u64,
    pub free_bytes: u64,
}

/// Instantaneous and cumulative telemetry for a single physical drive.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PhysicalDriveSnapshot {
    pub disk_index: u32,
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub bus_type: DiskBusType,
    pub drive_letters: Vec<String>,
    pub capacity_bytes: u64,

    /// Remaining health percentage (0..=100). On NVMe: 100 - PercentageUsed.
    pub health_percent: Option<u8>,
    /// Wear percentage consumed (0..=100+). On NVMe: PercentageUsed.
    pub wear_percent: Option<u16>,
    pub health_level: HealthLevel,
    pub temperature_c: Option<i16>,
    pub available_spare_pct: Option<u8>,
    pub available_spare_threshold_pct: Option<u8>,
    pub critical_warning: u8,

    /// Cumulative host reads/writes in bytes (from SMART/NVMe counters).
    pub smart_read_bytes: Option<u128>,
    pub smart_write_bytes: Option<u128>,
    /// Cumulative OS performance counter reads/writes in bytes (IOCTL_DISK_PERFORMANCE).
    pub perf_read_bytes: u64,
    pub perf_write_bytes: u64,
    pub perf_read_count: u64,
    pub perf_write_count: u64,
    pub queue_depth: u32,

    /// Delta bytes read/written since the previous snapshot.
    pub delta_read_bytes: u64,
    pub delta_write_bytes: u64,

    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub unsafe_shutdowns: Option<u64>,
    pub media_errors: Option<u64>,
    pub controller_busy_minutes: Option<u64>,

    pub smart_attributes: Vec<SmartAttribute>,
}

/// Per-process resource & disk I/O snapshot at a point in time.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProcessSnapshot {
    pub pid: u32,
    pub parent_pid: u32,
    pub name: String,
    pub create_time_100ns: i64,
    pub threads: u32,
    pub working_set_bytes: u64,
    pub private_bytes: u64,
    pub cpu_time_100ns: u64,
    pub read_ops: u64,
    pub write_ops: u64,
    pub other_ops: u64,
    pub read_bytes: u64,
    pub write_bytes: u64,
    pub other_bytes: u64,

    /// Computed deltas since the previous snapshot.
    pub delta_read_bytes: u64,
    pub delta_write_bytes: u64,
    pub delta_other_bytes: u64,
    pub delta_read_ops: u64,
    pub delta_write_ops: u64,
    pub cpu_percent: f32,
}

/// Complete system snapshot taken at one minute tick.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FullSnapshot {
    pub id: i64,
    pub timestamp: DateTime<Utc>,
    pub interval_secs: f64,
    pub drives: Vec<PhysicalDriveSnapshot>,
    pub volumes: Vec<VolumeInfo>,
    pub processes: Vec<ProcessSnapshot>,
    pub total_delta_read_bytes: u64,
    pub total_delta_write_bytes: u64,
}

/// Summary row for historical snapshot timeline browsing.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SnapshotSummary {
    pub id: i64,
    pub timestamp: DateTime<Utc>,
    pub interval_secs: f64,
    pub drive_count: usize,
    pub process_count: usize,
    pub total_delta_read_bytes: u64,
    pub total_delta_write_bytes: u64,
    pub top_writer_name: Option<String>,
    pub top_writer_bytes: u64,
}

/// Time-series point for a physical drive across historical snapshots.
#[derive(Debug, Clone)]
pub struct DriveTimePoint {
    pub snapshot_id: i64,
    pub timestamp: DateTime<Utc>,
    pub disk_index: u32,
    pub health_percent: Option<u8>,
    pub wear_percent: Option<u16>,
    pub temperature_c: Option<i16>,
    pub smart_write_gb: Option<f64>,
    pub smart_read_gb: Option<f64>,
    pub delta_write_mb: f64,
    pub delta_read_mb: f64,
    pub queue_depth: u32,
}

/// Aggregated write/read contribution for a process name across a time window.
#[derive(Debug, Clone)]
pub struct ProcessAggregate {
    pub name: String,
    pub total_delta_write_bytes: u64,
    pub total_delta_read_bytes: u64,
    pub total_delta_write_ops: u64,
    pub peak_working_set_bytes: u64,
    pub avg_cpu_percent: f64,
    pub sample_count: usize,
}

/// Time-series point for a specific process name.
#[derive(Debug, Clone)]
pub struct ProcessTimePoint {
    pub timestamp: DateTime<Utc>,
    pub delta_write_mb: f64,
    pub delta_read_mb: f64,
    pub cpu_percent: f32,
    pub working_set_mb: f64,
}

/// Derived wear rate and SSD life forecast for a drive.
#[derive(Debug, Clone, Default)]
pub struct WearForecast {
    pub disk_index: u32,
    pub avg_write_mb_per_min: f64,
    pub avg_read_mb_per_min: f64,
    pub projected_gb_per_day: f64,
    pub projected_tb_per_year: f64,
    pub peak_write_mb_per_min: f64,
    pub observed_window_hours: f64,
    pub estimated_remaining_days: Option<f64>,
}

/// Format byte counts cleanly using binary GiB/MiB/KiB units (matching CrystalDiskInfo's GB=GiB convention).
pub fn format_bytes_iec(bytes: u128) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TB", b / TIB)
    } else if b >= GIB {
        format!("{:.2} GB", b / GIB)
    } else if b >= MIB {
        format!("{:.2} MB", b / MIB)
    } else if b >= KIB {
        format!("{:.1} KB", b / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Format byte counts in base-10 SI capacity (for physical drive marketing capacity like 1000.2 GB).
pub fn format_capacity_si(bytes: u64) -> String {
    let b = bytes as f64;
    if b >= 1_000_000_000_000.0 {
        format!("{:.1} TB", b / 1_000_000_000_000.0)
    } else if b >= 1_000_000_000.0 {
        format!("{:.1} GB", b / 1_000_000_000.0)
    } else {
        format!("{:.1} MB", b / 1_000_000.0)
    }
}
