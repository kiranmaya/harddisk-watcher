use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Persistent configuration shared between `harddisk-watcher-service` and `harddisk-watcher-ui`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WatcherConfig {
    pub interval_secs: u64,
    pub retention_days: i64,
}

impl Default for WatcherConfig {
    fn default() -> Self {
        Self {
            interval_secs: 60,
            retention_days: 30,
        }
    }
}

/// Returns `%LOCALAPPDATA%\HardDiskWatcher`, falling back to `./HardDiskWatcher` if unset.
pub fn default_data_dir() -> PathBuf {
    if let Some(local_app_data) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local_app_data).join("HardDiskWatcher")
    } else if let Ok(exe) = std::env::current_exe()
        && let Some(parent) = exe.parent()
    {
        parent.join("HardDiskWatcherData")
    } else {
        PathBuf::from("HardDiskWatcherData")
    }
}

pub fn default_db_path() -> PathBuf {
    default_data_dir().join("harddisk_watcher.db")
}

pub fn default_log_path() -> PathBuf {
    default_data_dir().join("service.log")
}

pub fn default_config_path() -> PathBuf {
    default_data_dir().join("config.json")
}

pub fn load_config(path: &Path) -> WatcherConfig {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<WatcherConfig>(&s).ok())
        .map(|mut c| {
            c.interval_secs = c.interval_secs.max(5);
            c.retention_days = c.retention_days.max(1);
            c
        })
        .unwrap_or_default()
}

pub fn save_config(path: &Path, cfg: &WatcherConfig) -> anyhow::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)?;
    }
    let json = serde_json::to_string_pretty(cfg)?;
    std::fs::write(path, json)?;
    Ok(())
}
