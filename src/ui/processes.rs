use chrono::{DateTime, Local, TimeZone};
use egui::{Color32, RichText, Ui};
use egui_extras::{Column, TableBuilder};
use egui_plot::{CoordinatesFormatter, Corner, Legend, Line, Plot, PlotPoints};

use crate::models::{ProcessSnapshot, format_bytes_iec};
use crate::monitor::MonitorViewData;
use crate::ui::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, TEXT_MUTED, card_frame, format_mb,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProcessSortColumn {
    DeltaWrite,
    DeltaRead,
    WriteShare,
    WriteOps,
    Cpu,
    Memory,
    TotalWrite,
    Pid,
    Name,
}

pub struct ProcessTabState {
    pub search: String,
    pub active_io_only: bool,
    pub sort_col: ProcessSortColumn,
    pub sort_desc: bool,
}

impl Default for ProcessTabState {
    fn default() -> Self {
        Self {
            search: String::new(),
            active_io_only: false,
            sort_col: ProcessSortColumn::DeltaWrite,
            sort_desc: true,
        }
    }
}

/// Renders the Processes tab with sortable running process table + per-process time-series chart.
/// Returns `Some(process_name)` if the user clicked a process to change chart selection.
pub fn show_processes(
    ui: &mut Ui,
    data: &MonitorViewData,
    state: &mut ProcessTabState,
) -> Option<String> {
    let mut newly_selected: Option<String> = None;

    let Some(ref latest) = data.latest else {
        ui.label(RichText::new("No process snapshot yet...").color(TEXT_MUTED));
        return None;
    };

    // Top filter bar
    ui.horizontal(|ui| {
        ui.label("Search:");
        ui.add(
            egui::TextEdit::singleline(&mut state.search)
                .hint_text("Process name or PID...")
                .desired_width(220.0),
        );
        if !state.search.is_empty() && ui.small_button("Clear").clicked() {
            state.search.clear();
        }
        ui.separator();
        ui.checkbox(&mut state.active_io_only, "Active Disk I/O Only");
        ui.separator();

        let total_procs = latest.processes.len();
        let active_writers = latest
            .processes
            .iter()
            .filter(|p| p.delta_write_bytes > 0)
            .count();
        ui.label(
            RichText::new(format!(
                "Running: {total_procs}  •  Active writers last interval: {active_writers}  •  Total Δ Write: {}  •  Total Δ Read: {}",
                format_mb(latest.total_delta_write_bytes),
                format_mb(latest.total_delta_read_bytes)
            ))
            .size(12.0)
            .color(TEXT_MUTED),
        );
    });

    ui.add_space(6.0);

    // Selected process historical chart
    if let Some(ref selected_name) = data.selected_process_name {
        card_frame().show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Process I/O History: {selected_name}"))
                        .strong()
                        .color(ACCENT_CYAN)
                        .size(14.0),
                );
                ui.label(
                    RichText::new(format!("({} samples)", data.selected_process_series.len()))
                        .size(12.0)
                        .color(TEXT_MUTED),
                );
            });

            let write_pts: Vec<[f64; 2]> = data
                .selected_process_series
                .iter()
                .map(|p| [p.timestamp.timestamp() as f64, p.delta_write_mb])
                .collect();
            let read_pts: Vec<[f64; 2]> = data
                .selected_process_series
                .iter()
                .map(|p| [p.timestamp.timestamp() as f64, p.delta_read_mb])
                .collect();
            let cpu_pts: Vec<[f64; 2]> = data
                .selected_process_series
                .iter()
                .map(|p| [p.timestamp.timestamp() as f64, p.cpu_percent as f64])
                .collect();

            Plot::new("selected_process_plot")
                .height(175.0)
                .include_y(0.0)
                .legend(Legend::default())
                .x_axis_formatter(|mark, _range| format_epoch_axis(mark.value))
                .coordinates_formatter(
                    Corner::LeftTop,
                    CoordinatesFormatter::new(|pt, _| {
                        format!("{} -> {:.2}", format_epoch_axis(pt.x), pt.y)
                    }),
                )
                .show(ui, |plot_ui| {
                    plot_ui.line(
                        Line::new("Write (MB)", PlotPoints::from(write_pts))
                            .color(ACCENT_AMBER)
                            .width(2.0),
                    );
                    plot_ui.line(
                        Line::new("Read (MB)", PlotPoints::from(read_pts))
                            .color(ACCENT_CYAN)
                            .width(1.6),
                    );
                    plot_ui.line(
                        Line::new("CPU (%)", PlotPoints::from(cpu_pts))
                            .color(ACCENT_GREEN)
                            .width(1.4),
                    );
                });
        });
        ui.add_space(6.0);
    }

    // Filter + sort processes
    let query = state.search.trim().to_lowercase();
    let mut rows: Vec<&ProcessSnapshot> = latest
        .processes
        .iter()
        .filter(|p| {
            if state.active_io_only && p.delta_write_bytes == 0 && p.delta_read_bytes == 0 {
                return false;
            }
            if query.is_empty() {
                return true;
            }
            p.name.to_lowercase().contains(&query) || p.pid.to_string().contains(&query)
        })
        .collect();

    sort_processes(&mut rows, state.sort_col, state.sort_desc);

    let total_dw = latest.total_delta_write_bytes.max(1) as f64;
    let selected_ref = data.selected_process_name.as_deref();

    card_frame().show(ui, |ui| {
        let avail_height = ui.available_height().max(260.0);
        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .resizable(true)
            .max_scroll_height(avail_height)
            .column(Column::initial(64.0).at_least(50.0)) // PID
            .column(Column::initial(210.0).at_least(120.0)) // Name
            .column(Column::initial(105.0).at_least(80.0)) // Delta Write
            .column(Column::initial(105.0).at_least(80.0)) // Delta Read
            .column(Column::initial(85.0).at_least(65.0)) // Write Share %
            .column(Column::initial(80.0).at_least(65.0)) // Write Ops
            .column(Column::initial(70.0).at_least(55.0)) // CPU %
            .column(Column::initial(90.0).at_least(70.0)) // RAM
            .column(Column::initial(105.0).at_least(85.0)) // Total Written
            .column(Column::remainder().at_least(60.0)) // Threads
            .header(22.0, |mut header| {
                sort_header(&mut header, "PID", ProcessSortColumn::Pid, state);
                sort_header(&mut header, "Process Name", ProcessSortColumn::Name, state);
                sort_header(&mut header, "Δ Write", ProcessSortColumn::DeltaWrite, state);
                sort_header(&mut header, "Δ Read", ProcessSortColumn::DeltaRead, state);
                sort_header(&mut header, "Write %", ProcessSortColumn::WriteShare, state);
                sort_header(&mut header, "W Ops", ProcessSortColumn::WriteOps, state);
                sort_header(&mut header, "CPU %", ProcessSortColumn::Cpu, state);
                sort_header(&mut header, "RAM", ProcessSortColumn::Memory, state);
                sort_header(
                    &mut header,
                    "Total Write",
                    ProcessSortColumn::TotalWrite,
                    state,
                );
                header.col(|ui| {
                    ui.strong("Threads");
                });
            })
            .body(|body| {
                body.rows(20.0, rows.len(), |mut row| {
                    let p = rows[row.index()];
                    let is_selected = selected_ref == Some(p.name.as_str());

                    row.col(|ui| {
                        ui.label(
                            RichText::new(format!("{}", p.pid))
                                .color(TEXT_MUTED)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        let resp = ui.selectable_label(
                            is_selected,
                            RichText::new(&p.name)
                                .color(if is_selected {
                                    ACCENT_CYAN
                                } else {
                                    Color32::WHITE
                                })
                                .size(12.0),
                        );
                        if resp.clicked() {
                            newly_selected = Some(p.name.clone());
                        }
                    });
                    row.col(|ui| {
                        let col = if p.delta_write_bytes >= 10 * 1024 * 1024 {
                            ACCENT_AMBER
                        } else if p.delta_write_bytes > 0 {
                            Color32::WHITE
                        } else {
                            TEXT_MUTED
                        };
                        ui.label(
                            RichText::new(format_mb(p.delta_write_bytes))
                                .color(col)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        let col = if p.delta_read_bytes > 0 {
                            ACCENT_CYAN
                        } else {
                            TEXT_MUTED
                        };
                        ui.label(
                            RichText::new(format_mb(p.delta_read_bytes))
                                .color(col)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        let share = if latest.total_delta_write_bytes > 0 {
                            (p.delta_write_bytes as f64 / total_dw) * 100.0
                        } else {
                            0.0
                        };
                        ui.label(
                            RichText::new(if share >= 0.1 {
                                format!("{share:.1}%")
                            } else {
                                "-".into()
                            })
                            .color(if share >= 25.0 {
                                ACCENT_AMBER
                            } else {
                                TEXT_MUTED
                            })
                            .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format!("{}", p.delta_write_ops)).size(12.0));
                    });
                    row.col(|ui| {
                        let col = if p.cpu_percent >= 20.0 {
                            ACCENT_PURPLE
                        } else if p.cpu_percent >= 1.0 {
                            ACCENT_GREEN
                        } else {
                            TEXT_MUTED
                        };
                        ui.label(
                            RichText::new(format!("{:.1}%", p.cpu_percent))
                                .color(col)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(format_bytes_iec(p.working_set_bytes as u128)).size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(format_bytes_iec(p.write_bytes as u128))
                                .color(TEXT_MUTED)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format!("{}", p.threads)).size(12.0));
                    });
                });
            });
    });

    newly_selected
}

fn sort_header(
    header: &mut egui_extras::TableRow<'_, '_>,
    label: &str,
    col: ProcessSortColumn,
    state: &mut ProcessTabState,
) {
    header.col(|ui| {
        let arrow = if state.sort_col == col {
            if state.sort_desc { " ⏷" } else { " ⏶" }
        } else {
            ""
        };
        if ui
            .button(RichText::new(format!("{label}{arrow}")).strong().size(12.0))
            .clicked()
        {
            if state.sort_col == col {
                state.sort_desc = !state.sort_desc;
            } else {
                state.sort_col = col;
                state.sort_desc = !matches!(col, ProcessSortColumn::Name | ProcessSortColumn::Pid);
            }
        }
    });
}

fn sort_processes(rows: &mut [&ProcessSnapshot], col: ProcessSortColumn, desc: bool) {
    rows.sort_by(|a, b| {
        let ord = match col {
            ProcessSortColumn::DeltaWrite => a.delta_write_bytes.cmp(&b.delta_write_bytes),
            ProcessSortColumn::DeltaRead => a.delta_read_bytes.cmp(&b.delta_read_bytes),
            ProcessSortColumn::WriteShare => a.delta_write_bytes.cmp(&b.delta_write_bytes),
            ProcessSortColumn::WriteOps => a.delta_write_ops.cmp(&b.delta_write_ops),
            ProcessSortColumn::Cpu => a
                .cpu_percent
                .partial_cmp(&b.cpu_percent)
                .unwrap_or(std::cmp::Ordering::Equal),
            ProcessSortColumn::Memory => a.working_set_bytes.cmp(&b.working_set_bytes),
            ProcessSortColumn::TotalWrite => a.write_bytes.cmp(&b.write_bytes),
            ProcessSortColumn::Pid => a.pid.cmp(&b.pid),
            ProcessSortColumn::Name => a.name.to_lowercase().cmp(&b.name.to_lowercase()),
        };
        if desc { ord.reverse() } else { ord }
    });
}

fn format_epoch_axis(epoch_secs: f64) -> String {
    let secs = epoch_secs as i64;
    if let Some(dt) = DateTime::from_timestamp(secs, 0) {
        let local: DateTime<Local> = Local.from_utc_datetime(&dt.naive_utc());
        local.format("%H:%M").to_string()
    } else {
        String::new()
    }
}
