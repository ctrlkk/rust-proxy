//! Desktop shell. All changes to the running core go through engine actions.
mod activity;
mod app_proxy;
mod dashboard;
mod design;
mod editor;
mod maintenance;
mod nodes;
mod routing_ui;
mod scripts;
mod settings;
mod subscriptions;
mod tray;
use crate::{engine, platform, profile, service, strategy};
use eframe::egui::{self};
use engine::{Action, Event, State};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

pub fn run() -> eframe::Result {
    maintenance::entry();
    if tray::reopen() {
        return Ok(());
    }
    let (window, settings) = std::env::var_os("LOCALAPPDATA")
        .map(|root| {
            let dir = PathBuf::from(root).join("RustProxy");
            (settings::Window::load(&dir), settings::Settings::load(&dir))
        })
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_active(!settings.silent_start)
            .with_icon(design::app_icon())
            .with_inner_size(window.size)
            .with_min_inner_size(settings::Window::MIN),
        ..Default::default()
    };
    eframe::run_native(
        "Rust Proxy",
        options,
        Box::new(move |cc| {
            let mut fonts = egui::FontDefinitions::default();
            if let Ok(data) = fs::read(r"C:\Windows\Fonts\msyh.ttc") {
                fonts
                    .font_data
                    .insert("zh".into(), egui::FontData::from_owned(data).into());
                for family in fonts.families.values_mut() {
                    family.push("zh".into());
                }
            }
            let mut headings = Vec::new();
            for (name, path) in [
                ("latin-bold", r"C:\Windows\Fonts\segoeuib.ttf"),
                ("zh-bold", r"C:\Windows\Fonts\msyhbd.ttc"),
            ] {
                if let Ok(data) = fs::read(path) {
                    fonts
                        .font_data
                        .insert(name.into(), egui::FontData::from_owned(data).into());
                    headings.push(name.to_owned());
                }
            }
            headings.extend(
                fonts.families[&egui::FontFamily::Proportional]
                    .iter()
                    .cloned(),
            );
            fonts
                .families
                .insert(egui::FontFamily::Name("heading".into()), headings);
            cc.egui_ctx.set_fonts(fonts);
            cc.egui_ctx.all_styles_mut(|s| {
                design::style(s);
                s.text_styles
                    .insert(egui::TextStyle::Heading, design::heading(21.));
            });
            Ok(match App::new(window, settings, cc) {
                Ok(a) => {
                    a.settings.apply(&cc.egui_ctx);
                    Box::new(a) as Box<dyn eframe::App>
                }
                Err(e) => Box::new(ErrorApp(format!("{e:#}"))),
            })
        }),
    )
}
struct ErrorApp(String);
impl eframe::App for ErrorApp {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading("启动失败");
            ui.label(&self.0);
        });
    }
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Apps,
    Environment,
    Connections,
    Logs,
    Traffic,
    Home,
    Nodes,
    Subscriptions,
    Routing,
    Settings,
    Strategy,
    Scripts,
}

impl Page {
    fn title(self) -> &'static str {
        match self {
            Self::Apps => "应用代理",
            Self::Environment => "用户环境变量",
            Self::Connections => "连接",
            Self::Logs => "日志",
            Self::Traffic => "流量统计",
            Self::Home => "概览",
            Self::Nodes => "节点",
            Self::Subscriptions => "订阅",
            Self::Routing => "分流规则",
            Self::Settings => "设置",
            Self::Strategy => "节点策略",
            Self::Scripts => "扩展脚本",
        }
    }
}

struct App {
    proxies: app_proxy::Panel,
    activity: activity::Panel,
    _lock: fs::File,
    dir: PathBuf,
    settings: settings::Settings,
    window: settings::Window,
    saved_window: settings::Window,
    maximize_on_start: bool,
    service_status: service::Status,
    service_checked: std::time::Instant,
    strategy: strategy::Options,
    strategy_msg: String,
    tx: Sender<Action>,
    rx: Receiver<Event>,
    thread: Option<std::thread::JoinHandle<()>>,
    s: State,
    page: Page,
    busy: bool,
    error: bool,
    msg: String,
    pending_kernel: Option<bool>,
    feeds: subscriptions::Editor,
    scripts: scripts::Editor,
    router: routing_ui::Editor,
    group: String,
    filter: String,
    by_delay: bool,
    delay: HashMap<String, u64>,
    rules: Vec<String>,
}
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.tx.send(Action::Quit);
        if self.window != self.saved_window {
            let _ = self.window.save(&self.dir);
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl App {
    fn new(
        window: settings::Window,
        settings: settings::Settings,
        cc: &eframe::CreationContext<'_>,
    ) -> anyhow::Result<Self> {
        use anyhow::Context;
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法定位用户目录")?)
            .join("RustProxy");
        fs::create_dir_all(&dir)?;
        let lock = fs::File::create(dir.join("app.lock"))?;
        lock.try_lock().context("已有实例正在运行")?;
        platform::restore(&dir.join("proxy.json")).context("系统代理恢复失败")?;
        platform::contain_children(true)?;
        let p = profile::load(&dir.join("profile.json"))?;
        let page = if p.source.is_empty() {
            Page::Subscriptions
        } else {
            Page::Home
        };
        let (tx, commands) = mpsc::channel();
        let (events, rx) = mpsc::channel();
        let switches = engine::Switches::load(&dir);
        let warning = switches.is_err();
        let s = State {
            profile: p.clone(),
            switches: switches.unwrap_or_default(),
            ..Default::default()
        };
        let exe = std::env::current_exe()?.with_file_name("mihomo.exe");
        let status = tray::install(cc, &settings, tx.clone(), window.position);
        let thread = {
            let dir = dir.clone();
            let s = s.clone();
            std::thread::spawn(move || {
                engine::run_with_status(dir, exe, s, commands, events, status)
            })
        };
        let mut app = Self {
            proxies: Default::default(),
            activity: Default::default(),
            _lock: lock,
            settings,
            window,
            saved_window: window,
            maximize_on_start: window.maximized,
            service_status: service::status(),
            service_checked: std::time::Instant::now(),
            strategy: p.strategy.clone(),
            strategy_msg: String::new(),
            dir,
            tx,
            rx,
            thread: Some(thread),
            s,
            page,
            busy: false,
            error: false,
            msg: "就绪".into(),
            pending_kernel: None,
            router: routing_ui::Editor::new(&p),
            feeds: Default::default(),
            scripts: scripts::Editor::new(&p.scripts),
            group: String::new(),
            filter: String::new(),
            by_delay: false,
            delay: HashMap::new(),
            rules: vec![],
        };
        app.read_rules();
        if warning {
            app.error = true;
            app.msg = "无法读取 switches.json，已安全关闭所有开关".into();
        } else if app.s.switches.kernel {
            app.send(Action::Kernel(true));
        }
        Ok(app)
    }
    fn read_rules(&mut self) {
        self.rules = self
            .s
            .profile
            .config(false, 1, "", 2)
            .ok()
            .and_then(|y| serde_yaml::from_value(y["rules"].clone()).ok())
            .unwrap_or_default();
    }
    fn send(&mut self, a: Action) {
        if self.busy {
            return;
        }
        self.pending_kernel = match &a {
            Action::Kernel(on) => Some(*on),
            _ => None,
        };
        let progress = match &a {
            Action::Tun(true) if self.s.running => "正在开启 TUN，等待虚拟网卡就绪…",
            Action::Tun(false) if self.s.running => "正在关闭 TUN，等待虚拟网卡释放…",
            _ => "正在处理…",
        };
        self.busy = self.tx.send(a).is_ok();
        tray::set_busy(self.busy);
        if !self.busy {
            self.pending_kernel = None
        }
        self.error = !self.busy;
        self.msg = if self.busy {
            progress
        } else {
            "后台服务已退出，请重启"
        }
        .into();
    }
    fn kernel_status(&self) -> &'static str {
        match self.pending_kernel {
            Some(true) => "正在启动",
            Some(false) => "正在停止",
            None if self.s.unresponsive => "控制接口无响应",
            None if self.s.running => "运行中",
            None if self.s.switches.kernel => "未运行",
            None => "已停止",
        }
    }
    fn subscription(&mut self, ui: &mut egui::Ui) {
        if let Some(op) = self
            .feeds
            .show(ui, &self.s.profile.subscriptions, self.s.running)
        {
            self.send(Action::Subscription(op));
        }
    }
    fn rules(&mut self, ui: &mut egui::Ui) {
        if let Some(a) = self.router.show(ui, &self.s, &self.rules) {
            self.send(a)
        }
    }
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        // Apply after the initial client size. On Windows setting both in the
        // builder can leave the normal dimensions on a maximized window.
        if !tray::silent() {
            if std::mem::take(&mut self.maximize_on_start) {
                ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
            } else {
                let zoom = ctx.zoom_factor();
                ctx.input(|i| self.window.observe(i.viewport(), zoom));
            }
        }
        self.busy |= tray::pending();
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Nodes(nodes) => self.s.nodes = nodes,
                Event::Strategy(msg) => self.strategy_msg = msg,
                Event::Done(s, msg) => {
                    self.scripts.finished(None);
                    self.pending_kernel = None;
                    let imported = self.s.profile.source != s.profile.source;
                    if self.page == Page::Subscriptions
                        && self.s.profile.source.is_empty()
                        && !s.profile.source.is_empty()
                    {
                        self.page = Page::Home;
                    }
                    if self.s.profile.subscriptions != s.profile.subscriptions {
                        self.feeds = Default::default();
                    }
                    let changed = imported
                        || self.s.profile.routes != s.profile.routes
                        || self.s.profile.strategy != s.profile.strategy;
                    if changed || !s.running {
                        self.strategy_msg.clear();
                        self.delay.clear()
                    }
                    self.s = s;
                    if changed {
                        self.read_rules();
                        self.router.refresh(&self.s.profile);
                        if imported {
                            self.group.clear();
                            self.filter.clear();
                        }
                    }
                    self.msg = msg;
                    self.busy = false;
                    self.error = false;
                }
                Event::Health {
                    confirmed,
                    unresponsive,
                    tun,
                    system,
                } => {
                    self.s.unresponsive = unresponsive;
                    self.s.tun = tun;
                    if let Some(active) = confirmed {
                        self.s.switches.tun = active;
                        if self.error && self.msg.contains("TUN") {
                            self.error = false;
                            self.msg = if active {
                                "已确认 TUN 开启"
                            } else {
                                "已确认 TUN 关闭"
                            }
                            .into();
                        }
                    }
                    self.s.system = system;
                }
                Event::Failure(s, msg) => {
                    self.scripts.finished(Some(&msg));
                    self.pending_kernel = None;
                    self.s = s;
                    self.msg = msg;
                    self.error = true;
                    self.busy = false;
                }
                Event::Delay(n, d) => {
                    self.delay.insert(n, d);
                }
            }
        }
        tray::sync(ctx, &self.s, self.busy);
        self.proxies.poll(ctx);
        if self.service_checked.elapsed() >= Duration::from_secs(2) {
            self.service_status = service::status();
            self.service_checked = std::time::Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(if self.busy { 80 } else { 500 }));
        let focus = self.page == Page::Scripts && self.scripts.maximized;
        if !focus {
            self.sidebar(ctx);
        }
        egui::TopBottomPanel::bottom("status")
            .exact_height(20.)
            .frame(
                egui::Frame::new()
                    .fill(ctx.style().visuals.window_fill)
                    .inner_margin(egui::Margin::symmetric(9, 1)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().interact_size.y = 18.;
                ui.spacing_mut().item_spacing.x = 6.;
                ui.horizontal(|ui| {
                    let color = if self.error {
                        ui.visuals().error_fg_color
                    } else {
                        design::accent(ui.visuals().dark_mode)
                    };
                    if self.busy {
                        ui.add(egui::Spinner::new().size(12.));
                    } else {
                        let (r, _) =
                            ui.allocate_exact_size(egui::vec2(7., 14.), egui::Sense::hover());
                        ui.painter().circle_filled(r.center(), 2.5, color);
                    }
                    ui.add(
                        egui::Label::new(egui::RichText::new(&self.msg).size(12.).color(color))
                            .truncate(),
                    )
                    .on_hover_text(&self.msg);
                });
            });
        egui::CentralPanel::default()
            .frame(
                egui::Frame::central_panel(&ctx.style())
                    .inner_margin(egui::Margin::symmetric(18, 14)),
            )
            .show(ctx, |ui| {
                if !focus {
                    self.header(ui);
                }
                ui.push_id(self.page.title(), |ui| {
                    ui.add_enabled_ui(!self.busy || self.page == Page::Settings, |ui| {
                        match self.page {
                            Page::Apps | Page::Environment => self.proxies.show(
                                ui,
                                self.page == Page::Environment,
                                &self.dir,
                                self.s.profile.network.port,
                                self.s.running,
                            ),
                            Page::Logs | Page::Connections | Page::Traffic => {
                                if let Some(action) = self.activity.show(ui, self.page, &self.s) {
                                    self.send(action);
                                }
                            }
                            Page::Home => {
                                egui::ScrollArea::vertical().show(ui, |ui| self.home(ui));
                            }
                            Page::Nodes => self.nodes(ui),
                            Page::Subscriptions => {
                                egui::ScrollArea::vertical().show(ui, |ui| self.subscription(ui));
                            }
                            Page::Routing => {
                                design::card(ui).show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    self.rules(ui);
                                });
                            }
                            Page::Settings => {
                                if let Some(op) = self.settings.show(
                                    ui,
                                    &self.dir,
                                    self.service_status,
                                    &self.s,
                                    self.busy,
                                ) {
                                    self.send(op);
                                }
                            }
                            Page::Strategy => self.strategy_page(ui),
                            Page::Scripts => {
                                if let Some(a) = self.scripts.show(ui, &self.s) {
                                    self.send(a);
                                }
                            }
                        }
                    });
                });
            });
    }
}
