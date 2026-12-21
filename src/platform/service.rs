//! Windows service bootstrap, maintenance and local-only, owner-scoped IPC.
use crate::{engine, platform, profile::Profile};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    ffi::{OsStr, OsString},
    fs::{self, File, OpenOptions},
    io::{self, Read, Write},
    os::windows::{
        ffi::{OsStrExt, OsStringExt},
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::{Path, PathBuf},
    ptr::null_mut,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};
use windows_service::{
    define_windows_service,
    service::*,
    service_control_handler::{self, ServiceControlHandlerResult},
    service_dispatcher,
    service_manager::{ServiceManager, ServiceManagerAccess},
};
use windows_sys::Win32::{
    Foundation::*,
    Security::{Authorization::*, *},
    Storage::FileSystem::*,
    System::{Pipes::*, Threading::*},
    UI::Shell::*,
};

const NAME: &str = "RustProxyTunnel";
const PIPE: &str = r"\\.\pipe\RustProxyTunnel-v3";
const HOST: &str = "rust-proxy-service.exe";
const HASH: &str = include_str!("../../assets/mihomo.sha256");
const LIMIT: usize = 32 * 1024 * 1024;

pub fn node_name(name: &str) -> Result<()> {
    ensure!(
        !matches!(name, "" | "." | "..")
            && name.len() <= 2048
            && !name.chars().any(char::is_control),
        "无效节点名称"
    );
    Ok(())
}
pub fn validate(p: &Profile) -> Result<()> {
    ensure!(
        p.source.len() <= 8 * 1024 * 1024 && p.extra.len() <= 1024 * 1024 && p.mode < 3,
        "配置大小或模式无效"
    );
    p.strategy.validate()?;
    let cfg = p.config(false, 1, "", p.network.port)?;
    fn check(v: &serde_yaml::Value, depth: usize) -> Result<()> {
        ensure!(depth < 48, "配置嵌套过深");
        match v {
            serde_yaml::Value::Mapping(m) => {
                for (key, value) in m {
                    let k = key
                        .as_str()
                        .context("服务模式仅允许字符串配置键")?
                        .to_ascii_lowercase();
                    ensure!(
                        !matches!(
                            k.as_str(),
                            "private-key-path"
                                | "certificate"
                                | "private-key-file"
                                | "ca"
                                | "ca-file"
                                | "client-key"
                                | "client-certificate"
                                | "client-cert"
                                | "external-ui"
                                | "external-controller"
                                | "external-controller-pipe"
                                | "external-controller-unix"
                                | "listeners"
                                | "script"
                                | "command"
                                | "exec"
                                | "plugin-path"
                                | "routing-mark"
                                | "interface-name"
                        ),
                        "服务模式不支持配置项 {k}"
                    );
                    if k == "plugin" {
                        ensure!(
                            matches!(
                                value.as_str(),
                                Some("obfs" | "v2ray-plugin" | "shadow-tls" | "restls")
                            ),
                            "服务模式不支持该插件"
                        );
                    }
                    check(value, depth + 1)?;
                }
            }
            serde_yaml::Value::Sequence(items) => {
                for item in items {
                    check(item, depth + 1)?
                }
            }
            serde_yaml::Value::Tagged(_) => bail!("服务模式不接受 YAML 标签"),
            _ => (),
        }
        Ok(())
    }
    for key in [
        "proxies",
        "proxy-groups",
        "rules",
        "sub-rules",
        "proxy-providers",
        "rule-providers",
    ] {
        check(&cfg[key], 0)?;
    }
    for key in ["proxy-providers", "rule-providers"] {
        if let Some(providers) = cfg[key].as_mapping() {
            for (_, provider) in providers {
                if provider["type"] == "http" {
                    let url = url::Url::parse(provider["url"].as_str().context("缺少提供器 URL")?)?;
                    ensure!(url.scheme() == "https", "服务模式仅允许 HTTPS 提供器");
                }
            }
        }
    }
    Ok(())
}

fn wide(s: impl AsRef<OsStr>) -> Vec<u16> {
    s.as_ref().encode_wide().chain([0]).collect()
}
unsafe fn from_wide(ptr: *const u16) -> OsString {
    let mut n = 0;
    // Windows allocates a NUL-terminated string for both APIs below.
    unsafe {
        while *ptr.add(n) != 0 {
            n += 1
        }
        OsString::from_wide(std::slice::from_raw_parts(ptr, n))
    }
}
fn install_dir() -> Result<PathBuf> {
    unsafe {
        let mut p = null_mut();
        ensure!(
            SHGetKnownFolderPath(&FOLDERID_ProgramFiles, 0, null_mut(), &mut p) == 0,
            "找不到 Program Files"
        );
        let path = PathBuf::from(from_wide(p));
        windows_sys::Win32::System::Com::CoTaskMemFree(p.cast());
        Ok(path.join(NAME))
    }
}
fn owner_sid() -> Result<String> {
    unsafe {
        let mut token = null_mut();
        ensure!(
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token) != 0,
            "无法读取当前账户"
        );
        let mut data = [0usize; 128];
        let mut size = 0;
        let ok = GetTokenInformation(
            token,
            TokenUser,
            data.as_mut_ptr().cast(),
            size_of_val(&data) as u32,
            &mut size,
        );
        CloseHandle(token);
        ensure!(ok != 0, "无法读取账户 SID");
        let sid = (*data.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = null_mut();
        ensure!(ConvertSidToStringSidW(sid, &mut text) != 0, "SID 转换失败");
        let value = from_wide(text).to_string_lossy().into_owned();
        LocalFree(text.cast());
        Ok(value)
    }
}
fn check_sid(s: &str) -> Result<()> {
    ensure!(
        s.len() < 185
            && (s.starts_with("S-1-5-21-") || s.starts_with("S-1-12-1-"))
            && s[2..].split('-').all(|x| !x.is_empty()
                && x.bytes().all(|b| b.is_ascii_digit())
                && x.parse::<u32>().is_ok()),
        "无效的 Windows 用户 SID"
    );
    Ok(())
}
fn secured<T>(sddl: &str, create: impl FnOnce(&SECURITY_ATTRIBUTES) -> Result<T>) -> Result<T> {
    unsafe {
        let mut desc = null_mut();
        if ConvertStringSecurityDescriptorToSecurityDescriptorW(
            wide(sddl).as_ptr(),
            SDDL_REVISION_1,
            &mut desc,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error().into());
        }
        let attr = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: desc,
            bInheritHandle: 0,
        };
        let out = create(&attr);
        LocalFree(desc);
        out
    }
}
fn private_dir(dir: &Path) -> Result<()> {
    secured("D:P(A;OICI;FA;;;SY)(A;OICI;FA;;;BA)", |attr| {
        if unsafe { CreateDirectoryW(wide(dir).as_ptr(), attr) } == 0 {
            return Err(io::Error::last_os_error().into());
        }
        Ok(())
    })
}
fn verify(path: &Path) -> Result<()> {
    let mut digest = Sha256::new();
    io::copy(&mut File::open(path)?, &mut digest)?;
    ensure!(
        format!("{:x}", digest.finalize()) == HASH.trim(),
        "Mihomo SHA-256 校验失败，请使用配套内核"
    );
    Ok(())
}
fn open(access: ServiceAccess) -> windows_service::Result<Service> {
    ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CONNECT)?
        .open_service(NAME, access)
}
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Status {
    #[default]
    Missing,
    Stopped,
    Running,
    Legacy,
    Changing,
    Unknown,
}
pub fn status() -> Status {
    match open(ServiceAccess::QUERY_STATUS).and_then(|s| s.query_status()) {
        Ok(s) => match s.current_state {
            ServiceState::Running
                if unsafe {
                    WaitNamedPipeW(windows_sys::w!(r"\\.\pipe\RustProxyTunnel-v1"), 1) != 0
                        || WaitNamedPipeW(windows_sys::w!(r"\\.\pipe\RustProxyTunnel-v2"), 1) != 0
                } =>
            {
                Status::Legacy
            }
            ServiceState::Running => Status::Running,
            ServiceState::Stopped => Status::Stopped,
            _ => Status::Changing,
        },
        Err(windows_service::Error::Winapi(e)) if e.raw_os_error() == Some(1060) => Status::Missing,
        Err(_) => Status::Unknown,
    }
}
fn wait(s: &Service, expected: ServiceState) -> Result<()> {
    let start = Instant::now();
    loop {
        let current = s.query_status()?.current_state;
        if current == expected {
            return Ok(());
        }
        ensure!(
            start.elapsed() < Duration::from_secs(15),
            "服务状态切换超时"
        );
        thread::sleep(Duration::from_millis(150));
    }
}
fn start(s: &Service) -> Result<()> {
    s.start::<&str>(&[])?;
    wait(s, ServiceState::Running)
}
fn install(owner: &str) -> Result<()> {
    check_sid(owner)?;
    ensure!(status() == Status::Missing, "服务已经存在");
    let dir = install_dir()?;
    let exe = std::env::current_exe()?;
    let mihomo = exe.with_file_name("mihomo.exe");
    verify(&mihomo)?;
    private_dir(&dir).context("无法创建受保护安装目录，请检查是否存在同名目录")?;
    let result = (|| -> Result<()> {
        // Write new files so they inherit the private directory's DACL.
        for (from, name) in [(exe, HOST), (mihomo, "mihomo.exe")] {
            io::copy(
                &mut File::open(from)?,
                &mut File::create_new(dir.join(name))?,
            )?;
        }
        verify(&dir.join("mihomo.exe"))?;
        fs::write(dir.join("owner.sid"), owner)?;
        let manager =
            ServiceManager::local_computer(None::<&str>, ServiceManagerAccess::CREATE_SERVICE)?;
        let s = manager.create_service(
            &ServiceInfo {
                name: NAME.into(),
                display_name: "Rust Proxy Tunnel".into(),
                service_type: ServiceType::OWN_PROCESS,
                start_type: ServiceStartType::AutoStart,
                error_control: ServiceErrorControl::Normal,
                executable_path: dir.join(HOST),
                launch_arguments: vec!["--service".into()],
                dependencies: vec![],
                account_name: None,
                account_password: None,
            },
            ServiceAccess::START
                | ServiceAccess::QUERY_STATUS
                | ServiceAccess::DELETE
                | ServiceAccess::STOP,
        )?;
        if let Err(e) = start(&s) {
            let _ = s.stop();
            let _ = s.delete();
            return Err(e);
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(&dir);
    }
    result
}
fn upgrade(dir: &Path, s: &Service, owner: &str) -> Result<()> {
    check_sid(owner)?;
    ensure!(
        fs::read_to_string(dir.join("owner.sid"))? == owner,
        "请使用原安装账户更新"
    );
    verify(&dir.join("mihomo.exe"))?;
    let host = dir.join(HOST);
    let mut staged = tempfile::Builder::new().suffix(".exe").tempfile_in(dir)?;
    io::copy(
        &mut File::open(std::env::current_exe()?)?,
        staged.as_file_mut(),
    )?;
    staged.as_file().sync_all()?;
    let backup = dir.join(format!("previous-{}.exe", rand::random::<u64>()));
    let was_running = s.query_status()?.current_state == ServiceState::Running;
    if was_running {
        s.stop()?;
        wait(s, ServiceState::Stopped)?;
    }
    if let Err(e) = fs::rename(&host, &backup) {
        if was_running {
            let _ = start(s);
        }
        return Err(e.into());
    }
    let result = (|| -> Result<()> {
        drop(staged.persist_noclobber(&host)?);
        start(s)
    })();
    if let Err(e) = result {
        if s.query_status()?.current_state != ServiceState::Stopped {
            let _ = s.stop();
            wait(s, ServiceState::Stopped)?;
        }
        fs::rename(&backup, &host).context("旧服务程序恢复失败")?;
        if was_running {
            start(s)?;
        }
        bail!("服务更新失败，已回退：{e:#}")
    }
    let _ = fs::remove_file(backup);
    Ok(())
}
fn maintain(action: &str, owner: &str) -> Result<()> {
    ensure!(platform::admin(), "需要管理员权限");
    if action == "install" {
        return install(owner);
    }
    ensure!(
        matches!(action, "restart" | "remove" | "upgrade"),
        "未知操作"
    );
    let dir = install_dir()?;
    let s = open(
        ServiceAccess::STOP
            | ServiceAccess::START
            | ServiceAccess::QUERY_STATUS
            | ServiceAccess::DELETE
            | ServiceAccess::QUERY_CONFIG,
    )?;
    let config = s.query_config()?;
    ensure!(
        config.executable_path.to_string_lossy()
            == format!("\"{}\" --service", dir.join(HOST).display())
            || config.executable_path.to_string_lossy()
                == format!("{} --service", dir.join(HOST).display()),
        "服务路径不符"
    );
    if action == "upgrade" {
        return upgrade(&dir, &s, owner);
    }
    if s.query_status()?.current_state != ServiceState::Stopped {
        s.stop()?;
        wait(&s, ServiceState::Stopped)?;
    }
    if action == "restart" {
        return start(&s);
    }
    s.delete()?;
    drop(s);
    for _ in 0..30 {
        if !dir.exists() || fs::remove_dir_all(&dir).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(100));
    }
    bail!("服务已注销，请手动清理 {}", dir.display())
}
#[derive(Clone, Copy, serde::Serialize, serde::Deserialize)]
pub enum Maintenance {
    Upgrade,
    Install,
    Restart,
    Remove,
}
pub fn elevate(action: Maintenance) -> Result<()> {
    let verb = match action {
        Maintenance::Upgrade => "upgrade",
        Maintenance::Install => "install",
        Maintenance::Restart => "restart",
        Maintenance::Remove => "remove",
    };
    if verb == "install" {
        verify(&std::env::current_exe()?.with_file_name("mihomo.exe"))?;
    }
    let sid = owner_sid()?;
    check_sid(&sid)?;
    let source = std::env::current_exe()?;
    // Hold the source image against replacement throughout UAC and copying.
    let _guard = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(&source)?;
    let exe = wide(source);
    let args = wide(format!("--maintain {verb} {sid}"));
    unsafe {
        let mut info: SHELLEXECUTEINFOW = std::mem::zeroed();
        info.cbSize = size_of_val(&info) as u32;
        info.fMask = SEE_MASK_NOCLOSEPROCESS | SEE_MASK_NOASYNC;
        info.lpVerb = windows_sys::w!("runas");
        info.lpFile = exe.as_ptr();
        info.lpParameters = args.as_ptr();
        if ShellExecuteExW(&mut info) == 0 {
            return Err(io::Error::last_os_error().into());
        }
        let mut code = 1;
        WaitForSingleObject(info.hProcess, 60000);
        GetExitCodeProcess(info.hProcess, &mut code);
        CloseHandle(info.hProcess);
        ensure!(code == 0, "服务维护未完成，请检查管理员授权和服务状态");
    }
    Ok(())
}
pub fn entry() {
    let args: Vec<_> = std::env::args_os().collect();
    match args.get(1).and_then(|x| x.to_str()) {
        Some("--service") => std::process::exit(i32::from(
            service_dispatcher::start(NAME, ffi_service).is_err(),
        )),
        Some("--maintain") if args.len() == 4 => {
            let result = maintain(&args[2].to_string_lossy(), &args[3].to_string_lossy());
            if let Err(e) = &result {
                use windows_sys::Win32::UI::WindowsAndMessaging::*;
                unsafe {
                    MessageBoxW(
                        null_mut(),
                        wide(format!("{e:#}")).as_ptr(),
                        windows_sys::w!("Rust Proxy"),
                        MB_ICONERROR,
                    );
                }
            }
            std::process::exit(i32::from(result.is_err()))
        }
        _ => (),
    }
}

#[derive(Serialize, Deserialize)]
pub enum Request {
    Lookup(String, String),
    Reload(Profile),
    Providers,
    UpdateProvider(String),
    Connections,
    Monitor(bool),
    Logs,
    Launch(Profile, bool),
    Alive,
    Stop,
    Configs,
    Nodes,
    Mode(usize),
    Tun(bool),
    Select(String, String),
    Delay(String),
    Batch(Vec<String>),
    Probe(String, u32),
}
fn write_frame(mut stream: impl Write, value: &impl Serialize) -> Result<()> {
    let data = serde_json::to_vec(value)?;
    ensure!(data.len() <= LIMIT, "服务消息过大");
    stream.write_all(&(data.len() as u32).to_le_bytes())?;
    stream.write_all(&data)?;
    Ok(())
}
fn read_frame<T: DeserializeOwned>(mut stream: impl Read) -> Result<T> {
    let mut prefix = [0; 4];
    stream.read_exact(&mut prefix)?;
    let size = u32::from_le_bytes(prefix) as usize;
    ensure!((1..=LIMIT).contains(&size), "服务消息长度无效");
    let mut data = vec![0; size];
    stream.read_exact(&mut data)?;
    Ok(serde_json::from_slice(&data)?)
}
#[derive(Clone)]
pub struct Client(Arc<Mutex<File>>);
impl Client {
    pub fn connect() -> Result<Self> {
        let pid = open(ServiceAccess::QUERY_STATUS)?
            .query_status()?
            .process_id
            .context("服务未运行")?;
        Self::open_pipe(PIPE, pid)
    }
    fn open_pipe(name: &str, pid: u32) -> Result<Self> {
        let file = OpenOptions::new()
            .access_mode(0x00100003)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name)
            .context("服务连接失败，请确认服务由当前账户安装且未被占用。旧版服务请在设置中更新")?;
        let mut actual = 0;
        ensure!(
            unsafe { GetNamedPipeServerProcessId(file.as_raw_handle(), &mut actual) } != 0
                && pid == actual,
            "服务身份验证失败"
        );
        Ok(Self(Arc::new(Mutex::new(file))))
    }
    pub fn call(&self, req: Request) -> Result<Value> {
        let file = self
            .0
            .lock()
            .map_err(|_| anyhow::anyhow!("服务连接已中断"))?;
        write_frame(&*file, &req)?;
        let answer: Result<Value, String> = read_frame(&*file)?;
        answer.map_err(anyhow::Error::msg)
    }
}
fn listener(sid: &str, name: &str) -> Result<File> {
    check_sid(sid)?;
    // Read/write and file attributes, excluding FILE_CREATE_PIPE_INSTANCE.
    secured(&format!("D:P(A;;GA;;;SY)(A;;0x0012019b;;;{sid})"), |attr| {
        let handle = unsafe {
            CreateNamedPipeW(
                wide(name).as_ptr(),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_TYPE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                65536,
                65536,
                1000,
                attr,
            )
        };
        if handle == INVALID_HANDLE_VALUE {
            return Err(io::Error::last_os_error().into());
        }
        Ok(unsafe { File::from_raw_handle(handle) })
    })
}
pub fn receive(file: &File) -> Result<Request> {
    read_frame(file)
}
pub fn reply(file: &File, answer: Result<Value>) -> Result<()> {
    write_frame(file, &answer.map_err(|e| format!("{e:#}")))
}
fn listen(file: File, dir: PathBuf) {
    loop {
        let h = file.as_raw_handle();
        if unsafe { ConnectNamedPipe(h, null_mut()) } == 0
            && io::Error::last_os_error().raw_os_error() != Some(ERROR_PIPE_CONNECTED as i32)
        {
            unsafe {
                DisconnectNamedPipe(h);
            }
            thread::sleep(Duration::from_millis(100));
            continue;
        }
        engine::serve(&file, &dir);
        unsafe {
            DisconnectNamedPipe(h);
        }
    }
}
define_windows_service!(ffi_service, service_main);
fn service_main(_: Vec<OsString>) {
    let (tx, rx) = mpsc::channel();
    let Ok(handle) = service_control_handler::register(NAME, move |control| {
        match control {
            ServiceControl::Stop | ServiceControl::Shutdown => {
                let _ = tx.send(());
            }
            ServiceControl::Interrogate => (),
            _ => return ServiceControlHandlerResult::NotImplemented,
        }
        ServiceControlHandlerResult::NoError
    }) else {
        return;
    };
    let report = |state, code| {
        handle.set_service_status(ServiceStatus {
            service_type: ServiceType::OWN_PROCESS,
            current_state: state,
            controls_accepted: if state == ServiceState::Running {
                ServiceControlAccept::STOP | ServiceControlAccept::SHUTDOWN
            } else {
                ServiceControlAccept::empty()
            },
            exit_code: ServiceExitCode::Win32(code),
            checkpoint: 0,
            wait_hint: Duration::ZERO,
            process_id: None,
        })
    };
    let result = (|| -> Result<()> {
        platform::contain_children(false)?;
        let dir = install_dir()?;
        verify(&dir.join("mihomo.exe"))?;
        let file = listener(&fs::read_to_string(dir.join("owner.sid"))?, PIPE)?;
        let data = dir.join("data");
        fs::create_dir_all(&data)?;
        let worker = thread::spawn(move || listen(file, data));
        report(ServiceState::Running, 0)?;
        while rx.recv_timeout(Duration::from_secs(1)).is_err() {
            ensure!(!worker.is_finished(), "服务线程已退出");
        }
        Ok(())
    })();
    let _ = report(ServiceState::Stopped, if result.is_ok() { 0 } else { 1 });
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_untrusted_input() {
        assert!(check_sid("S-1-5-21-1-2-3-1000").is_ok());
        assert!(check_sid("S-1-5-21-1)(A;;GA;;;WD").is_err());
        assert!(read_frame::<Request>(&u32::MAX.to_le_bytes()[..]).is_err());
        assert!(node_name("..").is_err());
        for source in [
            "proxies: [{name: node, type: socks5, client-key: unsafe}]",
            "proxy-providers: {remote: {type: http, url: 'http://example.org'}}",
        ] {
            assert!(
                validate(&Profile {
                    source: source.into(),
                    ..Default::default()
                })
                .is_err()
            );
        }
    }
    #[test]
    #[ignore = "uses a private test pipe and temporary loopback port; no SCM or TUN"]
    fn pipe_session() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let work = dir.path().join("data");
        fs::create_dir(&work)?;
        let exe = dir.path().join("mihomo.exe");
        fs::copy(crate::test_core(), &exe)?;
        verify(&exe)?;
        let name = format!(r"\\.\pipe\RustProxyTest-{}", rand::random::<u64>());
        let file = listener(&owner_sid()?, &name)?;
        let worker = thread::spawn(move || {
            if unsafe { ConnectNamedPipe(file.as_raw_handle(), null_mut()) } == 0 {
                assert_eq!(
                    io::Error::last_os_error().raw_os_error(),
                    Some(ERROR_PIPE_CONNECTED as i32)
                );
            }
            engine::serve(&file, &work);
        });
        let client = Client::open_pipe(&name, std::process::id())?;
        assert_eq!(client.call(Request::Alive)?, false);
        let port = std::net::TcpListener::bind(("127.0.0.1", 0))?
            .local_addr()?
            .port();
        let p = Profile {
            network: crate::profile::Network { port, lan: false },
            source: "proxies: [{name: test, type: direct}]\nrules: ['MATCH,test']".into(),
            ..Default::default()
        };
        client.call(Request::Launch(p.clone(), false))?;
        let mut changed = p.clone();
        changed.routes.active.text = "DOMAIN,test.local,REJECT".into();
        client.call(Request::Reload(changed))?;
        assert!(client.call(Request::Providers)?["providers"].is_object());
        assert!(client.call(Request::Connections)?.is_array());
        assert!(client.call(Request::Monitor(false))?["up"].is_u64());
        assert!(client.call(Request::Logs)?.is_string());
        assert!(std::net::TcpStream::connect(("127.0.0.1", port)).is_ok());
        assert_eq!(client.call(Request::Alive)?, true);
        assert_eq!(client.call(Request::Configs)?["tun"]["enable"], false);
        client.call(Request::Mode(1))?;
        assert!(client.call(Request::Mode(400)).is_err());
        client.call(Request::Select("GLOBAL".into(), "test".into()))?;
        assert_eq!(
            client.call(Request::Nodes)?["proxies"]["GLOBAL"]["now"],
            "test"
        );
        client.call(Request::Stop)?;
        assert_eq!(client.call(Request::Alive)?, false);
        client.call(Request::Launch(p, false))?;
        drop(client);
        worker.join().unwrap();
        assert!(std::net::TcpListener::bind(("127.0.0.1", port)).is_ok());
        Ok(())
    }
}
