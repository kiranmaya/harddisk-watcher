use crate::collector::win32::{WinHandle, read_u16_le, read_u32_le, read_u128_le};
use crate::models::{HealthLevel, SmartAttribute, format_bytes_iec};

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY: u32 = 50;
const PROPERTY_STANDARD_QUERY: u32 = 0;
const PROTOCOL_TYPE_NVME: u32 = 3;
const NVME_DATA_TYPE_LOG_PAGE: u32 = 2;
const NVME_LOG_PAGE_HEALTH_INFO: u32 = 2;
const PROTOCOL_DATA_OFFSET: u32 = 40;
const HEALTH_LOG_LEN: usize = 512;

/// Decoded NVMe SMART / Health Log Page (`0x02`) telemetry.
#[derive(Debug, Clone)]
pub struct NvmeSmartData {
    pub critical_warning: u8,
    pub temperature_c: Option<i16>,
    pub available_spare_pct: u8,
    pub available_spare_threshold_pct: u8,
    pub percentage_used: u8,
    pub health_percent: u8,
    pub read_bytes: u128,
    pub write_bytes: u128,
    pub power_cycles: u64,
    pub power_on_hours: u64,
    pub unsafe_shutdowns: u64,
    pub media_errors: u64,
    pub controller_busy_minutes: u64,
    pub attributes: Vec<SmartAttribute>,
}

/// Queries the NVMe SMART/Health Information log page on an already-opened physical drive handle.
pub fn query_nvme_smart(handle: &WinHandle) -> Option<NvmeSmartData> {
    // Buffer layout:
    // [0..8)   STORAGE_PROPERTY_QUERY { PropertyId=50, QueryType=0 }
    // [8..48)  STORAGE_PROTOCOL_SPECIFIC_DATA (40 bytes)
    // [48..560) 512-byte NVMe SMART/Health Information Log Page
    const HEADER_SIZE: usize = 8 + PROTOCOL_DATA_OFFSET as usize;
    let mut buf = vec![0u8; HEADER_SIZE + HEALTH_LOG_LEN];

    buf[0..4].copy_from_slice(&STORAGE_DEVICE_PROTOCOL_SPECIFIC_PROPERTY.to_le_bytes());
    buf[4..8].copy_from_slice(&PROPERTY_STANDARD_QUERY.to_le_bytes());

    let p = 8;
    buf[p..p + 4].copy_from_slice(&PROTOCOL_TYPE_NVME.to_le_bytes());
    buf[p + 4..p + 8].copy_from_slice(&NVME_DATA_TYPE_LOG_PAGE.to_le_bytes());
    buf[p + 8..p + 12].copy_from_slice(&NVME_LOG_PAGE_HEALTH_INFO.to_le_bytes());
    // ProtocolDataRequestSubValue = 0 (Global log page), offset 12..16 already 0
    buf[p + 16..p + 20].copy_from_slice(&PROTOCOL_DATA_OFFSET.to_le_bytes());
    buf[p + 20..p + 24].copy_from_slice(&(HEALTH_LOG_LEN as u32).to_le_bytes());

    let bytes = handle.ioctl_shared(IOCTL_STORAGE_QUERY_PROPERTY, &mut buf)?;
    if (bytes as usize) < HEADER_SIZE + 200 {
        return None;
    }

    parse_nvme_health_log(&buf[HEADER_SIZE..HEADER_SIZE + HEALTH_LOG_LEN])
}

/// Parses a raw 512-byte NVMe SMART/Health Information Log Page (`0x02`).
pub fn parse_nvme_health_log(log: &[u8]) -> Option<NvmeSmartData> {
    if log.len() < 216 {
        return None;
    }

    let critical_warning = log[0];
    let composite_temp_k = read_u16_le(log, 1);
    let temperature_c = kelvin_to_celsius(composite_temp_k);
    let available_spare_pct = log[3];
    let available_spare_threshold_pct = log[4];
    let percentage_used = log[5];
    let health_percent = 100u8.saturating_sub(percentage_used);

    // NVMe Data Units = units of 1,000 * 512 bytes = 512,000 bytes
    let data_units_read = read_u128_le(log, 32);
    let data_units_written = read_u128_le(log, 48);
    let read_bytes = data_units_read.saturating_mul(512_000);
    let write_bytes = data_units_written.saturating_mul(512_000);

    let host_read_cmds = read_u128_le(log, 64);
    let host_write_cmds = read_u128_le(log, 80);
    let controller_busy_time = read_u128_le(log, 96);
    let power_cycles = read_u128_le(log, 112);
    let power_on_hours = read_u128_le(log, 128);
    let unsafe_shutdowns = read_u128_le(log, 144);
    let media_errors = read_u128_le(log, 160);
    let error_log_entries = read_u128_le(log, 176);
    let warning_temp_time = read_u32_le(log, 192) as u128;
    let critical_temp_time = read_u32_le(log, 196) as u128;

    let crit_status = if critical_warning != 0 {
        HealthLevel::Critical
    } else {
        HealthLevel::Good
    };
    let spare_status = if available_spare_pct <= available_spare_threshold_pct {
        HealthLevel::Critical
    } else if available_spare_pct <= available_spare_threshold_pct.saturating_add(10) {
        HealthLevel::Caution
    } else {
        HealthLevel::Good
    };
    let wear_status = HealthLevel::from_health_pct(Some(health_percent), critical_warning);
    let media_status = if media_errors > 0 {
        HealthLevel::Caution
    } else {
        HealthLevel::Good
    };

    let mut attributes = vec![
        nvme_attr(
            0x01,
            "Critical Warning",
            critical_warning as u128,
            format!("0x{critical_warning:02X}"),
            crit_status,
        ),
        nvme_attr(
            0x02,
            "Composite Temperature",
            composite_temp_k as u128,
            temperature_c.map_or_else(
                || "N/A".into(),
                |c| format!("{c} °C ({composite_temp_k} K)"),
            ),
            temp_health(temperature_c),
        ),
        nvme_attr(
            0x03,
            "Available Spare",
            available_spare_pct as u128,
            format!("{available_spare_pct}%"),
            spare_status,
        ),
        nvme_attr(
            0x04,
            "Available Spare Threshold",
            available_spare_threshold_pct as u128,
            format!("{available_spare_threshold_pct}%"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x05,
            "Percentage Used",
            percentage_used as u128,
            format!("{percentage_used}% used ({health_percent}% health)"),
            wear_status,
        ),
        nvme_attr(
            0x06,
            "Data Units Read",
            data_units_read,
            format!(
                "{} ({} units)",
                format_bytes_iec(read_bytes),
                data_units_read
            ),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x07,
            "Data Units Written",
            data_units_written,
            format!(
                "{} ({} units)",
                format_bytes_iec(write_bytes),
                data_units_written
            ),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x08,
            "Host Read Commands",
            host_read_cmds,
            format!("{host_read_cmds}"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x09,
            "Host Write Commands",
            host_write_cmds,
            format!("{host_write_cmds}"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x0A,
            "Controller Busy Time",
            controller_busy_time,
            format!("{controller_busy_time} min"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x0B,
            "Power Cycles",
            power_cycles,
            format!("{power_cycles}"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x0C,
            "Power On Hours",
            power_on_hours,
            format!("{power_on_hours} hr"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x0D,
            "Unsafe Shutdowns",
            unsafe_shutdowns,
            format!("{unsafe_shutdowns}"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x0E,
            "Media and Data Integrity Errors",
            media_errors,
            format!("{media_errors}"),
            media_status,
        ),
        nvme_attr(
            0x0F,
            "Number of Error Information Log Entries",
            error_log_entries,
            format!("{error_log_entries}"),
            HealthLevel::Good,
        ),
        nvme_attr(
            0x10,
            "Warning Composite Temperature Time",
            warning_temp_time,
            format!("{warning_temp_time} min"),
            if warning_temp_time > 0 {
                HealthLevel::Caution
            } else {
                HealthLevel::Good
            },
        ),
        nvme_attr(
            0x11,
            "Critical Composite Temperature Time",
            critical_temp_time,
            format!("{critical_temp_time} min"),
            if critical_temp_time > 0 {
                HealthLevel::Critical
            } else {
                HealthLevel::Good
            },
        ),
    ];

    // Optional Temperature Sensors 1..8 (bytes 200..216)
    for sensor_idx in 0..8u8 {
        let k = read_u16_le(log, 200 + (sensor_idx as usize) * 2);
        if k > 0 {
            let c = kelvin_to_celsius(k);
            attributes.push(nvme_attr(
                0x12 + sensor_idx,
                &format!("Temperature Sensor {}", sensor_idx + 1),
                k as u128,
                c.map_or_else(|| "N/A".into(), |v| format!("{v} °C ({k} K)")),
                temp_health(c),
            ));
        }
    }

    // Thermal Management Temperature Transition Counts / Total Times (bytes 216..232) if present
    if log.len() >= 232 {
        let tmt1_count = read_u32_le(log, 216) as u128;
        let tmt2_count = read_u32_le(log, 220) as u128;
        let tmt1_time = read_u32_le(log, 224) as u128;
        let tmt2_time = read_u32_le(log, 228) as u128;
        attributes.push(nvme_attr(
            0x1A,
            "Thermal Management Temp 1 Transitions",
            tmt1_count,
            format!("{tmt1_count}"),
            HealthLevel::Good,
        ));
        attributes.push(nvme_attr(
            0x1B,
            "Thermal Management Temp 2 Transitions",
            tmt2_count,
            format!("{tmt2_count}"),
            HealthLevel::Good,
        ));
        attributes.push(nvme_attr(
            0x1C,
            "Total Time For Thermal Management Temp 1",
            tmt1_time,
            format!("{tmt1_time} sec"),
            HealthLevel::Good,
        ));
        attributes.push(nvme_attr(
            0x1D,
            "Total Time For Thermal Management Temp 2",
            tmt2_time,
            format!("{tmt2_time} sec"),
            HealthLevel::Good,
        ));
    }

    Some(NvmeSmartData {
        critical_warning,
        temperature_c,
        available_spare_pct,
        available_spare_threshold_pct,
        percentage_used,
        health_percent,
        read_bytes,
        write_bytes,
        power_cycles: u64::try_from(power_cycles).unwrap_or(u64::MAX),
        power_on_hours: u64::try_from(power_on_hours).unwrap_or(u64::MAX),
        unsafe_shutdowns: u64::try_from(unsafe_shutdowns).unwrap_or(u64::MAX),
        media_errors: u64::try_from(media_errors).unwrap_or(u64::MAX),
        controller_busy_minutes: u64::try_from(controller_busy_time).unwrap_or(u64::MAX),
        attributes,
    })
}

fn nvme_attr(
    id: u8,
    name: &str,
    raw_value: u128,
    decoded: String,
    status: HealthLevel,
) -> SmartAttribute {
    SmartAttribute {
        id,
        name: name.to_string(),
        current: None,
        worst: None,
        threshold: None,
        raw_hex: format!("{raw_value:014X}"),
        raw_value,
        decoded,
        status,
    }
}

fn kelvin_to_celsius(k: u16) -> Option<i16> {
    if k == 0 {
        None
    } else {
        Some((k as i32 - 273) as i16)
    }
}

fn temp_health(temp_c: Option<i16>) -> HealthLevel {
    match temp_c {
        Some(t) if t >= 75 => HealthLevel::Critical,
        Some(t) if t >= 62 => HealthLevel::Caution,
        Some(_) => HealthLevel::Good,
        None => HealthLevel::Unknown,
    }
}
