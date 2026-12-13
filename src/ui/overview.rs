use chrono::{DateTime, Local, TimeZone};
use egui::{Color32, ProgressBar, RichText, Ui};
use egui_plot::{Corner, Legend, Line, Plot, PlotPoints};

use crate::models::{
    DriveTimePoint, PhysicalDriveSnapshot, ProcessAggregate, VolumeInfo, WearForecast,
    format_bytes_iec, format_capacity_si,
};
use crate::monitor::MonitorViewData;
use crate::ui::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_PURPLE, ACCENT_RED, SERIES_COLORS, TEXT_MUTED,
    badge, card_frame, card_title, format_mb, health_color, stat, temp_color,
};

/// Renders the Overview dashboard: Drive Health Cards, Volume Bars, and Time-Series Charts.
pub fn show_overview(ui: &mut Ui, data: &MonitorViewData) -> Option<String> {
    let mut jump_to_process: Option<String> = None;

    let Some(ref latest) = data.latest else {
        ui.centered_and_justified(|ui| {
            ui.label(
                RichText::new("Collecting initial disk & process snapshot...")
                    .size(16.0)
                    .color(TEXT_MUTED),
            );
        });
        return None;
    };

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| {
            // 1. One health card per physical drive.
            let per_row = latest.drives.len().clamp(1, 2);
            for row in latest.drives.chunks(per_row) {
                ui.columns(per_row, |cols| {
                    for (col, drive) in cols.iter_mut().zip(row) {
                        let forecast = data
                            .forecasts
                            .iter()
                            .find(|f| f.disk_index == drive.disk_index);
                        draw_drive_card(col, drive, forecast);
                    }
                });
                ui.add_space(4.0);
            }

            // 2. Volume space, one full-width row each.
            if !latest.volumes.is_empty() {
                card_frame().show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    card_title(ui, "Volumes");
                    for vol in &latest.volumes {
                        draw_volume_row(ui, vol);
                    }
                });
                ui.add_space(4.0);
            }

            // 3. Activity and temperature.
            ui.columns(2, |cols| {
                card_frame().show(&mut cols[0], |ui| {
                    card_title(ui, "Read & write per sample (MB)");
                    draw_io_rate_plot(ui, latest.drives.as_slice(), &data.drive_series);
                });
                card_frame().show(&mut cols[1], |ui| {
                    card_title(ui, "Temperature (°C)");
                    draw_temperature_plot(ui, latest.drives.as_slice(), &data.drive_series);
                });
            });

            ui.add_space(4.0);

            // 4. Writes accumulated in the window, and who wrote them.
            ui.columns(2, |cols| {
                card_frame().show(&mut cols[0], |ui| {
                    card_title(ui, "Host writes added in this period (GB)");
                    draw_wear_plot(ui, latest.drives.as_slice(), &data.drive_series);
                });
                card_frame().show(&mut cols[1], |ui| {
                    ui.set_width(ui.available_width());
                    card_title(ui, "Top disk-writing processes");
                    if let Some(proc_name) = draw_top_writers_panel(ui, &data.top_processes) {
                        jump_to_process = Some(proc_name);
                    }
                });
            });
        });

    jump_to_process
}

fn draw_drive_card(ui: &mut Ui, drive: &PhysicalDriveSnapshot, forecast: Option<&WearForecast>) {
    let count = |v: Option<u64>| v.map(|c| c.to_string()).unwrap_or_else(|| "-".into());

    card_frame().show(ui, |ui| {
        ui.set_width(ui.available_width());

        let letters = if drive.drive_letters.is_empty() {
            "No letter".to_string()
        } else {
            drive.drive_letters.join(" ")
        };
        ui.add(
            egui::Label::new(
                RichText::new(format!("{letters}  {}", drive.model))
                    .strong()
                    .size(16.0)
                    .color(Color32::WHITE),
            )
            .truncate(),
        );
        ui.add(
            egui::Label::new(
                RichText::new(format!(
                    "{} • {} • Disk {}",
                    format_capacity_si(drive.capacity_bytes),
                    drive.bus_type.label(),
                    drive.disk_index
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            )
            .truncate(),
        )
        .on_hover_text(format!(
            "Firmware: {}\nSerial: {}",
            drive.firmware, drive.serial
        ));

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            let health_txt = match drive.health_percent {
                Some(pct) => format!("Health {pct}% · {}", drive.health_level.label()),
                None => format!("Health {}", drive.health_level.label()),
            };
            badge(ui, &health_txt, health_color(drive.health_level));

            let temp_txt = match drive.temperature_c {
                Some(t) => format!("{t} °C"),
                None => "Temp N/A".to_string(),
            };
            badge(ui, &temp_txt, temp_color(drive.temperature_c));

            if let Some(wear) = drive.wear_percent {
                badge(ui, &format!("Wear {wear}%"), ACCENT_PURPLE);
            }
            if let Some(spare) = drive.available_spare_pct {
                badge(ui, &format!("Spare {spare}%"), ACCENT_GREEN);
            }
        });
        ui.add_space(8.0);

        let reads = drive
            .smart_read_bytes
            .unwrap_or(drive.perf_read_bytes as u128);
        let writes = drive
            .smart_write_bytes
            .unwrap_or(drive.perf_write_bytes as u128);
        let errors_color = match drive.media_errors {
            Some(0) => ACCENT_GREEN,
            Some(_) => ACCENT_RED,
            None => TEXT_MUTED,
        };

        ui.columns(4, |c| {
            stat(
                &mut c[0],
                "Host writes",
                &format_bytes_iec(writes),
                Color32::WHITE,
            );
            stat(
                &mut c[1],
                "Host reads",
                &format_bytes_iec(reads),
                Color32::WHITE,
            );
            stat(
                &mut c[2],
                "Last write",
                &format_mb(drive.delta_write_bytes),
                ACCENT_AMBER,
            );
            stat(
                &mut c[3],
                "Last read",
                &format_mb(drive.delta_read_bytes),
                ACCENT_CYAN,
            );
        });
        ui.add_space(4.0);
        ui.columns(4, |c| {
            let hours = drive
                .power_on_hours
                .map(|h| format!("{h} h"))
                .unwrap_or_else(|| "-".into());
            stat(&mut c[0], "Powered on", &hours, Color32::WHITE);
            stat(
                &mut c[1],
                "Power cycles",
                &count(drive.power_cycles),
                Color32::WHITE,
            );
            stat(
                &mut c[2],
                "Unsafe shutdowns",
                &count(drive.unsafe_shutdowns),
                Color32::WHITE,
            );
            stat(
                &mut c[3],
                "Media errors",
                &count(drive.media_errors),
                errors_color,
            );
        });

        if let Some(f) = forecast {
            ui.add_space(4.0);
            ui.separator();
            let life = match f.estimated_remaining_days {
                Some(days) if days > 100.0 * 365.25 => "100+ years".to_string(),
                Some(days) if days >= 365.0 => format!("{:.1} years", days / 365.25),
                Some(days) => format!("{days:.0} days"),
                None => "calibrating".to_string(),
            };
            ui.label(
                RichText::new(format!(
                    "Writing {:.1} GB/day • Estimated life left: {life}",
                    f.projected_gb_per_day
                ))
                .size(12.0)
                .color(TEXT_MUTED),
            )
            .on_hover_text(format!(
                "Average {:.2} MB/min, peak {:.2} MB/min, {:.2} TB/year",
                f.avg_write_mb_per_min, f.peak_write_mb_per_min, f.projected_tb_per_year
            ));
        }
    });
}

fn draw_volume_row(ui: &mut Ui, vol: &VolumeInfo) {
    let used = vol.total_bytes.saturating_sub(vol.free_bytes);
    let frac = if vol.total_bytes > 0 {
        used as f32 / vol.total_bytes as f32
    } else {
        0.0
    };
    let fill = if frac > 0.90 {
        ACCENT_RED
    } else if frac > 0.78 {
        ACCENT_AMBER
    } else {
        ACCENT_CYAN
    };
    ui.horizontal(|ui| {
        ui.add_sized(
            [28.0, 14.0],
            egui::Label::new(RichText::new(&vol.letter).strong().color(Color32::WHITE)),
        );
        let bar_width = (ui.available_width() - 330.0).max(120.0);
        ui.add(
            ProgressBar::new(frac)
                .desired_width(bar_width)
                .desired_height(10.0)
                .fill(fill),
        );
        ui.label(
            RichText::new(format!("{:.1}%", frac * 100.0))
                .strong()
                .color(fill),
        );
        ui.label(
            RichText::new(format!(
                "{} free of {}",
                format_bytes_iec(vol.free_bytes as u128),
                format_bytes_iec(vol.total_bytes as u128)
            ))
            .size(12.0)
            .color(TEXT_MUTED),
        );
    });
}

/// Common time-axis chart setup. Zoom/scroll are off so the mouse wheel scrolls the page.
fn time_plot(id: &'static str) -> Plot<'static> {
    Plot::new(id)
        .height(220.0)
        .allow_scroll(false)
        .allow_zoom(false)
        .allow_drag(false)
        .legend(Legend::default().position(Corner::LeftTop))
        .x_axis_formatter(|mark, _range| format_epoch_axis(mark.value))
}

fn drive_label(drives: &[PhysicalDriveSnapshot], disk_idx: u32) -> String {
    drives
        .iter()
        .find(|d| d.disk_index == disk_idx && !d.drive_letters.is_empty())
        .map(|d| d.drive_letters.join("/"))
        .unwrap_or_else(|| format!("Disk {disk_idx}"))
}

fn draw_io_rate_plot(
    ui: &mut Ui,
    drives: &[PhysicalDriveSnapshot],
    drive_series: &[(u32, Vec<DriveTimePoint>)],
) {
    time_plot("disk_io_rate_plot")
        .include_y(0.0)
        .show(ui, |plot_ui| {
            for (i, (disk_idx, series)) in drive_series.iter().enumerate() {
                let label = drive_label(drives, *disk_idx);
                let write_pts: Vec<[f64; 2]> = series
                    .iter()
                    .map(|p| [p.timestamp.timestamp() as f64, p.delta_write_mb])
                    .collect();
                let read_pts: Vec<[f64; 2]> = series
                    .iter()
                    .map(|p| [p.timestamp.timestamp() as f64, p.delta_read_mb])
                    .collect();

                plot_ui.line(
                    Line::new(format!("{label} write"), PlotPoints::from(write_pts))
                        .color(SERIES_COLORS[(i * 2) % SERIES_COLORS.len()])
                        .width(2.0),
                );
                plot_ui.line(
                    Line::new(format!("{label} read"), PlotPoints::from(read_pts))
                        .color(SERIES_COLORS[(i * 2 + 1) % SERIES_COLORS.len()])
                        .width(1.5),
                );
            }
        });
}

fn draw_temperature_plot(
    ui: &mut Ui,
    drives: &[PhysicalDriveSnapshot],
    drive_series: &[(u32, Vec<DriveTimePoint>)],
) {
    time_plot("disk_temp_plot")
        .include_y(20.0)
        .include_y(60.0)
        .show(ui, |plot_ui| {
            for (i, (disk_idx, series)) in drive_series.iter().enumerate() {
                let pts: Vec<[f64; 2]> = series
                    .iter()
                    .filter_map(|p| {
                        p.temperature_c
                            .map(|t| [p.timestamp.timestamp() as f64, t as f64])
                    })
                    .collect();

                plot_ui.line(
                    Line::new(drive_label(drives, *disk_idx), PlotPoints::from(pts))
                        .color(SERIES_COLORS[i % SERIES_COLORS.len()])
                        .width(2.0),
                );
            }
        });
}

fn draw_wear_plot(
    ui: &mut Ui,
    drives: &[PhysicalDriveSnapshot],
    drive_series: &[(u32, Vec<DriveTimePoint>)],
) {
    time_plot("disk_wear_plot")
        .include_y(0.0)
        .include_y(1.0)
        .show(ui, |plot_ui| {
            for (i, (disk_idx, series)) in drive_series.iter().enumerate() {
                // Relative to the first sample: lifetime totals differ by tens of TB
                // between drives and would flatten every line.
                let base = series.iter().find_map(|p| p.smart_write_gb).unwrap_or(0.0);
                let pts: Vec<[f64; 2]> = series
                    .iter()
                    .filter_map(|p| {
                        p.smart_write_gb
                            .map(|gb| [p.timestamp.timestamp() as f64, gb - base])
                    })
                    .collect();

                plot_ui.line(
                    Line::new(drive_label(drives, *disk_idx), PlotPoints::from(pts))
                        .color(SERIES_COLORS[i % SERIES_COLORS.len()])
                        .width(2.0),
                );
            }
        });
}

/// Ranked list with a proportional bar per process; click a name to open its history.
fn draw_top_writers_panel(ui: &mut Ui, top: &[ProcessAggregate]) -> Option<String> {
    let mut clicked_process = None;

    if top.is_empty() {
        ui.label(
            RichText::new("Waiting for process I/O deltas...")
                .color(TEXT_MUTED)
                .size(12.5),
        );
        return None;
    }

    let max = top
        .iter()
        .map(|p| p.total_delta_write_bytes)
        .max()
        .unwrap_or(0)
        .max(1) as f32;

    for (i, p) in top.iter().take(8).enumerate() {
        ui.horizontal(|ui| {
            ui.allocate_ui_with_layout(
                egui::vec2(170.0, 20.0),
                egui::Layout::left_to_right(egui::Align::Center),
                |ui| {
                    ui.set_min_width(170.0);
                    let link = egui::Link::new(RichText::new(&p.name).size(12.5));
                    if ui.add(link).clicked() {
                        clicked_process = Some(p.name.clone());
                    }
                },
            );
            let bar_width = (ui.available_width() - 90.0).max(60.0);
            ui.add(
                ProgressBar::new(p.total_delta_write_bytes as f32 / max)
                    .desired_width(bar_width)
                    .desired_height(8.0)
                    .fill(SERIES_COLORS[i % SERIES_COLORS.len()]),
            );
            ui.label(RichText::new(format_mb(p.total_delta_write_bytes)).size(12.0))
                .on_hover_text(format!(
                    "Read {} • CPU {:.1}%",
                    format_mb(p.total_delta_read_bytes),
                    p.avg_cpu_percent
                ));
        });
    }

    clicked_process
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
