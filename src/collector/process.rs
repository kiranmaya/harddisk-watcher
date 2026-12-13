use std::collections::HashMap;
use std::ptr;

use windows_sys::Wdk::System::SystemInformation::NtQuerySystemInformation;
use windows_sys::Win32::Foundation::{HANDLE, STATUS_INFO_LENGTH_MISMATCH, UNICODE_STRING};

use crate::models::ProcessSnapshot;

const SYSTEM_PROCESS_INFORMATION_CLASS: i32 = 5;

#[repr(C)]
struct NtSystemProcessInformation {
    next_entry_offset: u32,
    number_of_threads: u32,
    working_set_private_size: i64,
    hard_fault_count: u32,
    number_of_threads_high_watermark: u32,
    cycle_time: u64,
    create_time: i64,
    user_time: i64,
    kernel_time: i64,
    image_name: UNICODE_STRING,
    base_priority: i32,
    unique_process_id: HANDLE,
    inherited_from_unique_process_id: HANDLE,
    handle_count: u32,
    session_id: u32,
    unique_process_key: usize,
    peak_virtual_size: usize,
    virtual_size: usize,
    page_fault_count: u32,
    peak_working_set_size: usize,
    working_set_size: usize,
    quota_peak_paged_pool_usage: usize,
    quota_paged_pool_usage: usize,
    quota_peak_non_paged_pool_usage: usize,
    quota_non_paged_pool_usage: usize,
    pagefile_usage: usize,
    peak_pagefile_usage: usize,
    private_page_count: usize,
    read_operation_count: i64,
    write_operation_count: i64,
    other_operation_count: i64,
    read_transfer_count: i64,
    write_transfer_count: i64,
    other_transfer_count: i64,
}

#[derive(Debug, Clone)]
struct PrevProcessCounters {
    cpu_time_100ns: u64,
    read_ops: u64,
    write_ops: u64,
    read_bytes: u64,
    write_bytes: u64,
    other_bytes: u64,
}

/// Tracks running processes across intervals to compute exact per-minute disk I/O and CPU deltas.
pub struct ProcessTracker {
    prev: HashMap<(u32, i64), PrevProcessCounters>,
    num_logical_cpus: f64,
}

impl Default for ProcessTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ProcessTracker {
    pub fn new() -> Self {
        let num_logical_cpus = std::thread::available_parallelism()
            .map(|n| n.get() as f64)
            .unwrap_or(1.0);
        Self {
            prev: HashMap::new(),
            num_logical_cpus,
        }
    }

    /// Captures all running Windows processes and computes I/O + CPU deltas against the previous sample.
    pub fn capture(&mut self, elapsed_secs: f64) -> Vec<ProcessSnapshot> {
        let raw_list = query_all_processes();
        let mut next_prev = HashMap::with_capacity(raw_list.len());
        let elapsed_100ns = (elapsed_secs.max(0.1) * 10_000_000.0) * self.num_logical_cpus;

        let mut snapshots = Vec::with_capacity(raw_list.len());

        for mut p in raw_list {
            let key = (p.pid, p.create_time_100ns);
            if let Some(prev) = self.prev.get(&key) {
                p.delta_read_bytes = p.read_bytes.saturating_sub(prev.read_bytes);
                p.delta_write_bytes = p.write_bytes.saturating_sub(prev.write_bytes);
                p.delta_other_bytes = p.other_bytes.saturating_sub(prev.other_bytes);
                p.delta_read_ops = p.read_ops.saturating_sub(prev.read_ops);
                p.delta_write_ops = p.write_ops.saturating_sub(prev.write_ops);
                let dcpu = p.cpu_time_100ns.saturating_sub(prev.cpu_time_100ns) as f64;
                p.cpu_percent = ((dcpu / elapsed_100ns) * 100.0).clamp(0.0, 100.0) as f32;
            } else if !self.prev.is_empty() {
                // Newly launched process since last tick: all accumulated I/O happened in this interval.
                p.delta_read_bytes = p.read_bytes;
                p.delta_write_bytes = p.write_bytes;
                p.delta_other_bytes = p.other_bytes;
                p.delta_read_ops = p.read_ops;
                p.delta_write_ops = p.write_ops;
                p.cpu_percent = 0.0;
            }

            next_prev.insert(
                key,
                PrevProcessCounters {
                    cpu_time_100ns: p.cpu_time_100ns,
                    read_ops: p.read_ops,
                    write_ops: p.write_ops,
                    read_bytes: p.read_bytes,
                    write_bytes: p.write_bytes,
                    other_bytes: p.other_bytes,
                },
            );

            snapshots.push(p);
        }

        self.prev = next_prev;

        snapshots.sort_by(|a, b| {
            b.delta_write_bytes
                .cmp(&a.delta_write_bytes)
                .then_with(|| b.delta_read_bytes.cmp(&a.delta_read_bytes))
                .then_with(|| b.write_bytes.cmp(&a.write_bytes))
        });

        snapshots
    }
}

fn query_all_processes() -> Vec<ProcessSnapshot> {
    let mut buf_size: u32 = 1024 * 1024;
    let mut buffer = vec![0u8; buf_size as usize];

    loop {
        let mut return_len: u32 = 0;
        // SAFETY: `buffer` has `buf_size` writable bytes; `NtQuerySystemInformation` writes `SYSTEM_PROCESS_INFORMATION` records.
        let status = unsafe {
            NtQuerySystemInformation(
                SYSTEM_PROCESS_INFORMATION_CLASS,
                buffer.as_mut_ptr().cast(),
                buf_size,
                &mut return_len,
            )
        };

        if status == STATUS_INFO_LENGTH_MISMATCH {
            buf_size = return_len.max(buf_size * 2).saturating_add(64 * 1024);
            buffer.resize(buf_size as usize, 0);
            continue;
        }
        if status < 0 {
            return Vec::new();
        }
        break;
    }

    let mut result = Vec::with_capacity(256);
    let mut offset: usize = 0;
    let entry_size = std::mem::size_of::<NtSystemProcessInformation>();

    while offset + entry_size <= buffer.len() {
        // SAFETY: `offset + entry_size <= buffer.len()`, reading unaligned struct from kernel buffer.
        let info = unsafe {
            ptr::read_unaligned(
                buffer
                    .as_ptr()
                    .add(offset)
                    .cast::<NtSystemProcessInformation>(),
            )
        };

        let pid = info.unique_process_id as usize as u32;
        let parent_pid = info.inherited_from_unique_process_id as usize as u32;
        let name = if pid == 0 {
            "System Idle Process".to_string()
        } else {
            decode_unicode_string(&info.image_name, &buffer).unwrap_or_else(|| "System".to_string())
        };

        let cpu_time_100ns =
            (info.user_time.max(0) as u64).saturating_add(info.kernel_time.max(0) as u64);

        result.push(ProcessSnapshot {
            pid,
            parent_pid,
            name,
            create_time_100ns: info.create_time,
            threads: info.number_of_threads,
            working_set_bytes: info.working_set_size as u64,
            private_bytes: info.private_page_count as u64,
            cpu_time_100ns,
            read_ops: info.read_operation_count.max(0) as u64,
            write_ops: info.write_operation_count.max(0) as u64,
            other_ops: info.other_operation_count.max(0) as u64,
            read_bytes: info.read_transfer_count.max(0) as u64,
            write_bytes: info.write_transfer_count.max(0) as u64,
            other_bytes: info.other_transfer_count.max(0) as u64,
            delta_read_bytes: 0,
            delta_write_bytes: 0,
            delta_other_bytes: 0,
            delta_read_ops: 0,
            delta_write_ops: 0,
            cpu_percent: 0.0,
        });

        if info.next_entry_offset == 0 {
            break;
        }
        let next = offset.saturating_add(info.next_entry_offset as usize);
        if next <= offset {
            break;
        }
        offset = next;
    }

    result
}

fn decode_unicode_string(us: &UNICODE_STRING, backing: &[u8]) -> Option<String> {
    if us.Length == 0 || us.Buffer.is_null() {
        return None;
    }
    let start = us.Buffer as usize;
    let base = backing.as_ptr() as usize;
    let end = base.saturating_add(backing.len());
    let byte_len = us.Length as usize;

    // Verify pointer lies strictly inside the allocated kernel response buffer.
    if start < base || start.saturating_add(byte_len) > end {
        return None;
    }

    let u16_len = byte_len / 2;
    let mut wide = vec![0u16; u16_len];
    // SAFETY: bounds inside `backing` were verified above.
    unsafe {
        ptr::copy_nonoverlapping(us.Buffer, wide.as_mut_ptr(), u16_len);
    }
    let text = String::from_utf16_lossy(&wide);
    let trimmed = text.trim_end_matches('\0');
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}
