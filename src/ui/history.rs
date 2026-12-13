use egui::{Color32, RichText, Ui};
use egui_extras::{Column, TableBuilder};

use crate::models::{FullSnapshot, format_bytes_iec};
use crate::monitor::{MonitorViewData, ViewerClient};
use crate::ui::theme::{
    ACCENT_AMBER, ACCENT_CYAN, TEXT_MUTED, card_frame, format_local_full, format_mb,
};

#[derive(Default)]
pub struct HistoryTabState {
    pub selected_snapshot_id: Option<i64>,
    pub loaded_detail: Option<FullSnapshot>,
    pub status_message: Option<String>,
}

/// Renders the minute-by-minute snapshot timeline and historical snapshot inspector.
pub fn show_history(
    ui: &mut Ui,
    client: &ViewerClient,
    data: &MonitorViewData,
    state: &mut HistoryTabState,
) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "Stored Snapshots: {}  •  Database: {}",
                data.total_snapshots,
                client.db_path().display()
            ))
            .size(12.5)
            .color(TEXT_MUTED),
        );

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("Prune > 30 Days").clicked() {
                match client.prune_older_than_days(30) {
                    Ok(n) => state.status_message = Some(format!("Pruned {n} old snapshots.")),
                    Err(e) => state.status_message = Some(format!("Prune error: {e}")),
                }
            }
            if ui.button("Export CSV").clicked() {
                let csv_path = client
                    .db_path()
                    .with_file_name("harddisk_watcher_export.csv");
                match client.export_csv(&csv_path) {
                    Ok(rows) => {
                        state.status_message =
                            Some(format!("Exported {rows} rows to {}", csv_path.display()));
                    }
                    Err(e) => state.status_message = Some(format!("Export error: {e}")),
                }
            }
        });
    });

    if let Some(ref msg) = state.status_message {
        ui.add_space(4.0);
        ui.label(RichText::new(msg).color(ACCENT_CYAN).size(12.0));
    }

    ui.add_space(6.0);

    ui.columns(2, |cols| {
        // Left: Snapshot list
        card_frame().show(&mut cols[0], |ui| {
            // Keep the card border inside its column.
            ui.set_max_width(ui.available_width() - 4.0);
            ui.label(
                RichText::new("Minute-by-Minute Snapshots")
                    .strong()
                    .size(14.0),
            );
            ui.add_space(4.0);
            let h = ui.available_height().max(300.0);
            TableBuilder::new(ui)
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .resizable(true)
                .max_scroll_height(h)
                .column(Column::initial(46.0).at_least(36.0))
                .column(Column::initial(145.0).at_least(120.0))
                .column(Column::initial(78.0).at_least(60.0))
                .column(Column::initial(78.0).at_least(60.0))
                .column(Column::remainder().at_least(110.0).clip(true))
                .header(22.0, |mut header| {
                    header.col(|ui| {
                        ui.strong("#");
                    });
                    header.col(|ui| {
                        ui.strong("Local Time");
                    });
                    header.col(|ui| {
                        ui.strong("Δ Write");
                    });
                    header.col(|ui| {
                        ui.strong("Δ Read");
                    });
                    header.col(|ui| {
                        ui.strong("Top Writer");
                    });
                })
                .body(|body| {
                    body.rows(20.0, data.history_summaries.len(), |mut row| {
                        let s = &data.history_summaries[row.index()];
                        let is_sel = state.selected_snapshot_id == Some(s.id);
                        row.set_selected(is_sel);

                        row.col(|ui| {
                            if ui
                                .selectable_label(
                                    is_sel,
                                    RichText::new(format!("{}", s.id)).size(12.0),
                                )
                                .clicked()
                            {
                                state.selected_snapshot_id = Some(s.id);
                                state.loaded_detail =
                                    client.load_snapshot_detail(s.id).ok().flatten();
                            }
                        });
                        row.col(|ui| {
                            if ui
                                .selectable_label(
                                    is_sel,
                                    RichText::new(format_local_full(s.timestamp)).size(12.0),
                                )
                                .clicked()
                            {
                                state.selected_snapshot_id = Some(s.id);
                                state.loaded_detail =
                                    client.load_snapshot_detail(s.id).ok().flatten();
                            }
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format_mb(s.total_delta_write_bytes))
                                    .color(ACCENT_AMBER)
                                    .size(12.0),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format_mb(s.total_delta_read_bytes))
                                    .color(ACCENT_CYAN)
                                    .size(12.0),
                            );
                        });
                        row.col(|ui| {
                            let top = match &s.top_writer_name {
                                Some(name) if s.top_writer_bytes > 0 => {
                                    format!("{name} ({})", format_mb(s.top_writer_bytes))
                                }
                                _ => "-".into(),
                            };
                            ui.label(RichText::new(top).size(12.0).color(Color32::LIGHT_GRAY));
                        });
                    });
                });
        });

        // Right: Selected snapshot detail
        card_frame().show(&mut cols[1], |ui| {
            // Keep the card border inside its column.
            ui.set_max_width(ui.available_width() - 4.0);
            let detail = state.loaded_detail.as_ref().or(data.latest.as_ref());
            let Some(snap) = detail else {
                ui.label(RichText::new("Select a snapshot row to inspect.").color(TEXT_MUTED));
                return;
            };

            ui.label(
                RichText::new(format!(
                    "Snapshot #{} — {}",
                    snap.id,
                    format_local_full(snap.timestamp)
                ))
                .strong()
                .size(14.0),
            );
            ui.add_space(4.0);

            for d in &snap.drives {
                ui.label(
                    RichText::new(format!(
                        "[{}] {} • Health: {}% • Temp: {}°C • ΔW: {} • ΔR: {}",
                        d.drive_letters.join(","),
                        d.model,
                        d.health_percent
                            .map(|p| p.to_string())
                            .unwrap_or_else(|| "?".into()),
                        d.temperature_c
                            .map(|t| t.to_string())
                            .unwrap_or_else(|| "?".into()),
                        format_mb(d.delta_write_bytes),
                        format_mb(d.delta_read_bytes)
                    ))
                    .size(12.0),
                );
            }

            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!(
                    "Top Running Processes ({} total)",
                    snap.processes.len()
                ))
                .strong()
                .size(13.0),
            );

            let h = ui.available_height().max(240.0);
            TableBuilder::new(ui)
                .id_salt("snapshot_processes")
                .striped(true)
                .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
                .max_scroll_height(h)
                .column(Column::initial(55.0).at_least(45.0))
                .column(Column::initial(160.0).at_least(100.0))
                .column(Column::initial(85.0).at_least(65.0))
                .column(Column::initial(85.0).at_least(65.0))
                .column(Column::remainder().at_least(65.0).clip(true))
                .header(20.0, |mut header| {
                    header.col(|ui| {
                        ui.strong("PID");
                    });
                    header.col(|ui| {
                        ui.strong("Process");
                    });
                    header.col(|ui| {
                        ui.strong("Δ Write");
                    });
                    header.col(|ui| {
                        ui.strong("Δ Read");
                    });
                    header.col(|ui| {
                        ui.strong("RAM");
                    });
                })
                .body(|body| {
                    body.rows(19.0, snap.processes.len(), |mut row| {
                        let p = &snap.processes[row.index()];
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format!("{}", p.pid))
                                    .color(TEXT_MUTED)
                                    .size(11.5),
                            );
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(&p.name).size(11.5));
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format_mb(p.delta_write_bytes))
                                    .color(if p.delta_write_bytes > 0 {
                                        ACCENT_AMBER
                                    } else {
                                        TEXT_MUTED
                                    })
                                    .size(11.5),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format_mb(p.delta_read_bytes))
                                    .color(if p.delta_read_bytes > 0 {
                                        ACCENT_CYAN
                                    } else {
                                        TEXT_MUTED
                                    })
                                    .size(11.5),
                            );
                        });
                        row.col(|ui| {
                            ui.label(
                                RichText::new(format_bytes_iec(p.working_set_bytes as u128))
                                    .size(11.5),
                            );
                        });
                    });
                });
        });
    });
}
