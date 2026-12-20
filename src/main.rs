#![windows_subsystem = "windows"]

mod config;
mod engine;
mod platform;
mod ui;

use config::{profile, routing, scripts, strategy, subscriptions};
use platform::service;

#[cfg(test)]
fn test_core() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("binaries/windows-x64/mihomo.exe")
}

fn main() -> eframe::Result {
    service::entry();
    ui::run()
}
