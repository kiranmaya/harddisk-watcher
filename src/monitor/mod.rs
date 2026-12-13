use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use anyhow::Result;

use crate::config::{default_config_path, load_config, save_config};
use crate::ipc::{
    disable_windows_startup, enable_windows_startup, find_service_exe, is_service_running,
    is_startup_enabled, signal_capture_now, signal_stop_service, spawn_background_service,
};
use crate::models::{
    DriveTimePoint, FullSnapshot, ProcessAggregate, ProcessTimePoint, SnapshotSummary, WearForecast,
};
use crate::storage::analytics::compute_wear_forecast;
use crate::storage::{ServiceHeartbeat, SnapshotStore};

/// Snapshot of UI-consumable monitoring state updated after every DB refresh.
#[derive(Debug, Clone, Default)]
pub struct MonitorViewData {
    pub latest: Option<FullSnapshot>,
    pub total_snapshots: usize,
    pub drive_series: Vec<(u32, Vec<DriveTimePoint>)>,
    pub forecasts: Vec<WearForecast>,
    pub top_processes: Vec<ProcessAggregate>,
    pub selected_process_name: Option<String>,
    pub selected_process_series: Vec<ProcessTimePoint>,
    pub history_summaries: Vec<SnapshotSummary>,
    pub service_running: bool,
    pub service_heartbeat: Option<ServiceHeartbeat>,
    pub startup_enabled: bool,
    pub interval_secs: u64,
    pub last_error: Option<String>,
}

/// Read-only + IPC controller client used by `harddisk-watcher-ui` to display charts from
/// the background `harddisk-watcher-service` database without duplicating collection.
pub struct ViewerClient {
    db_path: PathBuf,
    config_path: PathBuf,
    view: Arc<RwLock<MonitorViewData>>,
    window_hours: Arc<RwLock<Option<i64>>>,
    running: Arc<AtomicBool>,
    wake_pair: Arc<(Mutex<bool>, Condvar)>,
    worker: Option<JoinHandle<()>>,
}

impl ViewerClient {
    /// Connects to `db_path` (creating it if needed), loads all historical charts immediately,
    /// and watches for new snapshots written by the background service.
    pub fn connect(
        db_path: PathBuf,
        config_path: Option<PathBuf>,
        repaint_hook: Option<Arc<dyn Fn() + Send + Sync>>,
    ) -> Result<Self> {
        let config_path = config_path.unwrap_or_else(default_config_path);
        let store = SnapshotStore::open(&db_path)?;
        let initial_view = build_view_data(&store, &config_path, Some(24), None)?;
        let last_seen_id = initial_view.latest.as_ref().map(|s| s.id);
        drop(store);

        let view = Arc::new(RwLock::new(initial_view));
        let window_hours = Arc::new(RwLock::new(Some(24i64)));
        let running = Arc::new(AtomicBool::new(true));
        let wake_pair = Arc::new((Mutex::new(false), Condvar::new()));

        let w_db = db_path.clone();
        let w_cfg = config_path.clone();
        let w_view = Arc::clone(&view);
        let w_win = Arc::clone(&window_hours);
        let w_run = Arc::clone(&running);
        let w_wake = Arc::clone(&wake_pair);

        let worker = thread::Builder::new()
            .name("disk-watcher-ui-poller".to_string())
            .spawn(move || {
                poll_loop(
                    w_db,
                    w_cfg,
                    w_view,
                    w_win,
                    w_run,
                    w_wake,
                    last_seen_id,
                    repaint_hook,
                );
            })?;

        Ok(Self {
            db_path,
            config_path,
            view,
            window_hours,
            running,
            wake_pair,
            worker: Some(worker),
        })
    }

    pub fn view_data(&self) -> MonitorViewData {
        self.view.read().map(|g| g.clone()).unwrap_or_default()
    }

    pub fn db_path(&self) -> &PathBuf {
        &self.db_path
    }

    /// Tells the running background service to capture a snapshot right now.
    pub fn trigger_capture(&self) -> Result<()> {
        if !is_service_running() {
            spawn_background_service(Some(&self.db_path))?;
        } else {
            signal_capture_now();
        }
        self.wake_poller();
        Ok(())
    }

    /// Starts the background collector service detached if it is not running.
    pub fn start_service(&self) -> Result<()> {
        spawn_background_service(Some(&self.db_path))?;
        self.wake_poller();
        Ok(())
    }

    /// Gracefully stops the background collector service.
    pub fn stop_service(&self) {
        signal_stop_service();
        self.wake_poller();
    }

    /// Updates interval in `config.json` and wakes the background service so it applies immediately.
    pub fn set_interval_secs(&self, secs: u64) -> Result<()> {
        let mut cfg = load_config(&self.config_path);
        cfg.interval_secs = secs.max(5);
        save_config(&self.config_path, &cfg)?;
        if is_service_running() {
            signal_capture_now();
        }
        if let Ok(mut v) = self.view.write() {
            v.interval_secs = cfg.interval_secs;
        }
        self.wake_poller();
        Ok(())
    }

    /// Enables or disables automatic launch of the background service at Windows user login.
    pub fn set_startup_enabled(&self, enable: bool) -> Result<()> {
        if enable {
            let svc_exe = find_service_exe().ok_or_else(|| {
                anyhow::anyhow!("harddisk-watcher-service.exe not found next to UI executable")
            })?;
            enable_windows_startup(&svc_exe, Some(&self.db_path))?;
        } else {
            disable_windows_startup()?;
        }
        if let Ok(mut v) = self.view.write() {
            v.startup_enabled = is_startup_enabled();
        }
        Ok(())
    }

    pub fn set_time_window(&self, hours: Option<i64>) {
        if let Ok(mut w) = self.window_hours.write() {
            *w = hours;
        }
        let selected_proc = self
            .view
            .read()
            .ok()
            .and_then(|v| v.selected_process_name.clone());
        if let Ok(store) = SnapshotStore::open(&self.db_path)
            && let Ok(updated) =
                build_view_data(&store, &self.config_path, hours, selected_proc.as_deref())
            && let Ok(mut v) = self.view.write()
        {
            *v = updated;
        }
    }

    pub fn select_process(&self, name: Option<String>) {
        let hours = self.window_hours.read().ok().and_then(|g| *g);
        let series = if let Some(ref proc_name) = name {
            SnapshotStore::open(&self.db_path)
                .and_then(|s| s.load_process_series(proc_name, hours))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        if let Ok(mut v) = self.view.write() {
            v.selected_process_name = name;
            v.selected_process_series = series;
        }
    }

    pub fn load_snapshot_detail(&self, snapshot_id: i64) -> Result<Option<FullSnapshot>> {
        let store = SnapshotStore::open(&self.db_path)?;
        store.load_snapshot_by_id(snapshot_id)
    }

    pub fn export_csv<P: AsRef<Path>>(&self, path: P) -> Result<usize> {
        let store = SnapshotStore::open(&self.db_path)?;
        store.export_csv(path)
    }

    pub fn prune_older_than_days(&self, keep_days: i64) -> Result<usize> {
        let store = SnapshotStore::open(&self.db_path)?;
        let deleted = store.prune_older_than_days(keep_days)?;
        let hours = self.window_hours.read().ok().and_then(|g| *g);
        let selected_proc = self
            .view
            .read()
            .ok()
            .and_then(|v| v.selected_process_name.clone());
        if let Ok(updated) =
            build_view_data(&store, &self.config_path, hours, selected_proc.as_deref())
            && let Ok(mut v) = self.view.write()
        {
            *v = updated;
        }
        Ok(deleted)
    }

    fn wake_poller(&self) {
        let (lock, cvar) = &*self.wake_pair;
        if let Ok(mut flag) = lock.lock() {
            *flag = true;
            cvar.notify_all();
        }
    }
}

impl Drop for ViewerClient {
    fn drop(&mut self) {
        self.running.store(false, Ordering::Relaxed);
        self.wake_poller();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn poll_loop(
    db_path: PathBuf,
    config_path: PathBuf,
    view: Arc<RwLock<MonitorViewData>>,
    window_hours: Arc<RwLock<Option<i64>>>,
    running: Arc<AtomicBool>,
    wake_pair: Arc<(Mutex<bool>, Condvar)>,
    mut last_seen_id: Option<i64>,
    repaint_hook: Option<Arc<dyn Fn() + Send + Sync>>,
) {
    while running.load(Ordering::Relaxed) {
        wait_step(&wake_pair, &running, Duration::from_millis(1500));
        if !running.load(Ordering::Relaxed) {
            break;
        }

        let svc_running = is_service_running();
        let startup = is_startup_enabled();
        let cfg = load_config(&config_path);

        if let Ok(store) = SnapshotStore::open(&db_path) {
            let latest_id = store.latest_snapshot_id().ok().flatten();
            let heartbeat = store.read_service_heartbeat().ok().flatten();

            if latest_id != last_seen_id {
                last_seen_id = latest_id;
                let hours = window_hours.read().ok().and_then(|g| *g);
                let selected_proc = view
                    .read()
                    .ok()
                    .and_then(|v| v.selected_process_name.clone());
                if let Ok(next) =
                    build_view_data(&store, &config_path, hours, selected_proc.as_deref())
                {
                    if let Ok(mut v) = view.write() {
                        *v = next;
                    }
                    if let Some(ref hook) = repaint_hook {
                        hook();
                    }
                }
            } else if let Ok(mut v) = view.write() {
                let changed = v.service_running != svc_running
                    || v.startup_enabled != startup
                    || v.interval_secs != cfg.interval_secs;
                v.service_running = svc_running;
                v.service_heartbeat = heartbeat;
                v.startup_enabled = startup;
                v.interval_secs = cfg.interval_secs;
                if changed && let Some(ref hook) = repaint_hook {
                    hook();
                }
            }
        }
    }
}

fn wait_step(pair: &(Mutex<bool>, Condvar), running: &AtomicBool, dur: Duration) {
    let (lock, cvar) = pair;
    if let Ok(mut guard) = lock.lock() {
        if !*guard && running.load(Ordering::Relaxed) {
            let (new_guard, _) = match cvar.wait_timeout(guard, dur) {
                Ok(res) => res,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard = new_guard;
        }
        *guard = false;
    }
}

/// Builds the full UI dataset from SQLite for the selected time window.
pub fn build_view_data(
    store: &SnapshotStore,
    config_path: &Path,
    window_hours: Option<i64>,
    selected_proc: Option<&str>,
) -> Result<MonitorViewData> {
    let latest = store.load_latest_snapshot()?;
    let total_snapshots = store.snapshot_count()?;
    let top_processes = store.load_top_processes(window_hours, 20)?;
    let history_summaries = store.load_snapshot_summaries(240)?;
    let service_heartbeat = store.read_service_heartbeat()?;
    let service_running = is_service_running();
    let startup_enabled = is_startup_enabled();
    let cfg = load_config(config_path);

    let mut drive_series = Vec::new();
    let mut forecasts = Vec::new();
    if let Some(ref snap) = latest {
        for d in &snap.drives {
            let series = store.load_drive_series(d.disk_index, window_hours)?;
            let forecast = compute_wear_forecast(d, &series);
            drive_series.push((d.disk_index, series));
            forecasts.push(forecast);
        }
    }

    let chosen_proc = selected_proc
        .map(|s| s.to_string())
        .or_else(|| top_processes.first().map(|p| p.name.clone()));

    let selected_process_series = if let Some(ref name) = chosen_proc {
        store.load_process_series(name, window_hours)?
    } else {
        Vec::new()
    };

    Ok(MonitorViewData {
        latest,
        total_snapshots,
        drive_series,
        forecasts,
        top_processes,
        selected_process_name: chosen_proc,
        selected_process_series,
        history_summaries,
        service_running,
        service_heartbeat,
        startup_enabled,
        interval_secs: cfg.interval_secs,
        last_error: None,
    })
}
