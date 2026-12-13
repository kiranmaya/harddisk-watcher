#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

use anyhow::Result;
use harddisk_watcher::config::{default_config_path, default_db_path};
use harddisk_watcher::ipc::attach_parent_console;
use harddisk_watcher::ui::WatcherApp;

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let mut db_path = default_db_path();
    let mut config_path: Option<PathBuf> = None;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--db" => {
                if let Some(v) = args.next() {
                    let p = PathBuf::from(v);
                    if let Some(parent) = p.parent()
                        && !parent.as_os_str().is_empty()
                    {
                        config_path = Some(parent.join("config.json"));
                    }
                    db_path = p;
                }
            }
            "--help" | "-h" => {
                attach_parent_console();
                println!(
                    "HardDisk Watcher UI Viewer\n\
                     Usage: harddisk-watcher-ui [OPTIONS]\n\
                       --db <PATH>   Path to shared SQLite database (default: %LOCALAPPDATA%\\HardDiskWatcher\\harddisk_watcher.db)"
                );
                return Ok(());
            }
            _ => {}
        }
    }

    let cfg = config_path.unwrap_or_else(default_config_path);
    WatcherApp::launch(db_path, Some(cfg))
}
