//! Installer commands run as the interactive user. Only service removal uses UAC.
use super::{platform, service, tray};
use anyhow::{Context, Result};
use std::{fs, path::Path, time::Duration};

fn lock(dir: &Path) -> Result<Option<fs::File>> {
    let path = dir.join("app.lock");
    if !path.try_exists()? {
        return Ok(None);
    }
    let file = fs::OpenOptions::new().read(true).write(true).open(path)?;
    file.try_lock()?;
    Ok(Some(file))
}

fn clear_preferences(dir: &Path) -> Result<()> {
    // Never recursively delete shared data, scripts, or external proxy backups.
    for name in [
        "profile.json",
        "settings.json",
        "window.json",
        "switches.json",
        "traffic.json",
        "traffic.db",
        "traffic.db-wal",
        "traffic.db-shm",
        "traffic.db-journal",
    ] {
        match fs::remove_file(dir.join(name)) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (),
            result => result?,
        }
    }
    Ok(())
}

fn run(action: &str) -> Result<()> {
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA").context("LOCALAPPDATA")?)
        .join("RustProxy");
    if action == "--shutdown" && lock(&dir).is_err() {
        tray::notify_instance(true);
        for _ in 0..150 {
            std::thread::sleep(Duration::from_millis(100));
            if lock(&dir).is_ok() {
                break;
            }
        }
    }
    let _guard = lock(&dir)?;
    match action {
        "--prepare-uninstall" => {
            platform::restore(&dir.join("proxy.json"))?;
            platform::startup::configure(Some(false))?;
        }
        "--clear-preferences" => clear_preferences(&dir)?,
        "--restore-app-proxies" => {
            use platform::app_proxy::{Change, Target::*};
            for target in [Git, Codex, ClaudeCode, User, OpenCode] {
                if dir.join(format!("proxy-{target:?}.json")).try_exists()? {
                    let status = target.status(&dir)?;
                    if let Some(original) = &status.original {
                        target.change(&dir, &status, Change::Restore, original)?;
                    }
                }
            }
        }
        "--uninstall-service" => service::elevate(service::Maintenance::Remove)?,
        _ => (),
    }
    Ok(())
}

pub(super) fn entry() {
    let Some(arg) = std::env::args_os().nth(1) else {
        return;
    };
    match arg.to_str() {
        Some("--service-present") => {
            std::process::exit(i32::from(service::status() == service::Status::Missing))
        }
        Some(
            action @ ("--check-idle"
            | "--shutdown"
            | "--prepare-uninstall"
            | "--restore-app-proxies"
            | "--clear-preferences"
            | "--uninstall-service"),
        ) => {
            std::process::exit(i32::from(run(action).is_err()));
        }
        _ => (),
    }
}

#[test]
fn maintenance_respects_lock_and_preserves_backups() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let dir = temp.path();
    assert!(lock(dir)?.is_none());
    fs::File::create(dir.join("app.lock"))?;
    let guard = lock(dir)?;
    assert!(lock(dir).is_err());
    drop(guard);
    let _guard = lock(dir)?;
    fs::write(dir.join("profile.json"), "test")?;
    fs::write(dir.join("proxy-User.json"), "backup")?;
    clear_preferences(dir)?;
    assert!(!dir.join("profile.json").exists());
    assert_eq!(fs::read(dir.join("proxy-User.json"))?, b"backup");
    Ok(())
}
