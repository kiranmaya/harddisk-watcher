use crate::collector::win32::WinHandle;
use crate::models::{HealthLevel, SmartAttribute, format_bytes_iec};

const IOCTL_STORAGE_PREDICT_FAILURE: u32 = 0x002D_1100;

/// Decoded SATA/ATA SMART telemetry extracted via `IOCTL_STORAGE_PREDICT_FAILURE`.
#[derive(Debug, Clone)]
pub struct SataSmartData {
    pub predict_failure: bool,
    pub temperature_c: Option<i16>,
    pub health_percent: Option<u8>,
    pub wear_percent: Option<u16>,
    pub power_on_hours: Option<u64>,
    pub power_cycles: Option<u64>,
    pub smart_read_bytes: Option<u128>,
    pub smart_write_bytes: Option<u128>,
    pub media_errors: Option<u64>,
    pub attributes: Vec<SmartAttribute>,
}

/// Queries ATA/SATA SMART attributes on an open physical drive handle.
pub fn query_sata_smart(handle: &WinHandle) -> Option<SataSmartData> {
    // STORAGE_PREDICT_FAILURE:
    //   [0..4)   PredictFailure (ULONG)
    //   [4..516) VendorSpecific[512]
    let mut out = [0u8; 516];
    let bytes = handle.ioctl_inout(IOCTL_STORAGE_PREDICT_FAILURE, &[], &mut out)?;
    if (bytes as usize) < 366 {
        return None;
    }

    let predict_failure = u32::from_le_bytes([out[0], out[1], out[2], out[3]]) != 0;
    parse_sata_vendor_specific(&out[4..516], predict_failure)
}

/// Parses the 512-byte ATA SMART `VendorSpecific` attribute table.
pub fn parse_sata_vendor_specific(vendor: &[u8], predict_failure: bool) -> Option<SataSmartData> {
    if vendor.len() < 362 {
        return None;
    }

    let mut attributes = Vec::new();
    let mut temperature_c: Option<i16> = None;
    let mut health_percent: Option<u8> = None;
    let mut wear_percent: Option<u16> = None;
    let mut power_on_hours: Option<u64> = None;
    let mut power_cycles: Option<u64> = None;
    let mut smart_read_bytes: Option<u128> = None;
    let mut smart_write_bytes: Option<u128> = None;
    let mut media_errors: u64 = 0;

    // Entries start at byte 2, 30 entries x 12 bytes
    for i in 0..30 {
        let off = 2 + i * 12;
        let id = vendor[off];
        if id == 0 {
            continue;
        }
        let current = vendor[off + 3];
        let worst = vendor[off + 4];
        let mut raw_bytes = [0u8; 8];
        raw_bytes[..6].copy_from_slice(&vendor[off + 5..off + 11]);
        let raw_u64 = u64::from_le_bytes(raw_bytes);
        let raw_hex = format!(
            "{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
            vendor[off + 10],
            vendor[off + 9],
            vendor[off + 8],
            vendor[off + 7],
            vendor[off + 6],
            vendor[off + 5]
        );

        let name = sata_attribute_name(id);
        let decoded = decode_sata_value(id, current, raw_u64);
        let mut status = HealthLevel::Good;

        match id {
            0x05 | 0xC4 | 0xC5 | 0xC6 => {
                // Reallocated / pending / uncorrectable sectors
                let low = raw_u64 & 0xFFFF_FFFF;
                media_errors = media_errors.saturating_add(low);
                if low > 0 {
                    status = HealthLevel::Caution;
                }
            }
            0x09 => {
                power_on_hours = Some(raw_u64 & 0xFFFF_FFFF);
            }
            0x0C => {
                power_cycles = Some(raw_u64 & 0xFFFF_FFFF);
            }
            0xC2 | 0xBE => {
                let temp_byte = (raw_u64 & 0xFF) as i16;
                let t = if (1..=110).contains(&temp_byte) {
                    temp_byte
                } else {
                    current as i16
                };
                if id == 0xC2 || temperature_c.is_none() {
                    temperature_c = Some(t);
                }
                if t >= 70 {
                    status = HealthLevel::Critical;
                } else if t >= 58 {
                    status = HealthLevel::Caution;
                }
            }
            0xE7 => {
                // SSD Life Left (Kingston / SandForce / Phison): current = remaining %
                let remaining = current.min(100);
                health_percent = Some(remaining);
                wear_percent = Some((100 - remaining) as u16);
                status = HealthLevel::from_health_pct(Some(remaining), 0);
            }
            0xCA => {
                // Micron/Crucial Percent Lifetime Used: raw = % used
                if health_percent.is_none() {
                    let used = (raw_u64 & 0xFF).min(255) as u16;
                    let remaining = 100u8.saturating_sub(used.min(100) as u8);
                    health_percent = Some(remaining);
                    wear_percent = Some(used);
                    status = HealthLevel::from_health_pct(Some(remaining), 0);
                }
            }
            0xB1 | 0xE6 | 0xE8 => {
                // Wear Leveling Count / Media Wearout Indicator / Available Reserved Space
                if health_percent.is_none() && current > 0 && current <= 100 {
                    health_percent = Some(current);
                    wear_percent = Some((100 - current) as u16);
                }
            }
            0xF1 => {
                // Total LBAs / Host Writes (vendor dependent: Kingston reports GiB directly in raw;
                // standard 512B LBAs are much larger, handle sensibly)
                let bytes = estimate_smart_host_bytes(raw_u64);
                smart_write_bytes = Some(bytes);
            }
            0xF2 => {
                let bytes = estimate_smart_host_bytes(raw_u64);
                smart_read_bytes = Some(bytes);
            }
            _ => {}
        }

        attributes.push(SmartAttribute {
            id,
            name: name.to_string(),
            current: Some(current),
            worst: Some(worst),
            threshold: None,
            raw_hex,
            raw_value: raw_u64 as u128,
            decoded,
            status,
        });
    }

    if predict_failure && health_percent.is_none() {
        health_percent = Some(10);
    }

    Some(SataSmartData {
        predict_failure,
        temperature_c,
        health_percent,
        wear_percent,
        power_on_hours,
        power_cycles,
        smart_read_bytes,
        smart_write_bytes,
        media_errors: Some(media_errors),
        attributes,
    })
}

fn estimate_smart_host_bytes(raw_val: u64) -> u128 {
    // Kingston/Phison SATA SSDs report 0xF1/0xF2 in GiB when raw < 10_000_000;
    // drives reporting 32MiB units or 512-byte LBAs have much larger raw values.
    if raw_val < 10_000_000 {
        (raw_val as u128) * 1024 * 1024 * 1024
    } else {
        (raw_val as u128) * 512
    }
}

fn decode_sata_value(id: u8, current: u8, raw: u64) -> String {
    match id {
        0x09 => format!("{} hr", raw & 0xFFFF_FFFF),
        0x0C => format!("{} cycles", raw & 0xFFFF_FFFF),
        0xC2 | 0xBE => {
            let t = (raw & 0xFF) as i16;
            let val = if (1..=110).contains(&t) {
                t
            } else {
                current as i16
            };
            format!("{val} °C")
        }
        0xE7 => format!("{}% remaining", current.min(100)),
        0xCA => format!("{}% used", raw & 0xFF),
        0xF1 | 0xF2 => format_bytes_iec(estimate_smart_host_bytes(raw)),
        _ => format!("{raw}"),
    }
}

fn sata_attribute_name(id: u8) -> &'static str {
    match id {
        0x01 => "Read Error Rate",
        0x05 => "Reallocated Sectors Count",
        0x09 => "Power-On Hours",
        0x0A => "Spin Retry Count",
        0x0C => "Power Cycle Count",
        0xA7 => "SSD Protect Mode",
        0xA8 => "SATA PHY Error Count",
        0xA9 => "Bad Block Rate",
        0xAA => "Bad Block Count",
        0xAC => "Erase Fail Count",
        0xAD => "Wear Leveling / Erase Count",
        0xAE => "Unexpected Power Loss Count",
        0xB1 => "Wear Range Delta",
        0xB5 => "Program Fail Count",
        0xB6 => "Erase Fail Count",
        0xB7 => "SATA Downshift Error Count",
        0xB8 => "End-to-End Error",
        0xBB => "Reported Uncorrectable Errors",
        0xBC => "Command Timeout",
        0xBE => "Airflow Temperature",
        0xC0 => "Power-Off Retract Count",
        0xC2 => "Temperature",
        0xC3 => "Hardware ECC Recovered",
        0xC4 => "Reallocation Event Count",
        0xC5 => "Current Pending Sector Count",
        0xC6 => "Uncorrectable Sector Count",
        0xC7 => "UltraDMA CRC Error Count",
        0xCA => "Percent Lifetime Used",
        0xDA => "CRC Error Count",
        0xE6 => "Drive Life Protection Status",
        0xE7 => "SSD Life Left",
        0xE8 => "Available Reserved Space",
        0xE9 => "Media Wearout Indicator / NAND Writes",
        0xF1 => "Total Host Writes",
        0xF2 => "Total Host Reads",
        0xF4 => "Average Erase Count",
        0xF5 => "Max Erase Count",
        0xF6 => "Total Erase Count",
        _ => "Vendor Specific Attribute",
    }
}
