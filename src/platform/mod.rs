//! Windows integration: process lifetime, permissions and system proxy recovery.
pub mod app_proxy;
pub mod service;
use crate::profile::save;
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs, io,
    os::windows::process::CommandExt,
    path::Path,
    process::{Child, Command},
};
use windows_sys::Win32::{
    Foundation::CloseHandle, Networking::WinInet::*, System::JobObjects::*,
    UI::Shell::IsUserAnAdmin,
};
use winreg::{RegKey, enums::*};
pub mod startup;

pub fn admin() -> bool {
    unsafe { IsUserAnAdmin() != 0 }
}

pub fn open_directory(path: &Path) -> Result<()> {
    use std::{
        os::windows::ffi::OsStrExt,
        ptr::{null, null_mut},
    };
    use windows_sys::Win32::UI::{Shell::ShellExecuteW, WindowsAndMessaging::SW_SHOWNORMAL};
    ensure!(path.is_dir(), "数据目录不存在");
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain([0]).collect();
    // The shell consumes the NUL-terminated directory path during the call.
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            windows_sys::w!("open"),
            wide.as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    } as isize;
    ensure!(
        result > 32,
        "打开目录失败（Windows 错误 {result}），请复制路径到资源管理器"
    );
    Ok(())
}

// Attach the whole app once, so child cores are reaped on abrupt GUI exit.
pub fn contain_children(allow_breakaway: bool) -> Result<()> {
    unsafe {
        let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        ensure!(!job.is_null(), "无法创建 Windows 作业对象");
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        // Only the GUI can launch an independent OpenCode background service.
        // Mihomo never requests CREATE_BREAKAWAY_FROM_JOB.
        if allow_breakaway {
            info.BasicLimitInformation.LimitFlags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
        }
        if SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            (&info as *const _ as *const std::ffi::c_void).cast(),
            size_of_val(&info) as u32,
        ) == 0
            || AssignProcessToJobObject(
                job,
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
            ) == 0
        {
            let e = io::Error::last_os_error();
            CloseHandle(job);
            return Err(e.into());
        }
        // Deliberately keep this non-inheritable handle until process teardown.
    }
    Ok(())
}

pub fn spawn(cmd: &mut Command) -> io::Result<Child> {
    cmd.creation_flags(0x08000000).spawn()
}

#[derive(Serialize, Deserialize)]
struct Backup {
    enabled: Option<u32>,
    server: Option<String>,
    bypass: Option<String>,
    ours: String,
}
fn key() -> io::Result<RegKey> {
    RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(
        r"Software\Microsoft\Windows\CurrentVersion\Internet Settings",
        KEY_READ | KEY_WRITE,
    )
}
fn optional<T>(v: io::Result<T>) -> io::Result<Option<T>> {
    match v {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        _ => v.map(Some),
    }
}
fn set<T: winreg::types::ToRegValue>(k: &RegKey, name: &str, v: Option<T>) -> io::Result<()> {
    if let Some(value) = v {
        k.set_value(name, &value)
    } else {
        optional(k.delete_value(name)).map(|_| ())
    }
}
fn notify() {
    unsafe {
        for flag in [INTERNET_OPTION_SETTINGS_CHANGED, INTERNET_OPTION_REFRESH] {
            InternetSetOptionW(std::ptr::null(), flag, std::ptr::null_mut(), 0);
        }
    }
}
pub fn enable(path: &Path, port: u16) -> Result<()> {
    enable_at(path, port, &key()?, notify)
}
pub fn proxy_active(path: &Path, port: u16) -> Result<bool> {
    Ok(path.try_exists()? && active_at(&key()?, port)?)
}
fn active_at(k: &RegKey, port: u16) -> io::Result<bool> {
    Ok(optional(k.get_value::<u32, _>("ProxyEnable"))? == Some(1)
        && optional(k.get_value::<String, _>("ProxyServer"))? == Some(format!("127.0.0.1:{port}")))
}
fn enable_at(path: &Path, port: u16, k: &RegKey, changed: fn()) -> Result<()> {
    ensure!(!path.try_exists()?, "请先恢复上次的系统代理");
    ensure!(
        optional(k.get_value::<String, _>("AutoConfigURL"))?
            .unwrap_or_default()
            .is_empty(),
        "检测到 PAC，请先在 Windows 设置中关闭配置脚本"
    );
    let backup = Backup {
        enabled: optional(k.get_value("ProxyEnable"))?,
        server: optional(k.get_value("ProxyServer"))?,
        bypass: optional(k.get_value("ProxyOverride"))?,
        ours: format!("127.0.0.1:{port}"),
    };
    save(path, &backup)?;
    let result = k
        .set_value("ProxyServer", &backup.ours)
        .and_then(|_| k.set_value("ProxyOverride", &"localhost;127.*;[::1];<local>"))
        .and_then(|_| k.set_value("ProxyEnable", &1u32));
    if let Err(e) = result {
        restore_at(path, k, changed)?;
        return Err(e.into());
    }
    changed();
    Ok(())
}
pub fn restore(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    restore_at(path, &key()?, notify)
}
fn restore_at(path: &Path, k: &RegKey, changed: fn()) -> Result<()> {
    let b: Backup = serde_json::from_slice(&fs::read(path)?)?;
    if optional(k.get_value::<String, _>("ProxyServer"))? == Some(b.ours) {
        set(k, "ProxyEnable", b.enabled)?;
        set(k, "ProxyOverride", b.bypass)?;
        set(k, "ProxyServer", b.server)?;
        changed();
    }
    fs::remove_file(path)?;
    Ok(())
}

#[test]
fn isolated_registry_roundtrip() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("backup.json");
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let name = format!(r"Software\RustProxyTest-{}", rand::random::<u64>());
    let (k, _) = root.create_subkey(&name)?;
    k.set_value("ProxyServer", &"original:1234")?;
    enable_at(&path, 7890, &k, || {})?;
    assert!(active_at(&k, 7890)?);
    assert_eq!(k.get_value::<u32, _>("ProxyEnable")?, 1);
    assert_eq!(k.get_value::<String, _>("ProxyServer")?, "127.0.0.1:7890");
    restore_at(&path, &k, || {})?;
    assert_eq!(k.get_value::<String, _>("ProxyServer")?, "original:1234");
    assert!(optional(k.get_value::<u32, _>("ProxyEnable"))?.is_none());
    enable_at(&path, 7890, &k, || {})?;
    k.set_value("ProxyServer", &"external:1234")?;
    assert!(!active_at(&k, 7890)?);
    restore_at(&path, &k, || {})?;
    assert_eq!(k.get_value::<String, _>("ProxyServer")?, "external:1234");
    drop(k);
    root.delete_subkey(&name)?;
    Ok(())
}
/// Keep the native file picker on the UI thread. Never change the process CWD.
pub fn choose_script() -> anyhow::Result<Option<std::path::PathBuf>> {
    use std::{ffi::OsString, os::windows::ffi::OsStringExt};
    use windows_sys::Win32::UI::{Controls::Dialogs::*, Input::KeyboardAndMouse::GetActiveWindow};
    let mut path = vec![0u16; 32768];
    let filter: Vec<u16> = "JavaScript (*.js)\0*.js\0\0".encode_utf16().collect();
    // SAFETY: OPENFILENAMEW permits null optional pointers. Both UTF-16 buffers
    // stay alive until the synchronous dialog returns.
    unsafe {
        let mut dialog = OPENFILENAMEW {
            lStructSize: std::mem::size_of::<OPENFILENAMEW>() as u32,
            hwndOwner: GetActiveWindow(),
            lpstrFilter: filter.as_ptr(),
            lpstrFile: path.as_mut_ptr(),
            nMaxFile: path.len() as u32,
            Flags: OFN_FILEMUSTEXIST
                | OFN_PATHMUSTEXIST
                | OFN_NOCHANGEDIR
                | OFN_EXPLORER
                | OFN_HIDEREADONLY,
            ..std::mem::zeroed()
        };
        if GetOpenFileNameW(&mut dialog) == 0 {
            let err = CommDlgExtendedError();
            anyhow::ensure!(err == 0, "打开文件对话框失败：{err}");
            return Ok(None);
        }
    }
    let len = path.iter().position(|&x| x == 0).unwrap_or(path.len());
    Ok(Some(OsString::from_wide(&path[..len]).into()))
}
