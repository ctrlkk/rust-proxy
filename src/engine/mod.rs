//! Core lifetime, service dispatch and the background command loop.
mod api;
mod http;
mod messages;
pub mod monitor;
mod session;
mod smart;

use crate::{
    platform,
    profile::Profile,
    service::{self, Request},
    strategy::SMART,
};
use anyhow::{Context, Result, bail, ensure};
use api::Api;
use http::{agent, download};
#[cfg(test)]
pub use messages::PORT;
pub use messages::{Action, Event, State, Switches};
use serde_json::Value;
pub use session::serve;
use smart::Smart;
use std::{
    collections::HashMap,
    fs,
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::mpsc::{Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

struct Core {
    logger: Option<thread::JoinHandle<()>>,
    regional: HashMap<String, Smart>,
    smart: Smart,
    child: Option<Child>,
    api: Api,
    _file: Option<tempfile::NamedTempFile>,
}
impl Drop for Core {
    fn drop(&mut self) {
        if let Some(child) = self.child.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(logger) = self.logger.take() {
                let _ = logger.join();
            }
        } else if let Some(s) = &self.api.service {
            s.shutdown();
        }
    }
}
fn free_port() -> Result<u16> {
    Ok(TcpListener::bind(("127.0.0.1", 0))?.local_addr()?.port())
}
impl Core {
    fn remote(p: &Profile) -> Result<Self> {
        let client = service::Client::connect()?;
        if let Err(e) = client.call(Request::Launch(p.for_service(), true)) {
            client.shutdown();
            return Err(e);
        }
        Ok(Self {
            logger: None,
            regional: HashMap::new(),
            smart: Smart::default(),
            child: None,
            _file: None,
            api: Api {
                service: Some(client),
                base: String::new(),
                auth: String::new(),
                http: agent(3),
            },
        })
    }
    fn alive(&mut self) -> bool {
        match self.child.as_mut() {
            Some(child) => matches!(child.try_wait(), Ok(None)),
            None => self
                .api
                .service
                .as_ref()
                .is_some_and(|s| matches!(s.call(Request::Alive), Ok(Value::Bool(true)))),
        }
    }
    fn launch(
        dir: &Path,
        exe: &Path,
        p: &Profile,
        tun: bool,
        check: bool,
        port: u16,
    ) -> Result<Self> {
        ensure!(
            !tun || platform::admin(),
            "请在设置中安装并启动系统服务，或以管理员身份运行"
        );
        let mut ctl = free_port()?;
        while ctl == port {
            ctl = free_port()?;
        }
        let secret = format!("{:032x}", rand::random::<u128>());
        let cfg = p.config(tun, ctl, &secret, port)?;
        let mut file = tempfile::Builder::new()
            .prefix("runtime-")
            .suffix(".yaml")
            .tempfile_in(dir)?;
        serde_yaml::to_writer(file.as_file_mut(), &cfg)?;
        let log = fs::File::create(dir.join("core.log"))?;
        let mut cmd = Command::new(exe);
        cmd.current_dir(dir)
            .arg("-d")
            .arg(dir)
            .arg("-f")
            .arg(file.path())
            .stdin(Stdio::null())
            .stdout(if check {
                Stdio::from(log.try_clone()?)
            } else {
                Stdio::piped()
            })
            .stderr(log.try_clone()?);
        if check {
            cmd.arg("-t");
        }
        let mut core = Core {
            logger: None,
            regional: HashMap::new(),
            smart: Smart::default(),
            child: Some(platform::spawn(&mut cmd).context("无法启动同目录的 mihomo.exe")?),
            api: Api {
                service: None,
                base: format!("http://127.0.0.1:{ctl}"),
                auth: format!("Bearer {secret}"),
                http: agent(3),
            },
            _file: Some(file),
        };
        if let Some(stream) = core.child.as_mut().unwrap().stdout.take() {
            core.logger = Some(monitor::capture(stream, log)?);
        }
        let start = Instant::now();
        loop {
            if let Some(status) = core.child.as_mut().unwrap().try_wait()? {
                if check && status.success() {
                    return Ok(core);
                }
                bail!("内核退出，请检查数据目录中的 core.log");
            }
            if !check
                && let Ok(conf) = core.api.get("/configs")
                && conf["mixed-port"] == port
            {
                ensure!(
                    !tun || conf["tun"]["enable"] == true,
                    "TUN 未成功开启，请检查 core.log"
                );
                ensure!(
                    std::net::TcpStream::connect(("127.0.0.1", port)).is_ok(),
                    "混合端口未监听"
                );
                return Ok(core);
            }
            ensure!(
                start.elapsed() < Duration::from_secs(60),
                "内核超时，请检查规则资源下载及 core.log"
            );
            thread::sleep(Duration::from_millis(120));
        }
    }
}

fn needs_service(tun: bool, status: impl FnOnce() -> service::Status) -> Result<bool> {
    if !tun {
        return Ok(false);
    }
    match status() {
        service::Status::Missing if platform::admin() => Ok(false),
        service::Status::Missing => bail!("请先在设置中安装系统服务，或以管理员身份运行"),
        service::Status::Legacy => bail!("请先在设置中更新旧版服务"),
        service::Status::Unknown => bail!("无法查询 TUN 服务状态"),
        _ => Ok(true),
    }
}

fn set_kernel(
    dir: &Path,
    exe: &Path,
    state: &mut State,
    core: &mut Option<Core>,
    on: bool,
) -> Result<()> {
    let backup = dir.join("proxy.json");
    if on {
        ensure!(core.is_none(), "内核已运行");
        ensure!(!state.profile.source.is_empty(), "请先添加订阅");
        state.profile.network.check()?;
        let port = state.profile.network.port;
        let mut active = state.profile.clone();
        if active.scripts.iter().any(|s| s.enabled) {
            active.compose()?;
        }
        let c = if needs_service(state.switches.tun, service::status)? {
            Core::remote(&active).context("TUN 服务启动失败")?
        } else {
            Core::launch(dir, exe, &active, state.switches.tun, false, port)?
        };
        let nodes = c.api.get("/proxies")?["proxies"].take();
        if state.switches.system {
            platform::enable(&backup, port).context("系统代理启用失败，已取消启动")?;
        }
        state.nodes = nodes;
        state.profile = active;
        state.script_report.clear();
        *core = Some(c);
    } else {
        platform::restore(&backup)?;
        *core = None;
        state.nodes = Value::Null;
    }
    state.unresponsive = false;
    state.running = on;
    state.providers = Value::Null;
    state.connections = Value::Null;
    state.via_service = core.as_ref().is_some_and(|c| c.api.service.is_some());
    state.tun = on && state.switches.tun;
    state.system = on && state.switches.system;
    state.switches.kernel = on;
    state.switches.save(dir)
}

pub fn run(dir: PathBuf, exe: PathBuf, mut state: State, rx: Receiver<Action>, tx: Sender<Event>) {
    let backup = dir.join("proxy.json");
    let path = dir.join("profile.json");
    let mut core: Option<Core> = None;
    let mut meter = monitor::Meter::load(&dir, state.monitor.clone());
    meter.configure(&state.profile);
    let mut last_tun_change: Option<Instant> = None;
    let mut pending_tun = None;
    let mut check = Instant::now();
    loop {
        if let Some(c) = core.as_mut()
            && !c.alive()
        {
            core = None;
            pending_tun = None;
            meter.stop();
            state.running = false;
            state.via_service = false;
            state.tun = false;
            state.unresponsive = false;
            let restored = platform::restore(&backup);
            state.system = restored.is_err();
            let _ = tx.send(Event::Failure(
                state.clone(),
                if restored.is_err() {
                    "内核退出，系统代理恢复失败，请检查 Windows 代理设置"
                } else {
                    "内核异常退出，请检查 core.log"
                }
                .into(),
            ));
        }
        if let Some(c) = &mut core
            && check.elapsed() >= Duration::from_secs(2)
        {
            check = Instant::now();
            let last = (state.unresponsive, state.tun, state.system);
            let mut confirmed = None;
            match c.api.tun_enabled() {
                Ok(tun) => {
                    state.unresponsive = false;
                    state.tun = tun;
                    if pending_tun == Some(tun)
                        && last_tun_change.is_some_and(|t| t.elapsed() < Duration::from_secs(60))
                    {
                        state.switches.tun = tun;
                        if state.switches.save(&dir).is_ok() {
                            pending_tun = None;
                            confirmed = Some(tun);
                        }
                    }
                }
                Err(_) => state.unresponsive = true,
            }
            if let Ok(active) = platform::proxy_active(&backup, state.profile.network.port) {
                state.system = active;
            }
            if !state.unresponsive
                && let Err(e) = c.smart.tick(&c.api, &mut state, &tx)
            {
                let _ = tx.send(Event::Strategy(format!("策略状态更新失败：{e}")));
            }
            if !state.unresponsive {
                for name in state
                    .profile
                    .routes
                    .active
                    .smart_groups()
                    .into_iter()
                    .skip(1)
                {
                    if let Err(e) = c
                        .regional
                        .entry(name.clone())
                        .or_default()
                        .tick_group(&name, &c.api, &mut state, &tx)
                    {
                        let _ = tx.send(Event::Strategy(format!("{name} 测试失败：{e}")));
                    }
                }
            }
            if last != (state.unresponsive, state.tun, state.system) || confirmed.is_some() {
                let _ = tx.send(Event::Health {
                    confirmed,
                    unresponsive: state.unresponsive,
                    tun: state.tun,
                    system: state.system,
                });
            }
        }
        if let Some(c) = &core {
            meter.tick(&c.api, false);
        }
        let action = match rx.recv_timeout(Duration::from_millis(250)) {
            Ok(Action::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => continue,
            Ok(a) => a,
        };
        let local_log_changed = core.is_none()
            && matches!(
                &action,
                Action::Kernel(true)
                    | Action::Subscription(_)
                    | Action::Scripts(..)
                    | Action::Routing(_)
                    | Action::Strategy(_)
            );
        let mut quitting = false;
        let result = (|| -> Result<&str> {
            match action {
                Action::Network(network) => {
                    ensure!(core.is_none(), "请先停止内核");
                    network.check()?;
                    let mut p = state.profile.clone();
                    p.network = network;
                    p.persist(&path)?;
                    state.profile = p;
                    return Ok("代理端口与局域网设置已保存");
                }
                Action::Maintain(op) => {
                    ensure!(core.is_none(), "请先停止内核");
                    service::elevate(op)?;
                    return Ok("系统服务操作完成");
                }
                Action::Evaluate => {
                    let c = core.as_mut().context("请先启动内核")?;
                    ensure!(state.nodes[SMART]["all"].is_array(), "没有智能优选候选组");
                    ensure!(c.smart.job.is_none(), "正在测试，请稍候");
                    c.smart
                        .start(c.api.clone(), SMART.into(), state.profile.strategy.timeout);
                    return Ok("智能优选正在后台测试");
                }
                Action::Predict(host, process, port, network) => {
                    state.prediction = None;
                    let cfg = state
                        .profile
                        .config(false, 1, "", state.profile.network.port)?;
                    let rules: Vec<String> = serde_yaml::from_value(cfg["rules"].clone())?;
                    let remote = core.as_ref().and_then(|c| c.api.service.as_ref());
                    state.prediction = Some(crate::routing::predict(
                        &rules,
                        &host,
                        &process,
                        &port,
                        &network,
                        |name, host| {
                            if !name.starts_with("RP-") {
                                return None;
                            }
                            if let Some(s) = remote {
                                return s
                                    .call(Request::Lookup(name.into(), host.into()))
                                    .ok()?
                                    .as_bool();
                            }
                            crate::routing::lookup(&dir, &exe, name, host)
                                .ok()
                                .flatten()
                        },
                    )?);
                    return Ok("本地匹配预测完成");
                }
                Action::RecordDomains(enabled) => {
                    meter.set_domains(Some(enabled))?;
                    return Ok(if enabled {
                        "已开启域名记录"
                    } else {
                        "已暂停域名记录，历史保留"
                    });
                }
                Action::DomainRetention(days) => {
                    meter.set_retention(days)?;
                    return Ok("域名保留期限已更新");
                }
                Action::ClearDomains => {
                    meter.set_domains(None)?;
                    return Ok("已清除所有软件的域名历史");
                }
                Action::Connections => {
                    state.connections = core.as_ref().context("请先启动内核")?.api.connections()?;
                    return Ok("已读取当前连接");
                }
                Action::Providers(update) => {
                    let api = &core.as_ref().context("请先启动内核")?.api;
                    let mut failed = vec![];
                    if let Some(name) = update {
                        let list = api.get("/providers/rules")?["providers"].take();
                        if let Some(map) = list.as_object() {
                            for (k, v) in map {
                                if (name.is_empty() || k == &name)
                                    && v["vehicleType"] != "Inline"
                                    && api.update_provider(k).is_err()
                                {
                                    failed.push(k.clone());
                                }
                            }
                        }
                    }
                    state.providers = api.get("/providers/rules")?["providers"].take();
                    ensure!(
                        failed.is_empty(),
                        "更新失败，保留原缓存：{}",
                        failed.join("、")
                    );
                    return Ok("规则集状态已刷新");
                }
                Action::Routing(_) | Action::Subscription(_) | Action::Scripts(..) => {
                    state.script_report.clear();
                    let mut p = state.profile.clone();
                    let subscription = matches!(action, Action::Subscription(_));
                    let scripts = matches!(action, Action::Scripts(..));
                    match action {
                        Action::Scripts(list, preview, hosts) => {
                            ensure!(!p.subscriptions.is_empty(), "请先添加订阅");
                            p.scripts = list;
                            let started = Instant::now();
                            let logs = p.compose()?;
                            let cfg = p.config(state.tun, 1, "", p.network.port)?;
                            let elapsed = started.elapsed();
                            let mut report = crate::scripts::report(&cfg, &logs, &hosts)?;
                            report.elapsed = elapsed;
                            if preview {
                                state.script_report = report;
                                return Ok("试运行完成，未保存或更改内核");
                            }
                            state.script_report = report;
                        }
                        Action::Subscription(op) => {
                            p.change(op, download, |body| {
                                let single = Profile {
                                    source: body.into(),
                                    ..Default::default()
                                };
                                let check_dir = dir.join("subscription-check");
                                fs::create_dir_all(&check_dir)?;
                                Core::launch(
                                    &check_dir,
                                    &exe,
                                    &single,
                                    false,
                                    true,
                                    state.profile.network.port,
                                )
                                .context("订阅校验失败，请查看 subscription-check/core.log")?;
                                Ok(())
                            })?;
                            if p.source.is_empty() || p.source == state.profile.source {
                                ensure!(
                                    !p.source.is_empty() || core.is_none(),
                                    "请先停止内核再删除最后一个订阅"
                                );
                                p.persist(&path)?;
                                meter.configure(&p);
                                state.profile = p;
                                return Ok("订阅列表已保存");
                            }
                        }
                        Action::Routing(book) => {
                            ensure!(!p.source.is_empty(), "请先添加订阅");
                            p.routes = *book;
                            p.extra.clear();
                        }
                        _ => unreachable!(),
                    }
                    p.config(state.tun, 1, "", p.network.port)?;
                    if let Some(c) = core.as_mut() {
                        meter.tick(&c.api, true);
                        let apply = (|| -> Result<Value> {
                            c.api.reload(&p)?;
                            let nodes = c.api.get("/proxies")?["proxies"].take();
                            let providers = c.api.get("/providers/rules")?["providers"].take();
                            if let Some(items) = providers.as_object() {
                                for (name, v) in items {
                                    if name.starts_with("RP-")
                                        || p.routes
                                            .active
                                            .providers
                                            .iter()
                                            .any(|x| x.name.trim() == name)
                                    {
                                        ensure!(
                                            v["ruleCount"].as_u64().unwrap_or_default() > 0,
                                            "规则集 {name} 尚无可用数据"
                                        );
                                    }
                                }
                            }
                            p.persist(&path)?;
                            state.providers = providers;
                            Ok(nodes)
                        })();
                        match apply {
                            Ok(nodes) => state.nodes = nodes,
                            Err(e) => {
                                c.api
                                    .reload(&state.profile)
                                    .context("恢复原配置失败，请停止内核后重新启动")?;
                                bail!("应用失败，已恢复原配置：{e:#}")
                            }
                        }
                        c.regional.clear();
                        c.smart = Smart::default();
                    } else {
                        Core::launch(&dir, &exe, &p, false, true, p.network.port)?;
                        p.persist(&path)?;
                    }
                    meter.configure(&p);
                    state.profile = p;
                    state.prediction = None;
                    state.connections = Value::Null;
                    if scripts {
                        return Ok(if state.running {
                            "脚本已应用并热重载"
                        } else {
                            "脚本已校验并保存"
                        });
                    }
                    if subscription {
                        return Ok(if state.running {
                            "订阅已热重载"
                        } else {
                            "订阅已保存"
                        });
                    }
                    return Ok(if state.running {
                        "分流方案已热重载"
                    } else {
                        "分流方案已保存"
                    });
                }
                Action::Strategy(options) => {
                    ensure!(core.is_none(), "请先停止内核");
                    let mut p = state.profile.clone();
                    options.validate()?;
                    p.strategy = options;
                    if !p.source.is_empty() {
                        Core::launch(&dir, &exe, &p, false, true, p.network.port)?;
                    }
                    p.persist(&path)?;
                    state.profile = p;
                    state.prediction = None;
                    state.nodes = Value::Null;
                    return Ok("配置已保存");
                }
                Action::Kernel(on) => {
                    if !on && let Some(c) = &core {
                        meter.tick(&c.api, true);
                    }
                    set_kernel(&dir, &exe, &mut state, &mut core, on)?;
                    return Ok(if on {
                        "内核已启动"
                    } else {
                        "内核已停止"
                    });
                }
                Action::Tun(on) => {
                    pending_tun = None;
                    if let Some(c) = &core
                        && (on != state.tun || (!on && state.via_service))
                    {
                        // Both the tray and the overview go through this queue.
                        // Let the previous Windows adapter teardown settle.
                        if let Some(last) = last_tun_change {
                            thread::sleep(Duration::from_secs(1).saturating_sub(last.elapsed()));
                        }
                        if state.via_service || needs_service(on, service::status)? {
                            meter.tick(&c.api, true);
                            let previous = state.switches.tun;
                            set_kernel(&dir, &exe, &mut state, &mut core, false)?;
                            meter.stop();
                            state.switches.tun = on;
                            if let Err(error) = set_kernel(&dir, &exe, &mut state, &mut core, true)
                            {
                                if core.is_some() {
                                    return Err(error);
                                }
                                state.switches.tun = previous;
                                set_kernel(&dir, &exe, &mut state, &mut core, true).with_context(
                                    || format!("TUN 切换失败：{error:#}；恢复原模式也失败"),
                                )?;
                                return Err(error.context("TUN 切换失败，已恢复原模式"));
                            }
                            last_tun_change = Some(Instant::now());
                            return Ok("TUN 模式已切换");
                        }
                        let result = c.api.set_tun(on);
                        last_tun_change = Some(Instant::now());
                        if let Err(e) = result {
                            pending_tun = Some(on);
                            check = Instant::now() - Duration::from_secs(2);
                            return Err(e);
                        }
                        state.unresponsive = false;
                        state.tun = on;
                    }
                    state.switches.tun = on;
                    state.switches.save(&dir)?;
                    return Ok("TUN 开关已保存");
                }
                Action::System(on) => {
                    if on && core.is_some() {
                        platform::enable(&backup, state.profile.network.port)?
                    } else if !on {
                        platform::restore(&backup)?
                    }
                    state.system = on && core.is_some();
                    state.switches.system = on;
                    state.switches.save(&dir)?;
                    return Ok("系统代理开关已保存");
                }
                Action::Mode(i) => {
                    if let Some(c) = &core {
                        c.api.set_mode(i)?;
                    }
                    state.profile.mode = i;
                    state.profile.persist(&path)?;
                    return Ok("模式已切换");
                }
                Action::Select(..) | Action::Refresh | Action::Test(_) => {
                    let api = &core.as_ref().context("内核未启动")?.api;
                    match action {
                        Action::Select(group, name) => {
                            api.select(&group, &name)?;
                        }
                        Action::Test(names) => {
                            for batch in names.chunks(6) {
                                for (name, ms) in batch.iter().zip(api.batch(batch)?) {
                                    let _ = tx.send(Event::Delay(name.clone(), ms));
                                }
                                if matches!(
                                    rx.try_recv(),
                                    Ok(Action::Quit)
                                        | Err(std::sync::mpsc::TryRecvError::Disconnected)
                                ) {
                                    quitting = true;
                                    bail!("已取消")
                                }
                            }
                            return Ok("延迟测试完成");
                        }
                        _ => (),
                    }
                    state.nodes = api.get("/proxies")?["proxies"].take();
                }
                Action::Quit => unreachable!(),
            }
            Ok("节点状态已更新")
        })();
        if quitting {
            break;
        }
        if core.is_none() {
            pending_tun = None;
            last_tun_change = None;
            meter.stop();
            if local_log_changed && let Ok(log) = monitor::tail(&dir) {
                state.monitor.lock().unwrap().logs = std::sync::Arc::new(log);
            }
        }
        let event = match result {
            Ok(msg) => Event::Done(state.clone(), msg.into()),
            Err(e) => Event::Failure(state.clone(), format!("{e:#}")),
        };
        if tx.send(event).is_err() {
            break;
        }
    }
    if let Some(c) = &core {
        meter.tick(&c.api, true);
    }
    meter.stop();
    let _ = platform::restore(&backup);
}

#[cfg(test)]
mod tests;
