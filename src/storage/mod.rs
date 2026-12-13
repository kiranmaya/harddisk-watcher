pub mod analytics;

use std::path::Path;

use anyhow::{Context, Result};
use chrono::{DateTime, Duration, Utc};
use rusqlite::{Connection, params};

use crate::models::{
    DiskBusType, DriveTimePoint, FullSnapshot, HealthLevel, PhysicalDriveSnapshot,
    ProcessAggregate, ProcessSnapshot, ProcessTimePoint, SmartAttribute, SnapshotSummary,
    VolumeInfo,
};

/// Heartbeat & status reported by the background service into SQLite.
#[derive(Debug, Clone)]
pub struct ServiceHeartbeat {
    pub pid: u32,
    pub started_at: DateTime<Utc>,
    pub last_heartbeat: DateTime<Utc>,
    pub interval_secs: u64,
    pub state: String,
}

/// Persistent SQLite storage for minute-by-minute disk wear and process I/O snapshots.
pub struct SnapshotStore {
    conn: Connection,
}

impl SnapshotStore {
    /// Opens or creates the SQLite database at `path` and ensures schema migrations are applied.
    pub fn open<P: AsRef<Path>>(path: P) -> Result<Self> {
        if let Some(parent) = path.as_ref().parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).with_context(|| {
                format!("failed to create database directory {}", parent.display())
            })?;
        }

        let conn = Connection::open(path.as_ref())
            .with_context(|| format!("failed to open sqlite db {}", path.as_ref().display()))?;

        conn.busy_timeout(std::time::Duration::from_millis(5000))?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "synchronous", "NORMAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;

        let store = Self { conn };
        store.init_schema()?;
        Ok(store)
    }

    fn init_schema(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                ts_utc TEXT NOT NULL,
                ts_epoch INTEGER NOT NULL,
                interval_secs REAL NOT NULL,
                total_delta_read_bytes INTEGER NOT NULL,
                total_delta_write_bytes INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_snapshots_epoch ON snapshots(ts_epoch);

            CREATE TABLE IF NOT EXISTS drive_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                snapshot_id INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
                disk_index INTEGER NOT NULL,
                model TEXT NOT NULL,
                serial TEXT NOT NULL,
                firmware TEXT NOT NULL,
                bus_type TEXT NOT NULL,
                drive_letters TEXT NOT NULL,
                capacity_bytes INTEGER NOT NULL,
                health_percent INTEGER,
                wear_percent INTEGER,
                temperature_c INTEGER,
                available_spare_pct INTEGER,
                critical_warning INTEGER NOT NULL,
                smart_read_bytes TEXT,
                smart_write_bytes TEXT,
                perf_read_bytes INTEGER NOT NULL,
                perf_write_bytes INTEGER NOT NULL,
                delta_read_bytes INTEGER NOT NULL,
                delta_write_bytes INTEGER NOT NULL,
                power_on_hours INTEGER,
                power_cycles INTEGER,
                unsafe_shutdowns INTEGER,
                media_errors INTEGER,
                queue_depth INTEGER NOT NULL,
                smart_json TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_drive_snap ON drive_snapshots(snapshot_id, disk_index);

            CREATE TABLE IF NOT EXISTS volume_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                snapshot_id INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
                letter TEXT NOT NULL,
                disk_index INTEGER,
                total_bytes INTEGER NOT NULL,
                free_bytes INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_vol_snap ON volume_snapshots(snapshot_id);

            CREATE TABLE IF NOT EXISTS process_snapshots (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                snapshot_id INTEGER NOT NULL REFERENCES snapshots(id) ON DELETE CASCADE,
                pid INTEGER NOT NULL,
                parent_pid INTEGER NOT NULL,
                name TEXT NOT NULL,
                threads INTEGER NOT NULL,
                working_set_bytes INTEGER NOT NULL,
                private_bytes INTEGER NOT NULL,
                read_ops INTEGER NOT NULL,
                write_ops INTEGER NOT NULL,
                read_bytes INTEGER NOT NULL,
                write_bytes INTEGER NOT NULL,
                delta_read_bytes INTEGER NOT NULL,
                delta_write_bytes INTEGER NOT NULL,
                delta_read_ops INTEGER NOT NULL,
                delta_write_ops INTEGER NOT NULL,
                cpu_percent REAL NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_proc_snap ON process_snapshots(snapshot_id);
            CREATE INDEX IF NOT EXISTS idx_proc_name_snap ON process_snapshots(name, snapshot_id);

            CREATE TABLE IF NOT EXISTS service_status (
                id INTEGER PRIMARY KEY CHECK (id = 1),
                pid INTEGER NOT NULL,
                started_at TEXT NOT NULL,
                last_heartbeat TEXT NOT NULL,
                interval_secs INTEGER NOT NULL,
                state TEXT NOT NULL
            );
            "#,
        )?;
        Ok(())
    }

    pub fn update_service_heartbeat(
        &self,
        pid: u32,
        started_at: DateTime<Utc>,
        interval_secs: u64,
        state: &str,
    ) -> Result<()> {
        self.conn.execute(
            "INSERT INTO service_status (id, pid, started_at, last_heartbeat, interval_secs, state)
             VALUES (1, ?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(id) DO UPDATE SET
               pid = excluded.pid,
               started_at = excluded.started_at,
               last_heartbeat = excluded.last_heartbeat,
               interval_secs = excluded.interval_secs,
               state = excluded.state",
            params![
                pid as i64,
                started_at.to_rfc3339(),
                Utc::now().to_rfc3339(),
                interval_secs as i64,
                state,
            ],
        )?;
        Ok(())
    }

    pub fn read_service_heartbeat(&self) -> Result<Option<ServiceHeartbeat>> {
        let row = self.conn.query_row(
            "SELECT pid, started_at, last_heartbeat, interval_secs, state FROM service_status WHERE id = 1",
            [],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                ))
            },
        );
        match row {
            Ok((pid, started_s, beat_s, interval, state)) => {
                let started_at = DateTime::parse_from_rfc3339(&started_s)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                let last_heartbeat = DateTime::parse_from_rfc3339(&beat_s)
                    .map(|d| d.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(Some(ServiceHeartbeat {
                    pid: pid.max(0) as u32,
                    started_at,
                    last_heartbeat,
                    interval_secs: interval.max(5) as u64,
                    state,
                }))
            }
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// Returns the newest snapshot ID without loading payload rows.
    pub fn latest_snapshot_id(&self) -> Result<Option<i64>> {
        match self
            .conn
            .query_row("SELECT MAX(id) FROM snapshots", [], |r| {
                r.get::<_, Option<i64>>(0)
            }) {
            Ok(v) => Ok(v),
            Err(e) => Err(e.into()),
        }
    }

    /// Persists a full snapshot inside a single transaction and returns the assigned `snapshot_id`.
    pub fn insert_snapshot(&mut self, snap: &FullSnapshot) -> Result<i64> {
        let tx = self.conn.transaction()?;

        tx.execute(
            "INSERT INTO snapshots (ts_utc, ts_epoch, interval_secs, total_delta_read_bytes, total_delta_write_bytes)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                snap.timestamp.to_rfc3339(),
                snap.timestamp.timestamp(),
                snap.interval_secs,
                snap.total_delta_read_bytes as i64,
                snap.total_delta_write_bytes as i64,
            ],
        )?;
        let snapshot_id = tx.last_insert_rowid();

        {
            let mut stmt = tx.prepare(
                "INSERT INTO drive_snapshots (
                    snapshot_id, disk_index, model, serial, firmware, bus_type, drive_letters,
                    capacity_bytes, health_percent, wear_percent, temperature_c, available_spare_pct,
                    critical_warning, smart_read_bytes, smart_write_bytes, perf_read_bytes,
                    perf_write_bytes, delta_read_bytes, delta_write_bytes, power_on_hours,
                    power_cycles, unsafe_shutdowns, media_errors, queue_depth, smart_json
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23, ?24, ?25)",
            )?;

            for d in &snap.drives {
                let smart_json = serde_json::to_string(&d.smart_attributes)?;
                stmt.execute(params![
                    snapshot_id,
                    d.disk_index,
                    d.model,
                    d.serial,
                    d.firmware,
                    d.bus_type.label(),
                    d.drive_letters.join(","),
                    d.capacity_bytes as i64,
                    d.health_percent.map(i64::from),
                    d.wear_percent.map(i64::from),
                    d.temperature_c.map(i64::from),
                    d.available_spare_pct.map(i64::from),
                    d.critical_warning as i64,
                    d.smart_read_bytes.map(|v| v.to_string()),
                    d.smart_write_bytes.map(|v| v.to_string()),
                    d.perf_read_bytes as i64,
                    d.perf_write_bytes as i64,
                    d.delta_read_bytes as i64,
                    d.delta_write_bytes as i64,
                    d.power_on_hours.map(|v| v as i64),
                    d.power_cycles.map(|v| v as i64),
                    d.unsafe_shutdowns.map(|v| v as i64),
                    d.media_errors.map(|v| v as i64),
                    d.queue_depth as i64,
                    smart_json,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO volume_snapshots (snapshot_id, letter, disk_index, total_bytes, free_bytes)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
            )?;
            for v in &snap.volumes {
                stmt.execute(params![
                    snapshot_id,
                    v.letter,
                    v.disk_index.map(i64::from),
                    v.total_bytes as i64,
                    v.free_bytes as i64,
                ])?;
            }
        }

        {
            let mut stmt = tx.prepare(
                "INSERT INTO process_snapshots (
                    snapshot_id, pid, parent_pid, name, threads, working_set_bytes, private_bytes,
                    read_ops, write_ops, read_bytes, write_bytes, delta_read_bytes,
                    delta_write_bytes, delta_read_ops, delta_write_ops, cpu_percent
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
            )?;
            for p in &snap.processes {
                stmt.execute(params![
                    snapshot_id,
                    p.pid as i64,
                    p.parent_pid as i64,
                    p.name,
                    p.threads as i64,
                    p.working_set_bytes as i64,
                    p.private_bytes as i64,
                    p.read_ops as i64,
                    p.write_ops as i64,
                    p.read_bytes as i64,
                    p.write_bytes as i64,
                    p.delta_read_bytes as i64,
                    p.delta_write_bytes as i64,
                    p.delta_read_ops as i64,
                    p.delta_write_ops as i64,
                    p.cpu_percent as f64,
                ])?;
            }
        }

        tx.commit()?;
        Ok(snapshot_id)
    }

    /// Returns the total number of stored snapshots.
    pub fn snapshot_count(&self) -> Result<usize> {
        let count: i64 = self
            .conn
            .query_row("SELECT COUNT(*) FROM snapshots", [], |r| r.get(0))?;
        Ok(count.max(0) as usize)
    }

    /// Loads the latest full snapshot from the database (useful on startup to show prior history immediately).
    pub fn load_latest_snapshot(&self) -> Result<Option<FullSnapshot>> {
        let id: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM snapshots ORDER BY id DESC LIMIT 1",
                [],
                |r| r.get(0),
            )
            .ok();
        match id {
            Some(snap_id) => self.load_snapshot_by_id(snap_id),
            None => Ok(None),
        }
    }

    /// Loads a specific snapshot by ID including all drives, volumes, and running processes.
    pub fn load_snapshot_by_id(&self, snapshot_id: i64) -> Result<Option<FullSnapshot>> {
        let row = self.conn.query_row(
            "SELECT ts_utc, interval_secs, total_delta_read_bytes, total_delta_write_bytes
             FROM snapshots WHERE id = ?1",
            params![snapshot_id],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, f64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                ))
            },
        );

        let (ts_str, interval_secs, total_delta_read, total_delta_write) = match row {
            Ok(v) => v,
            Err(rusqlite::Error::QueryReturnedNoRows) => return Ok(None),
            Err(e) => return Err(e.into()),
        };

        let timestamp = DateTime::parse_from_rfc3339(&ts_str)
            .map(|dt| dt.with_timezone(&Utc))
            .unwrap_or_else(|_| Utc::now());

        let mut drive_stmt = self.conn.prepare(
            "SELECT disk_index, model, serial, firmware, bus_type, drive_letters, capacity_bytes,
                    health_percent, wear_percent, temperature_c, available_spare_pct, critical_warning,
                    smart_read_bytes, smart_write_bytes, perf_read_bytes, perf_write_bytes,
                    delta_read_bytes, delta_write_bytes, power_on_hours, power_cycles,
                    unsafe_shutdowns, media_errors, queue_depth, smart_json
             FROM drive_snapshots WHERE snapshot_id = ?1 ORDER BY disk_index ASC",
        )?;

        let drives = drive_stmt
            .query_map(params![snapshot_id], |r| {
                let bus_label: String = r.get(4)?;
                let bus_type = match bus_label.as_str() {
                    "NVMe" => DiskBusType::Nvme,
                    "SATA" => DiskBusType::Sata,
                    "SCSI/SAS" => DiskBusType::Scsi,
                    "USB" => DiskBusType::Usb,
                    "RAID" => DiskBusType::Raid,
                    _ => DiskBusType::Other(0),
                };
                let letters_str: String = r.get(5)?;
                let drive_letters = if letters_str.is_empty() {
                    Vec::new()
                } else {
                    letters_str.split(',').map(|s| s.to_string()).collect()
                };
                let health_percent: Option<u8> = r.get::<_, Option<i64>>(7)?.map(|v| v as u8);
                let critical_warning = r.get::<_, i64>(11)? as u8;
                let smart_read_str: Option<String> = r.get(12)?;
                let smart_write_str: Option<String> = r.get(13)?;
                let smart_json: String = r.get(23)?;
                let smart_attributes: Vec<SmartAttribute> =
                    serde_json::from_str(&smart_json).unwrap_or_default();

                Ok(PhysicalDriveSnapshot {
                    disk_index: r.get::<_, i64>(0)? as u32,
                    model: r.get(1)?,
                    serial: r.get(2)?,
                    firmware: r.get(3)?,
                    bus_type,
                    drive_letters,
                    capacity_bytes: r.get::<_, i64>(6)? as u64,
                    health_percent,
                    wear_percent: r.get::<_, Option<i64>>(8)?.map(|v| v as u16),
                    health_level: HealthLevel::from_health_pct(health_percent, critical_warning),
                    temperature_c: r.get::<_, Option<i64>>(9)?.map(|v| v as i16),
                    available_spare_pct: r.get::<_, Option<i64>>(10)?.map(|v| v as u8),
                    available_spare_threshold_pct: None,
                    critical_warning,
                    smart_read_bytes: smart_read_str.and_then(|s| s.parse::<u128>().ok()),
                    smart_write_bytes: smart_write_str.and_then(|s| s.parse::<u128>().ok()),
                    perf_read_bytes: r.get::<_, i64>(14)? as u64,
                    perf_write_bytes: r.get::<_, i64>(15)? as u64,
                    perf_read_count: 0,
                    perf_write_count: 0,
                    queue_depth: r.get::<_, i64>(22)? as u32,
                    delta_read_bytes: r.get::<_, i64>(16)? as u64,
                    delta_write_bytes: r.get::<_, i64>(17)? as u64,
                    power_on_hours: r.get::<_, Option<i64>>(18)?.map(|v| v as u64),
                    power_cycles: r.get::<_, Option<i64>>(19)?.map(|v| v as u64),
                    unsafe_shutdowns: r.get::<_, Option<i64>>(20)?.map(|v| v as u64),
                    media_errors: r.get::<_, Option<i64>>(21)?.map(|v| v as u64),
                    controller_busy_minutes: None,
                    smart_attributes,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut vol_stmt = self.conn.prepare(
            "SELECT letter, disk_index, total_bytes, free_bytes FROM volume_snapshots WHERE snapshot_id = ?1",
        )?;
        let volumes = vol_stmt
            .query_map(params![snapshot_id], |r| {
                Ok(VolumeInfo {
                    letter: r.get(0)?,
                    disk_index: r.get::<_, Option<i64>>(1)?.map(|v| v as u32),
                    total_bytes: r.get::<_, i64>(2)? as u64,
                    free_bytes: r.get::<_, i64>(3)? as u64,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        let mut proc_stmt = self.conn.prepare(
            "SELECT pid, parent_pid, name, threads, working_set_bytes, private_bytes,
                    read_ops, write_ops, read_bytes, write_bytes, delta_read_bytes,
                    delta_write_bytes, delta_read_ops, delta_write_ops, cpu_percent
             FROM process_snapshots WHERE snapshot_id = ?1
             ORDER BY delta_write_bytes DESC, delta_read_bytes DESC",
        )?;
        let processes = proc_stmt
            .query_map(params![snapshot_id], |r| {
                Ok(ProcessSnapshot {
                    pid: r.get::<_, i64>(0)? as u32,
                    parent_pid: r.get::<_, i64>(1)? as u32,
                    name: r.get(2)?,
                    create_time_100ns: 0,
                    threads: r.get::<_, i64>(3)? as u32,
                    working_set_bytes: r.get::<_, i64>(4)? as u64,
                    private_bytes: r.get::<_, i64>(5)? as u64,
                    cpu_time_100ns: 0,
                    read_ops: r.get::<_, i64>(6)? as u64,
                    write_ops: r.get::<_, i64>(7)? as u64,
                    other_ops: 0,
                    read_bytes: r.get::<_, i64>(8)? as u64,
                    write_bytes: r.get::<_, i64>(9)? as u64,
                    other_bytes: 0,
                    delta_read_bytes: r.get::<_, i64>(10)? as u64,
                    delta_write_bytes: r.get::<_, i64>(11)? as u64,
                    delta_other_bytes: 0,
                    delta_read_ops: r.get::<_, i64>(12)? as u64,
                    delta_write_ops: r.get::<_, i64>(13)? as u64,
                    cpu_percent: r.get::<_, f64>(14)? as f32,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(Some(FullSnapshot {
            id: snapshot_id,
            timestamp,
            interval_secs,
            drives,
            volumes,
            processes,
            total_delta_read_bytes: total_delta_read.max(0) as u64,
            total_delta_write_bytes: total_delta_write.max(0) as u64,
        }))
    }

    /// Loads time-series points for a specific physical drive over the last `since_hours` (or all if `None`).
    pub fn load_drive_series(
        &self,
        disk_index: u32,
        since_hours: Option<i64>,
    ) -> Result<Vec<DriveTimePoint>> {
        let min_epoch = since_hours
            .map(|h| (Utc::now() - Duration::hours(h)).timestamp())
            .unwrap_or(0);

        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.ts_utc, d.disk_index, d.health_percent, d.wear_percent, d.temperature_c,
                    d.smart_write_bytes, d.smart_read_bytes, d.delta_write_bytes, d.delta_read_bytes, d.queue_depth
             FROM drive_snapshots d
             JOIN snapshots s ON s.id = d.snapshot_id
             WHERE d.disk_index = ?1 AND s.ts_epoch >= ?2
             ORDER BY s.id ASC",
        )?;

        let points = stmt
            .query_map(params![disk_index as i64, min_epoch], |r| {
                let ts_str: String = r.get(1)?;
                let timestamp = DateTime::parse_from_rfc3339(&ts_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                let smart_write_str: Option<String> = r.get(6)?;
                let smart_read_str: Option<String> = r.get(7)?;
                const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
                const MIB: f64 = 1024.0 * 1024.0;

                Ok(DriveTimePoint {
                    snapshot_id: r.get(0)?,
                    timestamp,
                    disk_index: r.get::<_, i64>(2)? as u32,
                    health_percent: r.get::<_, Option<i64>>(3)?.map(|v| v as u8),
                    wear_percent: r.get::<_, Option<i64>>(4)?.map(|v| v as u16),
                    temperature_c: r.get::<_, Option<i64>>(5)?.map(|v| v as i16),
                    smart_write_gb: smart_write_str
                        .and_then(|s| s.parse::<u128>().ok())
                        .map(|b| b as f64 / GIB),
                    smart_read_gb: smart_read_str
                        .and_then(|s| s.parse::<u128>().ok())
                        .map(|b| b as f64 / GIB),
                    delta_write_mb: r.get::<_, i64>(8)? as f64 / MIB,
                    delta_read_mb: r.get::<_, i64>(9)? as f64 / MIB,
                    queue_depth: r.get::<_, i64>(10)? as u32,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(points)
    }

    /// Aggregates top write/read processes across the selected time window.
    pub fn load_top_processes(
        &self,
        since_hours: Option<i64>,
        limit: usize,
    ) -> Result<Vec<ProcessAggregate>> {
        let min_epoch = since_hours
            .map(|h| (Utc::now() - Duration::hours(h)).timestamp())
            .unwrap_or(0);

        let mut stmt = self.conn.prepare(
            "SELECT p.name,
                    SUM(p.delta_write_bytes) AS sum_write,
                    SUM(p.delta_read_bytes) AS sum_read,
                    SUM(p.delta_write_ops) AS sum_wops,
                    MAX(p.working_set_bytes) AS peak_ws,
                    AVG(p.cpu_percent) AS avg_cpu,
                    COUNT(*) AS samples
             FROM process_snapshots p
             JOIN snapshots s ON s.id = p.snapshot_id
             WHERE s.ts_epoch >= ?1
             GROUP BY p.name
             ORDER BY sum_write DESC, sum_read DESC
             LIMIT ?2",
        )?;

        let rows = stmt
            .query_map(params![min_epoch, limit as i64], |r| {
                Ok(ProcessAggregate {
                    name: r.get(0)?,
                    total_delta_write_bytes: r.get::<_, i64>(1)?.max(0) as u64,
                    total_delta_read_bytes: r.get::<_, i64>(2)?.max(0) as u64,
                    total_delta_write_ops: r.get::<_, i64>(3)?.max(0) as u64,
                    peak_working_set_bytes: r.get::<_, i64>(4)?.max(0) as u64,
                    avg_cpu_percent: r.get::<_, f64>(5)?,
                    sample_count: r.get::<_, i64>(6)?.max(0) as usize,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(rows)
    }

    /// Loads per-minute time-series points for a given process name (summed across multiple PIDs with the same image name).
    pub fn load_process_series(
        &self,
        process_name: &str,
        since_hours: Option<i64>,
    ) -> Result<Vec<ProcessTimePoint>> {
        let min_epoch = since_hours
            .map(|h| (Utc::now() - Duration::hours(h)).timestamp())
            .unwrap_or(0);

        let mut stmt = self.conn.prepare(
            "SELECT s.ts_utc,
                    SUM(p.delta_write_bytes) AS dw,
                    SUM(p.delta_read_bytes) AS dr,
                    SUM(p.cpu_percent) AS cpu,
                    SUM(p.working_set_bytes) AS ws
             FROM process_snapshots p
             JOIN snapshots s ON s.id = p.snapshot_id
             WHERE p.name = ?1 AND s.ts_epoch >= ?2
             GROUP BY s.id
             ORDER BY s.id ASC",
        )?;

        const MIB: f64 = 1024.0 * 1024.0;
        let points = stmt
            .query_map(params![process_name, min_epoch], |r| {
                let ts_str: String = r.get(0)?;
                let timestamp = DateTime::parse_from_rfc3339(&ts_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(ProcessTimePoint {
                    timestamp,
                    delta_write_mb: r.get::<_, i64>(1)?.max(0) as f64 / MIB,
                    delta_read_mb: r.get::<_, i64>(2)?.max(0) as f64 / MIB,
                    cpu_percent: r.get::<_, f64>(3)? as f32,
                    working_set_mb: r.get::<_, i64>(4)?.max(0) as f64 / MIB,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(points)
    }

    /// Loads recent snapshot summaries for the History browser.
    pub fn load_snapshot_summaries(&self, limit: usize) -> Result<Vec<SnapshotSummary>> {
        let mut stmt = self.conn.prepare(
            "SELECT s.id,
                    s.ts_utc,
                    s.interval_secs,
                    s.total_delta_read_bytes,
                    s.total_delta_write_bytes,
                    (SELECT COUNT(*) FROM drive_snapshots d WHERE d.snapshot_id = s.id),
                    (SELECT COUNT(*) FROM process_snapshots p WHERE p.snapshot_id = s.id),
                    (SELECT p.name FROM process_snapshots p WHERE p.snapshot_id = s.id ORDER BY p.delta_write_bytes DESC LIMIT 1),
                    (SELECT COALESCE(MAX(p.delta_write_bytes), 0) FROM process_snapshots p WHERE p.snapshot_id = s.id)
             FROM snapshots s
             ORDER BY s.id DESC
             LIMIT ?1",
        )?;

        let rows = stmt
            .query_map(params![limit as i64], |r| {
                let ts_str: String = r.get(1)?;
                let timestamp = DateTime::parse_from_rfc3339(&ts_str)
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(|_| Utc::now());
                Ok(SnapshotSummary {
                    id: r.get(0)?,
                    timestamp,
                    interval_secs: r.get(2)?,
                    total_delta_read_bytes: r.get::<_, i64>(3)?.max(0) as u64,
                    total_delta_write_bytes: r.get::<_, i64>(4)?.max(0) as u64,
                    drive_count: r.get::<_, i64>(5)?.max(0) as usize,
                    process_count: r.get::<_, i64>(6)?.max(0) as usize,
                    top_writer_name: r.get(7)?,
                    top_writer_bytes: r.get::<_, i64>(8)?.max(0) as u64,
                })
            })?
            .collect::<std::result::Result<Vec<_>, _>>()?;

        Ok(rows)
    }

    /// Deletes snapshots older than `keep_days` and reclaims space.
    pub fn prune_older_than_days(&self, keep_days: i64) -> Result<usize> {
        let cutoff = (Utc::now() - Duration::days(keep_days)).timestamp();
        let deleted = self
            .conn
            .execute("DELETE FROM snapshots WHERE ts_epoch < ?1", params![cutoff])?;
        Ok(deleted)
    }

    /// Exports drive snapshots & top process snapshots to a CSV file.
    pub fn export_csv<P: AsRef<Path>>(&self, path: P) -> Result<usize> {
        use std::io::Write;
        let mut file = std::fs::File::create(path.as_ref())
            .with_context(|| format!("failed to create CSV {}", path.as_ref().display()))?;

        writeln!(
            file,
            "snapshot_id,timestamp_utc,disk_index,model,health_pct,wear_pct,temp_c,delta_read_mb,delta_write_mb,smart_write_gb,top_writer_process,top_writer_mb"
        )?;

        let mut stmt = self.conn.prepare(
            "SELECT s.id, s.ts_utc, d.disk_index, d.model, d.health_percent, d.wear_percent,
                    d.temperature_c, d.delta_read_bytes, d.delta_write_bytes, d.smart_write_bytes,
                    (SELECT p.name FROM process_snapshots p WHERE p.snapshot_id = s.id ORDER BY p.delta_write_bytes DESC LIMIT 1),
                    (SELECT COALESCE(MAX(p.delta_write_bytes), 0) FROM process_snapshots p WHERE p.snapshot_id = s.id)
             FROM drive_snapshots d
             JOIN snapshots s ON s.id = d.snapshot_id
             ORDER BY s.id ASC, d.disk_index ASC",
        )?;

        let mut count = 0usize;
        let mut rows = stmt.query([])?;
        while let Some(r) = rows.next()? {
            let sid: i64 = r.get(0)?;
            let ts: String = r.get(1)?;
            let disk_idx: i64 = r.get(2)?;
            let model: String = r.get(3)?;
            let health: Option<i64> = r.get(4)?;
            let wear: Option<i64> = r.get(5)?;
            let temp: Option<i64> = r.get(6)?;
            let dr_mb = r.get::<_, i64>(7)? as f64 / (1024.0 * 1024.0);
            let dw_mb = r.get::<_, i64>(8)? as f64 / (1024.0 * 1024.0);
            let smart_w_gb = r
                .get::<_, Option<String>>(9)?
                .and_then(|s| s.parse::<u128>().ok())
                .map(|b| format!("{:.2}", b as f64 / (1024.0 * 1024.0 * 1024.0)))
                .unwrap_or_default();
            let top_name: String = r.get::<_, Option<String>>(10)?.unwrap_or_default();
            let top_mb = r.get::<_, i64>(11)? as f64 / (1024.0 * 1024.0);

            writeln!(
                file,
                "{},{},{},\"{}\",{},{},{},{:.3},{:.3},{},\"{}\",{:.3}",
                sid,
                ts,
                disk_idx,
                model.replace('"', "\"\""),
                health.map_or(String::new(), |v| v.to_string()),
                wear.map_or(String::new(), |v| v.to_string()),
                temp.map_or(String::new(), |v| v.to_string()),
                dr_mb,
                dw_mb,
                smart_w_gb,
                top_name.replace('"', "\"\""),
                top_mb
            )?;
            count += 1;
        }

        Ok(count)
    }
}
