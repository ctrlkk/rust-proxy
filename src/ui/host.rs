//! The tray and engine outlive the desktop. Only inherited pipes carry profile
//! data; no listener, temporary snapshot file or credential on the command line.
use super::{
    engine::{self, Action, Event, State, monitor::Display},
    platform, profile, settings, tray,
};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use std::{
    fs,
    io::{self, Read, Write},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, Sender},
    thread,
    time::{Duration, Instant},
};

#[derive(Serialize, Deserialize)]
pub(super) enum Request {
    Ready(usize),
    Action(Action),
    Poll {
        traffic: bool,
        details: bool,
        dark: bool,
    },
    Closed {
        exit: bool,
        page: super::Page,
    },
}
#[derive(Serialize, Deserialize)]
pub(super) enum Reply {
    Initial {
        state: Box<State>,
        busy: bool,
        msg: String,
        error: bool,
        tray_available: bool,
        page: Option<super::Page>,
    },
    Event(Box<Event>),
    Busy,
    Meter(Box<Display>),
    Speed([u64; 2], Option<[u64; 2]>),
}
pub(super) enum Signal {
    Open,
    Exit,
    NoIcon,
    Tray(Action),
    Engine(Box<Event>),
    Request(u32, Request),
    Disconnected(u32),
}

const MAX_FRAME: usize = 256 * 1024 * 1024;
fn write(w: &mut impl Write, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value)?;
    ensure!(bytes.len() <= MAX_FRAME, "界面消息过大");
    w.write_all(&(bytes.len() as u32).to_le_bytes())?;
    w.write_all(&bytes)?;
    w.flush()?;
    Ok(())
}
fn read<T: DeserializeOwned>(r: &mut impl Read) -> Result<T> {
    let mut len = [0; 4];
    r.read_exact(&mut len)?;
    let n = u32::from_le_bytes(len) as usize;
    ensure!(n <= MAX_FRAME, "界面消息过大");
    let mut bytes = vec![0; n];
    r.read_exact(&mut bytes)?;
    Ok(serde_json::from_slice(&bytes)?)
}
pub(super) fn send(request: Request) -> bool {
    write(&mut io::stdout().lock(), &request).is_ok()
}
pub(super) fn connect() -> Result<Receiver<Reply>> {
    let (tx, rx) = mpsc::sync_channel(16);
    let first = read(&mut io::stdin().lock())?;
    tx.send(first)
        .map_err(|_| anyhow::anyhow!("后台连接失败"))?;
    thread::spawn(move || {
        let mut input = io::stdin().lock();
        while let Ok(msg) = read(&mut input) {
            if tx.send(msg).is_err() {
                break;
            }
        }
    });
    Ok(rx)
}

struct Desktop {
    child: Child,
    hwnd: usize,
    out: Sender<Reply>,
}
impl Desktop {
    fn launch(signals: tray::Signals, initial: Reply) -> Result<Self> {
        let mut child = Command::new(std::env::current_exe()?)
            .arg("--ui")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        let pid = child.id();
        let mut input = child.stdout.take().unwrap();
        let mut output = child.stdin.take().unwrap();
        let (out, rx) = mpsc::channel();
        // A slow renderer must never block proxy commands or tray callbacks.
        thread::spawn(move || {
            for msg in rx {
                if write(&mut output, &msg).is_err() {
                    break;
                }
            }
        });
        thread::spawn(move || {
            while let Ok(msg) = read(&mut input) {
                if !signals.send(Signal::Request(pid, msg)) {
                    return;
                }
            }
            signals.send(Signal::Disconnected(pid));
        });
        let _ = out.send(initial);
        Ok(Self {
            child,
            hwnd: 0,
            out,
        })
    }
    fn finish(mut self, request_close: bool) {
        if request_close {
            tray::desktop(self.child.id(), self.hwnd, true);
        }
        drop(self.out);
        let start = Instant::now();
        while matches!(self.child.try_wait(), Ok(None)) {
            if start.elapsed() > Duration::from_secs(4) {
                let _ = self.child.kill();
                let _ = self.child.wait();
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }
    }
}

struct Host {
    state: State,
    busy: bool,
    dark: bool,
    error: bool,
    message: String,
    icon: bool,
    page: Option<super::Page>,
    ui: Option<Desktop>,
    commands: Sender<Action>,
}
impl Host {
    fn reply(&self, msg: Reply) {
        if let Some(ui) = &self.ui {
            let _ = ui.out.send(msg);
        }
    }
    fn initial(&self) -> Reply {
        Reply::Initial {
            state: Box::new(self.state.clone()),
            busy: self.busy,
            msg: self.message.clone(),
            error: self.error,
            tray_available: self.icon,
            page: self.page,
        }
    }
    fn open(&mut self, signals: &tray::Signals) -> Result<()> {
        if let Some(ui) = &mut self.ui
            && ui.child.try_wait()?.is_none()
        {
            tray::desktop(ui.child.id(), ui.hwnd, false);
            return Ok(());
        }
        self.ui = Some(Desktop::launch(signals.clone(), self.initial())?);
        Ok(())
    }
    fn action(&mut self, action: Action) {
        if !self.busy && self.commands.send(action).is_ok() {
            self.busy = true;
            self.reply(Reply::Busy);
        }
    }
    fn engine(&mut self, event: Box<Event>) {
        match &*event {
            Event::Done(s, msg) | Event::Failure(s, msg) => {
                self.busy = false;
                self.state = s.clone();
                self.message = msg.clone();
                self.error = matches!(*event, Event::Failure(..));
            }
            Event::Health {
                confirmed,
                unresponsive,
                tun,
                system,
            } => {
                if let Some(t) = confirmed {
                    self.state.switches.tun = *t;
                }
                self.state.unresponsive = *unresponsive;
                self.state.tun = *tun;
                self.state.system = *system;
            }
            Event::Nodes(nodes) => self.state.nodes = nodes.clone(),
            _ => (),
        }
        self.reply(Reply::Event(event));
    }
    fn handle(&mut self, s: Signal, signals: &tray::Signals) -> bool {
        match s {
            Signal::Open | Signal::NoIcon => {
                if matches!(s, Signal::NoIcon) {
                    self.icon = false;
                }
                if let Err(e) = self.open(signals) {
                    tray::error(&format!("无法打开界面：{e}"));
                    return self.icon;
                }
            }
            Signal::Exit => return false,
            Signal::Tray(a) => self.action(a),
            Signal::Engine(event) => self.engine(event),
            Signal::Request(id, r) if self.ui.as_ref().is_some_and(|u| u.child.id() == id) => {
                match r {
                    Request::Ready(h) => self.ui.as_mut().unwrap().hwnd = h,
                    Request::Closed { exit, page } => {
                        self.page = Some(page);
                        if exit || !self.icon {
                            return false;
                        }
                        // Complete the old window's teardown before a rapid reopen.
                        self.ui.take().unwrap().finish(false);
                    }
                    Request::Action(a) => self.action(a),
                    Request::Poll {
                        traffic,
                        details,
                        dark,
                    } => {
                        self.dark = dark;
                        let mut v = self.state.monitor.lock().unwrap();
                        if details {
                            v.details_until = Some(Instant::now() + Duration::from_secs(2));
                        }
                        if traffic || details {
                            let mut view = v.clone();
                            if !details {
                                view.logs = Default::default();
                                view.rows = Default::default();
                            }
                            self.reply(Reply::Meter(Box::new(view)));
                        } else {
                            self.reply(Reply::Speed(v.global.speed, v.proxy_speed));
                        }
                    }
                }
            }
            Signal::Disconnected(id) if self.ui.as_ref().is_some_and(|u| u.child.id() == id) => {
                let ui = self.ui.take().unwrap();
                let failed = ui.hwnd == 0;
                ui.finish(true);
                if failed {
                    tray::error("桌面界面启动失败");
                }
                if !self.icon {
                    return false;
                }
            }
            _ => (),
        }
        tray::sync(self.dark, &self.state, self.busy);
        true
    }
}

pub(super) fn run() -> Result<()> {
    let autostart = std::env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--autostart");
    let priority = autostart.then(platform::startup::boost_launch);
    if tray::reopen() {
        return Ok(());
    }
    let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法定位用户目录")?)
        .join("RustProxy");
    fs::create_dir_all(&dir)?;
    let lock = fs::File::create(dir.join("app.lock"))?;
    lock.try_lock().context("已有实例正在运行")?;
    platform::restore(&dir.join("proxy.json")).context("系统代理恢复失败")?;
    platform::contain_children(true)?;
    let switches = engine::Switches::load(&dir);
    let error = switches.is_err();
    let state = State {
        profile: profile::load(&dir.join("profile.json"))?,
        switches: switches.unwrap_or_default(),
        ..Default::default()
    };
    let settings = settings::Settings::load(&dir);
    let exe = std::env::current_exe()?.with_file_name("mihomo.exe");
    let (tx, rx) = mpsc::channel();
    let (signals, icon) = tray::install(tx)?;
    let (commands, actions) = mpsc::channel();
    let (events, updates) = mpsc::channel();
    let mut host = Host {
        state: state.clone(),
        busy: false,
        dark: settings.dark(),
        error,
        icon,
        page: None,
        ui: None,
        commands,
        message: if error {
            "无法读取 switches.json，已安全关闭所有开关"
        } else {
            "就绪"
        }
        .into(),
    };
    let worker = thread::spawn(move || engine::run(dir, exe, state, actions, events));
    let notify = signals.clone();
    let forward = thread::spawn(move || {
        for e in updates {
            if !notify.send(Signal::Engine(Box::new(e))) {
                return;
            }
        }
        notify.send(Signal::Exit);
    });
    if host.state.switches.kernel {
        host.action(Action::Kernel(true));
    }
    drop(priority);
    if autostart {
        platform::startup::migrate_legacy();
    }
    tray::sync(host.dark, &host.state, host.busy);
    if !settings.silent_start || !icon {
        signals.send(Signal::Open);
    }
    'messages: while tray::pump() {
        while let Ok(s) = rx.try_recv() {
            if !host.handle(s, &signals) {
                break 'messages;
            }
        }
    }
    let _ = host.commands.send(Action::Quit);
    if let Some(ui) = host.ui.take() {
        ui.finish(true);
    }
    let _ = worker.join();
    let _ = forward.join();
    tray::uninstall();
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_changes_survive_desktop_recreation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().to_owned();
        let (commands, actions) = mpsc::channel();
        let (events, updates) = mpsc::channel();
        let mut host = Host {
            state: State::default(),
            busy: false,
            dark: false,
            error: false,
            message: String::new(),
            icon: true,
            ui: None,
            commands,
            page: Some(super::super::Page::Traffic),
        };
        let state = host.state.clone();
        let worker =
            thread::spawn(move || engine::run(root, PathBuf::new(), state, actions, events));
        let mut buf = vec![];
        write(&mut buf, &Request::Action(Action::System(true)))?;
        let Request::Action(action) = read(&mut &buf[..])? else {
            panic!("missing action")
        };
        host.action(action);
        assert!(host.busy);
        host.engine(Box::new(updates.recv_timeout(Duration::from_secs(3))?));
        host.engine(Box::new(Event::Nodes(serde_json::json!({"节点":"HK"}))));
        host.engine(Box::new(Event::Health {
            confirmed: Some(true),
            unresponsive: false,
            tun: false,
            system: false,
        }));
        buf.clear();
        write(&mut buf, &host.initial())?;
        let Reply::Initial {
            state,
            busy,
            error,
            page,
            ..
        } = read(&mut &buf[..])?
        else {
            panic!("missing state")
        };
        assert!(!busy && !error && !state.running);
        assert!(state.switches.system && state.switches.tun);
        assert_eq!(state.nodes["节点"], "HK");
        assert!(matches!(page, Some(super::super::Page::Traffic)));
        assert!(!dir.path().join("proxy.json").exists());
        host.commands.send(Action::Quit).unwrap();
        worker.join().unwrap();
        Ok(())
    }

    #[test]
    fn rejects_truncated_and_oversized_frames() {
        assert!(read::<Request>(&mut &[10, 0, 0, 0, b'{'][..]).is_err());
        assert!(read::<Request>(&mut &u32::MAX.to_le_bytes()[..]).is_err());
    }
}
