pub mod disk_perf;
pub mod nvme;
pub mod process;
pub mod sata;
pub mod win32;

use std::time::Instant;

use chrono::Utc;

use crate::collector::disk_perf::{collect_physical_drives, collect_volumes};
use crate::collector::process::ProcessTracker;
use crate::models::{FullSnapshot, PhysicalDriveSnapshot};

/// Collects complete system snapshots (physical drive SMART/wear + disk perf + volumes + running process I/O).
pub struct SnapshotCollector {
    process_tracker: ProcessTracker,
    prev_drives: Option<Vec<PhysicalDriveSnapshot>>,
    last_capture: Option<Instant>,
}

impl Default for SnapshotCollector {
    fn default() -> Self {
        Self::new()
    }
}

impl SnapshotCollector {
    pub fn new() -> Self {
        Self {
            process_tracker: ProcessTracker::new(),
            prev_drives: None,
            last_capture: None,
        }
    }

    /// Captures a new snapshot and computes deltas since the previous capture.
    pub fn collect(&mut self) -> FullSnapshot {
        let now = Instant::now();
        let interval_secs = self
            .last_capture
            .map(|prev| now.duration_since(prev).as_secs_f64())
            .unwrap_or(0.0);

        let (volumes, disk_to_letters) = collect_volumes();
        let drives = collect_physical_drives(&disk_to_letters, self.prev_drives.as_deref());
        let processes = self.process_tracker.capture(interval_secs);

        let total_delta_read_bytes: u64 = processes.iter().map(|p| p.delta_read_bytes).sum();
        let total_delta_write_bytes: u64 = processes.iter().map(|p| p.delta_write_bytes).sum();

        self.prev_drives = Some(drives.clone());
        self.last_capture = Some(now);

        FullSnapshot {
            id: 0,
            timestamp: Utc::now(),
            interval_secs,
            drives,
            volumes,
            processes,
            total_delta_read_bytes,
            total_delta_write_bytes,
        }
    }
}
