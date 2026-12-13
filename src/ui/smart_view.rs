use egui::{Color32, RichText, Ui};
use egui_extras::{Column, TableBuilder};

use crate::models::{format_bytes_iec, format_capacity_si};
use crate::monitor::MonitorViewData;
use crate::ui::theme::{TEXT_MUTED, badge, card_frame, health_color, temp_color};

/// Renders the CrystalDiskInfo-style SMART & NVMe attribute inspector tab.
pub fn show_smart_inspector(ui: &mut Ui, data: &MonitorViewData, selected_disk_index: &mut u32) {
    let Some(ref latest) = data.latest else {
        ui.label(RichText::new("Waiting for drive telemetry...").color(TEXT_MUTED));
        return;
    };

    if latest.drives.is_empty() {
        ui.label(RichText::new("No physical drives detected.").color(TEXT_MUTED));
        return;
    }

    if !latest
        .drives
        .iter()
        .any(|d| d.disk_index == *selected_disk_index)
    {
        *selected_disk_index = latest.drives[0].disk_index;
    }

    // Drive selector strip
    ui.horizontal_wrapped(|ui| {
        for d in &latest.drives {
            let letters = if d.drive_letters.is_empty() {
                format!("Disk {}", d.disk_index)
            } else {
                d.drive_letters.join(",")
            };
            let health_s = d
                .health_percent
                .map(|p| format!("{p}%"))
                .unwrap_or_else(|| "?".into());
            let temp_s = d
                .temperature_c
                .map(|t| format!("{t}°C"))
                .unwrap_or_else(|| "-".into());
            let label = format!("[{letters}] {}  ({health_s} • {temp_s})", d.model);
            let selected = *selected_disk_index == d.disk_index;
            if ui
                .selectable_label(selected, RichText::new(label).strong())
                .clicked()
            {
                *selected_disk_index = d.disk_index;
            }
        }
    });

    ui.add_space(8.0);

    let Some(drive) = latest
        .drives
        .iter()
        .find(|d| d.disk_index == *selected_disk_index)
    else {
        return;
    };

    // Drive Banner Card (CrystalDiskInfo-inspired)
    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            ui.vertical(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} : {}",
                        drive.model,
                        format_capacity_si(drive.capacity_bytes)
                    ))
                    .strong()
                    .size(18.0),
                );
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    let health_txt = match drive.health_percent {
                        Some(p) => format!("Health: {} {p}%", drive.health_level.label()),
                        None => format!("Health: {}", drive.health_level.label()),
                    };
                    badge(ui, &health_txt, health_color(drive.health_level));

                    let temp_txt = match drive.temperature_c {
                        Some(t) => format!("Temperature: {t} °C"),
                        None => "Temperature: N/A".to_string(),
                    };
                    badge(ui, &temp_txt, temp_color(drive.temperature_c));
                });
            });

            ui.add_space(24.0);

            egui::Grid::new("smart_header_grid")
                .num_columns(4)
                .spacing([18.0, 4.0])
                .show(ui, |ui| {
                    ui.label(RichText::new("Firmware:").color(TEXT_MUTED).size(12.0));
                    ui.label(RichText::new(&drive.firmware).size(12.0));
                    ui.label(
                        RichText::new("Total Host Reads:")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                    ui.label(
                        RichText::new(
                            drive
                                .smart_read_bytes
                                .map(format_bytes_iec)
                                .unwrap_or_else(|| "-".into()),
                        )
                        .strong()
                        .size(12.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Serial Number:").color(TEXT_MUTED).size(12.0));
                    ui.label(RichText::new(&drive.serial).size(12.0));
                    ui.label(
                        RichText::new("Total Host Writes:")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                    ui.label(
                        RichText::new(
                            drive
                                .smart_write_bytes
                                .map(format_bytes_iec)
                                .unwrap_or_else(|| "-".into()),
                        )
                        .strong()
                        .size(12.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Interface:").color(TEXT_MUTED).size(12.0));
                    ui.label(RichText::new(drive.bus_type.label()).size(12.0));
                    ui.label(
                        RichText::new("Power On Count:")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                    ui.label(
                        RichText::new(
                            drive
                                .power_cycles
                                .map(|c| format!("{c} count"))
                                .unwrap_or_else(|| "-".into()),
                        )
                        .size(12.0),
                    );
                    ui.end_row();

                    ui.label(RichText::new("Drive Letter:").color(TEXT_MUTED).size(12.0));
                    ui.label(
                        RichText::new(if drive.drive_letters.is_empty() {
                            "-".into()
                        } else {
                            drive.drive_letters.join(", ")
                        })
                        .size(12.0),
                    );
                    ui.label(
                        RichText::new("Power On Hours:")
                            .color(TEXT_MUTED)
                            .size(12.0),
                    );
                    ui.label(
                        RichText::new(
                            drive
                                .power_on_hours
                                .map(|h| format!("{h} hours"))
                                .unwrap_or_else(|| "-".into()),
                        )
                        .size(12.0),
                    );
                    ui.end_row();
                });
        });
    });

    ui.add_space(8.0);

    // SMART Attribute Table
    card_frame().show(ui, |ui| {
        let avail_h = ui.available_height().max(260.0);
        TableBuilder::new(ui)
            .striped(true)
            .cell_layout(egui::Layout::left_to_right(egui::Align::Center))
            .resizable(true)
            .max_scroll_height(avail_h)
            .column(Column::initial(64.0).at_least(50.0)) // Status
            .column(Column::initial(48.0).at_least(40.0)) // ID
            .column(Column::initial(280.0).at_least(180.0)) // Attribute Name
            .column(Column::initial(65.0).at_least(50.0)) // Current
            .column(Column::initial(65.0).at_least(50.0)) // Worst
            .column(Column::initial(150.0).at_least(120.0)) // Raw Hex
            .column(Column::remainder().at_least(160.0)) // Decoded
            .header(22.0, |mut header| {
                header.col(|ui| {
                    ui.strong("Status");
                });
                header.col(|ui| {
                    ui.strong("ID");
                });
                header.col(|ui| {
                    ui.strong("Attribute Name");
                });
                header.col(|ui| {
                    ui.strong("Current");
                });
                header.col(|ui| {
                    ui.strong("Worst");
                });
                header.col(|ui| {
                    ui.strong("Raw Values");
                });
                header.col(|ui| {
                    ui.strong("Decoded");
                });
            })
            .body(|body| {
                body.rows(20.0, drive.smart_attributes.len(), |mut row| {
                    let attr = &drive.smart_attributes[row.index()];
                    let st_color = health_color(attr.status);
                    row.col(|ui| {
                        ui.label(
                            RichText::new(attr.status.label())
                                .color(st_color)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(format!("{:02X}", attr.id))
                                .monospace()
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&attr.name).color(Color32::WHITE).size(12.0));
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(
                                attr.current
                                    .map(|v| format!("{v}"))
                                    .unwrap_or_else(|| "-".into()),
                            )
                            .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(
                                attr.worst
                                    .map(|v| format!("{v}"))
                                    .unwrap_or_else(|| "-".into()),
                            )
                            .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(
                            RichText::new(&attr.raw_hex)
                                .monospace()
                                .color(TEXT_MUTED)
                                .size(12.0),
                        );
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&attr.decoded).size(12.0));
                    });
                });
            });
    });
}
