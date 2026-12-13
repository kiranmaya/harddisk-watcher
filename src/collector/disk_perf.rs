use std::collections::HashMap;

use crate::collector::nvme::query_nvme_smart;
use crate::collector::sata::query_sata_smart;
use crate::collector::win32::{
    WinHandle, fixed_logical_drives, get_volume_space, read_c_ascii, read_u32_le, read_u64_le,
};
use crate::models::{DiskBusType, HealthLevel, PhysicalDriveSnapshot, VolumeInfo};

const IOCTL_STORAGE_QUERY_PROPERTY: u32 = 0x002D_1400;
const IOCTL_DISK_GET_DRIVE_GEOMETRY_EX: u32 = 0x0007_00A0;
const IOCTL_DISK_GET_LENGTH_INFO: u32 = 0x0007_405C;
const IOCTL_DISK_PERFORMANCE: u32 = 0x0007_0020;
const IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS: u32 = 0x0056_0000;

/// Metadata extracted from `STORAGE_DEVICE_DESCRIPTOR`.
#[derive(Debug, Clone)]
pub struct DeviceDescriptor {
    pub model: String,
    pub serial: String,
    pub firmware: String,
    pub bus_type: DiskBusType,
}

/// Performance counters from `IOCTL_DISK_PERFORMANCE`.
#[derive(Debug, Clone, Default)]
pub struct DiskPerfCounters {
    pub bytes_read: u64,
    pub bytes_written: u64,
    pub read_count: u64,
    pub write_count: u64,
    pub queue_depth: u32,
}

/// Collects logical volume space information and maps each volume letter (`"C:"`) to its physical disk index.
pub fn collect_volumes() -> (Vec<VolumeInfo>, HashMap<u32, Vec<String>>) {
    let mut volumes = Vec::new();
    let mut disk_to_letters: HashMap<u32, Vec<String>> = HashMap::new();

    for root in fixed_logical_drives() {
        let letter = root.trim_end_matches('\\').to_string();
        let disk_index = query_volume_disk_index(&letter);
        let (total_bytes, free_bytes) = get_volume_space(&root).unwrap_or((0, 0));

        if let Some(idx) = disk_index {
            disk_to_letters.entry(idx).or_default().push(letter.clone());
        }

        volumes.push(VolumeInfo {
            letter,
            disk_index,
            total_bytes,
            free_bytes,
        });
    }

    (volumes, disk_to_letters)
}

/// Collects telemetry for all accessible physical drives (`PhysicalDrive0..15`).
pub fn collect_physical_drives(
    disk_to_letters: &HashMap<u32, Vec<String>>,
    prev_drives: Option<&[PhysicalDriveSnapshot]>,
) -> Vec<PhysicalDriveSnapshot> {
    let mut drives = Vec::new();

    for disk_index in 0..16u32 {
        let path = format!(r"\\.\PhysicalDrive{disk_index}");
        let Some(handle) = WinHandle::open_device_query(&path) else {
            continue;
        };

        let desc = query_device_descriptor(&handle).unwrap_or(DeviceDescriptor {
            model: format!("PhysicalDrive{disk_index}"),
            serial: String::new(),
            firmware: String::new(),
            bus_type: DiskBusType::Other(0),
        });

        let capacity_bytes = query_disk_length(&handle).unwrap_or(0);
        let perf = query_disk_performance(&handle).unwrap_or_default();
        let drive_letters = disk_to_letters
            .get(&disk_index)
            .cloned()
            .unwrap_or_default();

        // Probe NVMe first if bus is NVMe (or fallback if NVMe query succeeds), else SATA SMART.
        let mut health_percent = None;
        let mut wear_percent = None;
        let mut temperature_c = None;
        let mut available_spare_pct = None;
        let mut available_spare_threshold_pct = None;
        let mut critical_warning = 0u8;
        let mut smart_read_bytes = None;
        let mut smart_write_bytes = None;
        let mut power_on_hours = None;
        let mut power_cycles = None;
        let mut unsafe_shutdowns = None;
        let mut media_errors = None;
        let mut controller_busy_minutes = None;
        let mut smart_attributes = Vec::new();

        if matches!(desc.bus_type, DiskBusType::Nvme) {
            if let Some(nvme) = query_nvme_smart(&handle) {
                health_percent = Some(nvme.health_percent);
                wear_percent = Some(nvme.percentage_used as u16);
                temperature_c = nvme.temperature_c;
                available_spare_pct = Some(nvme.available_spare_pct);
                available_spare_threshold_pct = Some(nvme.available_spare_threshold_pct);
                critical_warning = nvme.critical_warning;
                smart_read_bytes = Some(nvme.read_bytes);
                smart_write_bytes = Some(nvme.write_bytes);
                power_on_hours = Some(nvme.power_on_hours);
                power_cycles = Some(nvme.power_cycles);
                unsafe_shutdowns = Some(nvme.unsafe_shutdowns);
                media_errors = Some(nvme.media_errors);
                controller_busy_minutes = Some(nvme.controller_busy_minutes);
                smart_attributes = nvme.attributes;
            }
        } else if let Some(sata) = query_sata_smart(&handle) {
            health_percent = sata.health_percent;
            wear_percent = sata.wear_percent;
            temperature_c = sata.temperature_c;
            if sata.predict_failure {
                critical_warning = 1;
            }
            smart_read_bytes = sata.smart_read_bytes;
            smart_write_bytes = sata.smart_write_bytes;
            power_on_hours = sata.power_on_hours;
            power_cycles = sata.power_cycles;
            media_errors = sata.media_errors;
            smart_attributes = sata.attributes;
        }

        let health_level = HealthLevel::from_health_pct(health_percent, critical_warning);

        // Compute per-interval read/write deltas using IOCTL_DISK_PERFORMANCE (byte-exact),
        // falling back to SMART counters if perf counters are 0.
        let prev = prev_drives.and_then(|list| list.iter().find(|d| d.disk_index == disk_index));
        let (delta_read_bytes, delta_write_bytes) = if let Some(p) = prev {
            let dr = if perf.bytes_read >= p.perf_read_bytes && perf.bytes_read > 0 {
                perf.bytes_read - p.perf_read_bytes
            } else if let (Some(cr), Some(pr)) = (smart_read_bytes, p.smart_read_bytes) {
                u64::try_from(cr.saturating_sub(pr)).unwrap_or(0)
            } else {
                0
            };
            let dw = if perf.bytes_written >= p.perf_write_bytes && perf.bytes_written > 0 {
                perf.bytes_written - p.perf_write_bytes
            } else if let (Some(cw), Some(pw)) = (smart_write_bytes, p.smart_write_bytes) {
                u64::try_from(cw.saturating_sub(pw)).unwrap_or(0)
            } else {
                0
            };
            (dr, dw)
        } else {
            (0, 0)
        };

        drives.push(PhysicalDriveSnapshot {
            disk_index,
            model: desc.model,
            serial: desc.serial,
            firmware: desc.firmware,
            bus_type: desc.bus_type,
            drive_letters,
            capacity_bytes,
            health_percent,
            wear_percent,
            health_level,
            temperature_c,
            available_spare_pct,
            available_spare_threshold_pct,
            critical_warning,
            smart_read_bytes,
            smart_write_bytes,
            perf_read_bytes: perf.bytes_read,
            perf_write_bytes: perf.bytes_written,
            perf_read_count: perf.read_count,
            perf_write_count: perf.write_count,
            queue_depth: perf.queue_depth,
            delta_read_bytes,
            delta_write_bytes,
            power_on_hours,
            power_cycles,
            unsafe_shutdowns,
            media_errors,
            controller_busy_minutes,
            smart_attributes,
        });
    }

    drives
}

fn query_volume_disk_index(letter: &str) -> Option<u32> {
    let path = format!(r"\\.\{letter}");
    let handle = WinHandle::open_device_query(&path)?;
    // VOLUME_DISK_EXTENTS: NumberOfDiskExtents (4) + pad (4) + DISK_EXTENT { DiskNumber (4), ... }
    let mut out = [0u8; 64];
    let bytes = handle.ioctl_inout(IOCTL_VOLUME_GET_VOLUME_DISK_EXTENTS, &[], &mut out)?;
    if (bytes as usize) < 16 {
        return None;
    }
    let count = read_u32_le(&out, 0);
    if count >= 1 {
        Some(read_u32_le(&out, 8))
    } else {
        None
    }
}

fn query_device_descriptor(handle: &WinHandle) -> Option<DeviceDescriptor> {
    let query = [0u8; 12]; // PropertyId = StorageDeviceProperty (0), QueryType = PropertyStandardQuery (0)
    let mut out = [0u8; 1024];
    let bytes = handle.ioctl_inout(IOCTL_STORAGE_QUERY_PROPERTY, &query, &mut out)? as usize;
    if bytes < 36 {
        return None;
    }

    // STORAGE_DEVICE_DESCRIPTOR offsets (x64):
    // 12: VendorIdOffset (u32)
    // 16: ProductIdOffset (u32)
    // 20: ProductRevisionOffset (u32)
    // 24: SerialNumberOffset (u32)
    // 28: BusType (u32)
    let slice = &out[..bytes];
    let vendor_off = read_u32_le(slice, 12) as usize;
    let product_off = read_u32_le(slice, 16) as usize;
    let rev_off = read_u32_le(slice, 20) as usize;
    let serial_off = read_u32_le(slice, 24) as usize;
    let bus_raw = read_u32_le(slice, 28);

    let vendor = read_c_ascii(slice, vendor_off);
    let product = read_c_ascii(slice, product_off);
    let model = if vendor.is_empty() {
        product
    } else if product.is_empty() {
        vendor
    } else {
        format!("{vendor} {product}")
    };

    Some(DeviceDescriptor {
        model,
        serial: read_c_ascii(slice, serial_off),
        firmware: read_c_ascii(slice, rev_off),
        bus_type: DiskBusType::from_windows_bus_type(bus_raw),
    })
}

fn query_disk_length(handle: &WinHandle) -> Option<u64> {
    // IOCTL_DISK_GET_DRIVE_GEOMETRY_EX (FILE_ANY_ACCESS):
    //   0..24:  DISK_GEOMETRY
    //   24..32: DiskSize (i64)
    let mut geom = [0u8; 64];
    if let Some(bytes) = handle.ioctl_inout(IOCTL_DISK_GET_DRIVE_GEOMETRY_EX, &[], &mut geom)
        && bytes >= 32
    {
        return Some(read_u64_le(&geom, 24));
    }

    let mut out = [0u8; 8];
    let bytes = handle.ioctl_inout(IOCTL_DISK_GET_LENGTH_INFO, &[], &mut out)?;
    if bytes >= 8 {
        Some(read_u64_le(&out, 0))
    } else {
        None
    }
}

fn query_disk_performance(handle: &WinHandle) -> Option<DiskPerfCounters> {
    // DISK_PERFORMANCE (88 bytes on x64):
    // 0..8:   BytesRead (i64)
    // 8..16:  BytesWritten (i64)
    // 16..24: ReadTime (i64)
    // 24..32: WriteTime (i64)
    // 32..40: IdleTime (i64)
    // 40..44: ReadCount (u32)
    // 44..48: WriteCount (u32)
    // 48..52: QueueDepth (u32)
    let mut out = [0u8; 88];
    let bytes = handle.ioctl_inout(IOCTL_DISK_PERFORMANCE, &[], &mut out)?;
    if bytes < 52 {
        return None;
    }
    Some(DiskPerfCounters {
        bytes_read: read_u64_le(&out, 0),
        bytes_written: read_u64_le(&out, 8),
        read_count: read_u32_le(&out, 40) as u64,
        write_count: read_u32_le(&out, 44) as u64,
        queue_depth: read_u32_le(&out, 48),
    })
}
