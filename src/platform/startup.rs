//! Per-user logon task, with support for the old Run registration.
use anyhow::Result;
use std::io;
use windows::{
    Win32::{
        Foundation::RPC_E_CHANGED_MODE,
        System::{Com::*, TaskScheduler::*},
    },
    core::{BSTR, HRESULT, Interface, VARIANT},
};
use windows_sys::Win32::System::Threading::*;
use winreg::{RegKey, enums::*};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const NAME: &str = "RustProxy";

fn legacy(exe: &str, remove: bool) -> io::Result<bool> {
    let access = KEY_QUERY_VALUE | if remove { KEY_SET_VALUE } else { 0 };
    let user = RegKey::predef(HKEY_CURRENT_USER);
    let result = user.open_subkey_with_flags(RUN, access).and_then(|key| {
        let matches = key.get_value::<String, _>(NAME)? == format!("\"{exe}\" --autostart");
        if matches && remove {
            key.delete_value(NAME)?;
        }
        Ok(matches)
    });
    match result {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        other => other,
    }
}

fn task_xml(sid: &str, exe: &str) -> String {
    let path = exe
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    format!(
        r#"<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <Triggers><LogonTrigger><UserId>{sid}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="User">
    <UserId>{sid}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel>
  </Principal></Principals>
  <Settings>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <Priority>4</Priority>
  </Settings>
  <Actions Context="User"><Exec><Command>{path}</Command><Arguments>--autostart</Arguments></Exec></Actions>
</Task>"#
    )
}

struct Apartment;
impl Drop for Apartment {
    fn drop(&mut self) {
        unsafe { CoUninitialize() }
    }
}

fn task(name: &str, sid: &str, exe: &str, change: Option<bool>) -> Result<bool> {
    let name = BSTR::from(name);
    let empty = VARIANT::default();
    // Keep all interfaces on this thread and release them before uninitializing COM.
    unsafe {
        let _apartment = match CoInitializeEx(None, COINIT_APARTMENTTHREADED) {
            RPC_E_CHANGED_MODE => None, // already initialized as MTA
            hr => {
                hr.ok()?;
                Some(Apartment)
            }
        };
        let scheduler: ITaskService = CoCreateInstance(&TaskScheduler, None, CLSCTX_INPROC_SERVER)?;
        scheduler.Connect(&empty, &empty, &empty, &empty)?;
        let root = scheduler.GetFolder(&BSTR::from("\\"))?;
        if change == Some(true) {
            root.RegisterTask(
                &name,
                &BSTR::from(task_xml(sid, exe)),
                TASK_CREATE_OR_UPDATE.0,
                &VARIANT::from(sid),
                &empty,
                TASK_LOGON_INTERACTIVE_TOKEN,
                &empty,
            )?;
            return Ok(true);
        }
        let registered = match root.GetTask(&name) {
            Err(e) if e.code() == HRESULT::from_win32(2) => return Ok(false),
            result => result?,
        };
        let action: IExecAction = registered.Definition()?.Actions()?.get_Item(1)?.cast()?;
        let mut path = BSTR::default();
        let mut args = BSTR::default();
        action.Path(&mut path)?;
        action.Arguments(&mut args)?;
        if path != exe || args != "--autostart" {
            return Ok(false);
        }
        if change == Some(false) {
            root.DeleteTask(&name, 0)?;
            return Ok(false);
        }
        Ok(registered.Enabled()?.as_bool())
    }
}

pub fn configure(change: Option<bool>) -> Result<bool> {
    let exe = std::env::current_exe()?;
    let exe = exe
        .to_str()
        .ok_or_else(|| io::Error::other("程序路径无效"))?;
    let sid = super::service::owner_sid()?;
    let enabled = task(&format!("RustProxy.Logon.{sid}"), &sid, exe, change)?;
    if change.is_some() {
        legacy(exe, true)?;
    }
    Ok(enabled || (change.is_none() && legacy(exe, false)?))
}

// Task Scheduler denies priority 1 to ordinary users. Register at interactive
// priority 4 and boost only this process while initializing the host.
pub struct LaunchPriority(u32);

impl Drop for LaunchPriority {
    fn drop(&mut self) {
        unsafe {
            SetPriorityClass(GetCurrentProcess(), self.0);
        }
    }
}

pub fn boost_launch() -> Option<LaunchPriority> {
    unsafe {
        let process = GetCurrentProcess();
        let previous = GetPriorityClass(process);
        if previous != 0 && SetPriorityClass(process, HIGH_PRIORITY_CLASS) != 0 {
            Some(LaunchPriority(previous))
        } else {
            None
        }
    }
}

pub fn migrate_legacy() {
    // Only migrate a Run entry that actually started us. Leave it intact on failure.
    if let Ok(path) = std::env::current_exe()
        && let Some(exe) = path.to_str()
        && legacy(exe, false).unwrap_or(false)
    {
        let _ = configure(Some(true));
    }
}

#[test]
#[ignore = "temporarily changes the test process priority"]
fn temporary_priority() {
    let current = || unsafe { GetPriorityClass(GetCurrentProcess()) };
    let before = current();
    let guard = boost_launch().expect("raise priority");
    assert_eq!(current(), HIGH_PRIORITY_CLASS);
    drop(guard);
    assert_eq!(current(), before);
}

#[test]
#[ignore = "creates and removes an isolated Windows logon task"]
fn isolated_startup_registration() -> Result<()> {
    let sid = super::service::owner_sid()?;
    let name = format!("RustProxy.Test.{}", rand::random::<u64>());
    let exe = r"C:\测试 & 目录\rust-proxy.exe";
    assert!(!task(&name, &sid, exe, None)?);
    assert!(task(&name, &sid, exe, Some(true))?);
    let enabled = task(&name, &sid, exe, None);
    let other = task(&name, &sid, r"C:\other.exe", Some(false));
    assert!(!task(&name, &sid, exe, Some(false))?);
    assert!(enabled?);
    assert!(!other?);
    assert!(!task(&name, &sid, exe, None)?);
    Ok(())
}

#[test]
fn logon_task_settings() {
    let xml = task_xml("S-1-5-21-123", r"C:\测试 & 目录\rust-proxy.exe");
    assert!(xml.contains(r"<Command>C:\测试 &amp; 目录\rust-proxy.exe</Command>"));
    assert_eq!(xml.matches("<UserId>S-1-5-21-123</UserId>").count(), 2);
    assert!(xml.contains("<Priority>4</Priority>"));
    assert!(xml.contains("<RunLevel>LeastPrivilege</RunLevel>"));
    assert!(xml.contains("<ExecutionTimeLimit>PT0S</ExecutionTimeLimit>"));
    assert!(!xml.contains("<Delay>"));
}
