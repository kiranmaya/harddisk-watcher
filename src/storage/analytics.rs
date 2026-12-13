use crate::models::{DriveTimePoint, PhysicalDriveSnapshot, WearForecast};

/// Computes write/read rates and projected wear life for a drive from historical time-series points.
pub fn compute_wear_forecast(
    drive: &PhysicalDriveSnapshot,
    series: &[DriveTimePoint],
) -> WearForecast {
    if series.is_empty() {
        return WearForecast {
            disk_index: drive.disk_index,
            ..Default::default()
        };
    }

    let mut total_write_mb = 0.0;
    let mut total_read_mb = 0.0;
    let mut peak_write_mb_per_min = 0.0f64;
    let mut active_intervals = 0usize;

    // Skip the very first point if its delta is 0 (baseline sample) when computing averages
    // across active intervals, unless there is only 1 point.
    for (idx, pt) in series.iter().enumerate() {
        if idx == 0 && pt.delta_write_mb == 0.0 && pt.delta_read_mb == 0.0 && series.len() > 1 {
            continue;
        }
        total_write_mb += pt.delta_write_mb;
        total_read_mb += pt.delta_read_mb;
        if pt.delta_write_mb > peak_write_mb_per_min {
            peak_write_mb_per_min = pt.delta_write_mb;
        }
        active_intervals += 1;
    }

    let observed_minutes = if series.len() >= 2 {
        let secs = (series.last().unwrap().timestamp - series.first().unwrap().timestamp)
            .num_seconds()
            .max(60) as f64;
        secs / 60.0
    } else {
        active_intervals.max(1) as f64
    };

    let avg_write_mb_per_min = total_write_mb / observed_minutes.max(1.0);
    let avg_read_mb_per_min = total_read_mb / observed_minutes.max(1.0);
    let projected_gb_per_day = (avg_write_mb_per_min * 60.0 * 24.0) / 1024.0;
    let projected_tb_per_year = (projected_gb_per_day * 365.25) / 1024.0;

    // Estimate remaining days based on current wear % and cumulative writes (if both are known).
    let estimated_remaining_days = estimate_remaining_days(drive, projected_gb_per_day);

    WearForecast {
        disk_index: drive.disk_index,
        avg_write_mb_per_min,
        avg_read_mb_per_min,
        projected_gb_per_day,
        projected_tb_per_year,
        peak_write_mb_per_min,
        observed_window_hours: observed_minutes / 60.0,
        estimated_remaining_days,
    }
}

fn estimate_remaining_days(
    drive: &PhysicalDriveSnapshot,
    projected_gb_per_day: f64,
) -> Option<f64> {
    if projected_gb_per_day <= 0.001 {
        return None;
    }
    let wear_pct = drive.wear_percent? as f64;
    let health_pct = drive.health_percent? as f64;
    if wear_pct <= 0.0 || health_pct <= 0.0 {
        return None;
    }
    let total_written_bytes = drive.smart_write_bytes? as f64;
    let total_written_gb = total_written_bytes / (1024.0 * 1024.0 * 1024.0);
    if total_written_gb <= 1.0 {
        return None;
    }

    // Rated TBW inferred from observed (total_written_gb / (wear_pct / 100.0))
    let estimated_total_tbw_gb = total_written_gb / (wear_pct / 100.0);
    let remaining_gb = (estimated_total_tbw_gb - total_written_gb).max(0.0);
    Some(remaining_gb / projected_gb_per_day)
}
