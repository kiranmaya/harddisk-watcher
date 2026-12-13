pub mod history;
pub mod overview;
pub mod processes;
pub mod smart_view;
pub mod theme;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use eframe::egui;
use egui::RichText;

use crate::monitor::ViewerClient;
use crate::ui::history::{HistoryTabState, show_history};
use crate::ui::overview::show_overview;
use crate::ui::processes::{ProcessTabState, show_processes};
use crate::ui::smart_view::show_smart_inspector;
use crate::ui::theme::{
    ACCENT_AMBER, ACCENT_CYAN, ACCENT_GREEN, ACCENT_RED, BG_HEADER, TEXT_MUTED, badge,
    format_local_hms,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tab {
    Overview,
    Processes,
    Smart,
    History,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimeWindow {
    Hours1,
    Hours6,
    Hours24,
    All,
}

impl TimeWindow {
    fn as_hours(self) -> Option<i64> {
        match self {
            Self::Hours1 => Some(1),
            Self::Hours6 => Some(6),
            Self::Hours24 => Some(24),
            Self::All => None,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Hours1 => "1h",
            Self::Hours6 => "6h",
            Self::Hours24 => "24h",
            Self::All => "All",
        }
    }
}

pub struct WatcherApp {
    client: ViewerClient,
    active_tab: Tab,
    time_window: TimeWindow,
    selected_disk_index: u32,
    process_state: ProcessTabState,
    history_state: HistoryTabState,
    ui_error: Option<String>,
}

impl WatcherApp {
    pub fn launch(db_path: PathBuf, config_path: Option<PathBuf>) -> anyhow::Result<()> {
        let options = eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([1400.0, 890.0])
                .with_min_inner_size([1060.0, 640.0])
                .with_title("HardDisk Watcher"),
            ..Default::default()
        };

        eframe::run_native(
            "HardDisk Watcher",
            options,
            Box::new(move |cc| {
                theme::apply(&cc.egui_ctx);
                let ctx_clone = cc.egui_ctx.clone();
                let repaint_hook: Arc<dyn Fn() + Send + Sync> =
                    Arc::new(move || ctx_clone.request_repaint());

                let client = ViewerClient::connect(db_path, config_path, Some(repaint_hook))
                    .expect("failed to connect HardDisk Watcher UI to database");

                Ok(Box::new(Self {
                    client,
                    active_tab: Tab::Overview,
                    time_window: TimeWindow::Hours24,
                    selected_disk_index: 0,
                    process_state: ProcessTabState::default(),
                    history_state: HistoryTabState::default(),
                    ui_error: None,
                }))
            }),
        )
        .map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;

        Ok(())
    }
}

impl eframe::App for WatcherApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        ctx.request_repaint_after(Duration::from_secs(2));

        let data = self.client.view_data();

        let header_frame = egui::Frame::NONE
            .fill(BG_HEADER)
            .inner_margin(egui::Margin::symmetric(14, 10));
        egui::Panel::top("top_toolbar")
            .frame(header_frame)
            .show(ui, |ui| {
                // Row 1: title, tabs, service status.
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("HardDisk Watcher")
                            .strong()
                            .size(18.0)
                            .color(ACCENT_CYAN),
                    );
                    ui.add_space(16.0);

                    for (tab, label) in [
                        (Tab::Overview, "Overview"),
                        (Tab::Processes, "Processes"),
                        (Tab::Smart, "SMART"),
                        (Tab::History, "History"),
                    ] {
                        if ui
                            .selectable_label(
                                self.active_tab == tab,
                                RichText::new(label).strong().size(14.0),
                            )
                            .clicked()
                        {
                            self.active_tab = tab;
                        }
                    }

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if data.service_running {
                            let text = match data.service_heartbeat.as_ref() {
                                Some(h) => format!("Service running (PID {})", h.pid),
                                None => "Service running".to_string(),
                            };
                            badge(ui, &text, ACCENT_GREEN);
                        } else {
                            badge(ui, "Service stopped", ACCENT_AMBER);
                        }
                        if let Some(ref latest) = data.latest {
                            ui.label(
                                RichText::new(format!(
                                    "Updated {}",
                                    format_local_hms(latest.timestamp)
                                ))
                                .size(12.0)
                                .color(TEXT_MUTED),
                            )
                            .on_hover_text(format!("{} snapshots stored", data.total_snapshots));
                        }
                    });
                });

                ui.add_space(6.0);

                // Row 2: controls. Wraps on narrow windows.
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Capture now").clicked() {
                        self.ui_error = self.client.trigger_capture().err().map(|e| e.to_string());
                    }

                    if data.service_running {
                        if ui.button("Stop service").clicked() {
                            self.client.stop_service();
                        }
                    } else if ui.button("Start service").clicked() {
                        self.ui_error = self.client.start_service().err().map(|e| e.to_string());
                    }

                    let mut startup = data.startup_enabled;
                    if ui
                        .checkbox(&mut startup, "Start with Windows")
                        .on_hover_text(
                            "Automatically start the background collector on Windows login",
                        )
                        .changed()
                    {
                        self.ui_error = self
                            .client
                            .set_startup_enabled(startup)
                            .err()
                            .map(|e| e.to_string());
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(RichText::new("Sample every").color(TEXT_MUTED).size(12.0));
                    for (secs, lbl) in [(10, "10s"), (30, "30s"), (60, "1m"), (300, "5m")] {
                        if ui
                            .selectable_label(data.interval_secs == secs, lbl)
                            .clicked()
                            && let Err(e) = self.client.set_interval_secs(secs)
                        {
                            self.ui_error = Some(e.to_string());
                        }
                    }

                    ui.add_space(8.0);
                    ui.separator();
                    ui.label(RichText::new("Show last").color(TEXT_MUTED).size(12.0));
                    for w in [
                        TimeWindow::Hours1,
                        TimeWindow::Hours6,
                        TimeWindow::Hours24,
                        TimeWindow::All,
                    ] {
                        if ui
                            .selectable_label(self.time_window == w, w.label())
                            .clicked()
                        {
                            self.time_window = w;
                            self.client.set_time_window(w.as_hours());
                        }
                    }
                });

                if !data.service_running {
                    ui.label(
                        RichText::new(
                            "History is still viewable. Click 'Start service' to resume snapshots.",
                        )
                        .color(ACCENT_AMBER)
                        .size(12.0),
                    );
                }

                if let Some(err) = self.ui_error.as_ref().or(data.last_error.as_ref()) {
                    ui.label(RichText::new(err).color(ACCENT_RED).size(12.0));
                }
            });

        egui::CentralPanel::default().show(ui, |ui| match self.active_tab {
            Tab::Overview => {
                if let Some(proc_name) = show_overview(ui, &data) {
                    self.client.select_process(Some(proc_name));
                    self.active_tab = Tab::Processes;
                }
            }
            Tab::Processes => {
                if let Some(proc_name) = show_processes(ui, &data, &mut self.process_state) {
                    self.client.select_process(Some(proc_name));
                }
            }
            Tab::Smart => {
                show_smart_inspector(ui, &data, &mut self.selected_disk_index);
            }
            Tab::History => {
                show_history(ui, &self.client, &data, &mut self.history_state);
            }
        });
    }
}
