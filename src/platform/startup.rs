//! Per-user Windows sign-in registration. The registry is the source of truth.
use std::{io, path::Path};
use winreg::{RegKey, enums::*};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "RustProxy";

fn command(exe: &Path) -> io::Result<String> {
    let path = exe
        .to_str()
        .ok_or_else(|| io::Error::other("程序路径无效"))?;
    Ok(format!("\"{path}\" --autostart"))
}

fn registration(key: &RegKey, exe: &Path, change: Option<bool>) -> io::Result<bool> {
    let value = command(exe)?;
    let current = match key.get_value::<String, _>(NAME) {
        Ok(s) => Some(s),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    let enabled = current.as_deref() == Some(value.as_str());
    match change {
        Some(true) => {
            if value.encode_utf16().count() >= 260 {
                return Err(io::Error::other("程序路径过长，请移到较短路径后重试"));
            }
            key.set_value(NAME, &value)?;
            Ok(true)
        }
        Some(false) => {
            if enabled {
                key.delete_value(NAME)?;
            }
            Ok(false)
        }
        None => Ok(enabled),
    }
}

pub fn configure(change: Option<bool>) -> io::Result<bool> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let key = if change == Some(true) {
        user.create_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE)?
            .0
    } else {
        let access = if change.is_some() {
            KEY_QUERY_VALUE | KEY_SET_VALUE
        } else {
            KEY_QUERY_VALUE
        };
        match user.open_subkey_with_flags(RUN, access) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            result => result?,
        }
    };
    registration(&key, &std::env::current_exe()?, change)
}

#[test]
fn isolated_startup_registration() -> io::Result<()> {
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let name = format!(r"Software\RustProxyTest-{}", rand::random::<u64>());
    let (key, _) = user.create_subkey(&name)?;
    let exe = Path::new(r"C:\测试 目录\rust-proxy.exe");
    assert!(!registration(&key, exe, None)?);
    assert!(registration(&key, exe, Some(true))?);
    assert_eq!(
        key.get_value::<String, _>(NAME)?,
        r#""C:\测试 目录\rust-proxy.exe" --autostart"#
    );
    assert!(registration(&key, exe, None)?);
    assert!(!registration(&key, exe, Some(false))?);
    assert!(!registration(&key, exe, None)?);
    drop(key);
    user.delete_subkey(name)
}
