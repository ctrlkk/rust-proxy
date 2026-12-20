//! Desktop shell. All changes to the running core go through engine actions.
mod nodes;
mod routing_ui;
mod scripts;
mod settings;
mod subscriptions;
use crate::{engine, platform, profile, service, strategy};
use eframe::egui::{self, Color32, RichText};
use engine::{Action, Event, State};
use std::{
    collections::HashMap,
    fs,
    path::PathBuf,
    sync::mpsc::{self, Receiver, Sender},
    time::Duration,
};

pub fn run() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1000., 680.])
            .with_min_inner_size([760., 520.]),
        ..Default::default()
    };
    eframe::run_native(
        "Rust Proxy",
        options,
        Box::new(|cc| {
            let mut fonts = egui::FontDefinitions::default();
            if let Ok(data) = fs::read(r"C:\Windows\Fonts\msyh.ttc") {
                fonts
                    .font_data
                    .insert("zh".into(), egui::FontData::from_owned(data).into());
                for family in fonts.families.values_mut() {
                    family.push("zh".into());
                }
            }
            cc.egui_ctx.set_fonts(fonts);
            cc.egui_ctx.all_styles_mut(settings::style);
            Ok(match App::new() {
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
    Home,
    Nodes,
    Subscriptions,
    Routing,
    Settings,
    Strategy,
    Scripts,
}

impl Page {
    const ALL: [Self; 7] = [
        Self::Home,
        Self::Nodes,
        Self::Subscriptions,
        Self::Routing,
        Self::Settings,
        Self::Strategy,
        Self::Scripts,
    ];
    fn title(self) -> &'static str {
        match self {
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
    _lock: fs::File,
    dir: PathBuf,
    settings: settings::Settings,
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
    delay: HashMap<String, u64>,
    rules: Vec<String>,
}
impl Drop for App {
    fn drop(&mut self) {
        let _ = self.tx.send(Action::Quit);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl App {
    fn new() -> anyhow::Result<Self> {
        use anyhow::Context;
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法定位用户目录")?)
            .join("RustProxy");
        fs::create_dir_all(&dir)?;
        let lock = fs::File::create(dir.join("app.lock"))?;
        lock.try_lock().context("已有实例正在运行")?;
        platform::restore(&dir.join("proxy.json")).context("系统代理恢复失败")?;
        platform::contain_children()?;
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
        let thread = {
            let dir = dir.clone();
            let s = s.clone();
            std::thread::spawn(move || engine::run(dir, exe, s, commands, events))
        };
        let mut app = Self {
            _lock: lock,
            settings: settings::Settings::load(&dir),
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
        self.busy = self.tx.send(a).is_ok();
        if !self.busy {
            self.pending_kernel = None
        }
        self.error = !self.busy;
        self.msg = if self.busy {
            "正在处理…"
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
    fn home(&mut self, ui: &mut egui::Ui) {
        let list = &self.s.profile.subscriptions;
        if let Some(first) = list.first() {
            ui.horizontal_wrapped(|ui| {
                ui.strong(format!("主订阅：{}", first.name));
                ui.weak(format!(
                    "已启用 {}/{}",
                    list.iter().filter(|f| f.enabled).count(),
                    list.len()
                ));
                if ui.link("管理订阅").clicked() {
                    self.page = Page::Subscriptions;
                }
            });
        }
        if self.service_status == service::Status::Legacy {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "检测到旧版服务，使用 TUN 前请更新。",
                );
                if ui.button("前往设置").clicked() {
                    self.page = Page::Settings;
                }
            });
        }
        let running = self.s.running;
        let prefs = self.s.switches;
        ui.add_enabled_ui(!self.s.profile.source.is_empty() || prefs.kernel, |ui| {
            if switch(
                ui,
                "Mihomo 内核",
                self.pending_kernel.unwrap_or(running),
                self.kernel_status(),
            ) {
                self.send(Action::Kernel(!running));
            }
        });
        if self.s.profile.source.is_empty() {
            if ui.button("添加订阅").clicked() {
                self.page = Page::Subscriptions;
            }
        } else {
            ui.weak("HTTP / SOCKS5   127.0.0.1:7890   ·   下次打开客户端时恢复开关状态");
        }
        if prefs.kernel
            && !running
            && self.pending_kernel.is_none()
            && ui.button("取消下次自动启动").clicked()
        {
            self.send(Action::Kernel(false));
        }
        ui.separator();
        let status = |actual: bool, enabled: bool| {
            if actual {
                "已启用"
            } else if !enabled {
                "已关闭"
            } else if running {
                "未生效"
            } else {
                "等待内核启动"
            }
        };
        if switch(
            ui,
            "TUN 虚拟网卡",
            prefs.tun,
            if self.s.unresponsive {
                "未知"
            } else {
                status(self.s.tun, prefs.tun)
            },
        ) {
            self.send(Action::Tun(!prefs.tun));
        }
        ui.weak(
            if self.s.via_service || (!running && self.service_status == service::Status::Running) {
                "系统服务已就绪，可直接切换 TUN。"
            } else {
                "可在设置中安装系统服务，或以管理员身份运行。"
            },
        );
        if switch(
            ui,
            "Windows 系统代理",
            prefs.system,
            status(self.s.system, prefs.system),
        ) {
            self.send(Action::System(!prefs.system));
        }
        ui.weak("停止内核或退出时恢复 Windows 原代理，保留开关偏好。");
        ui.separator();
        ui.horizontal(|ui| {
            ui.label("代理模式");
            for (i, m) in ["规则", "全局", "直连"].iter().enumerate() {
                if ui.selectable_label(i == self.s.profile.mode, *m).clicked() {
                    if i == 1 {
                        self.group = "GLOBAL".into()
                    }
                    self.send(Action::Mode(i));
                }
            }
        });
        ui.label(
            [
                "按顺序匹配分流规则，首条命中生效。",
                "所有流量使用 GLOBAL 组。请在节点页确认出口。",
                "流量直接访问目标，仍经过本地内核。",
            ][self.s.profile.mode],
        );
    }
    fn subscription(&mut self, ui: &mut egui::Ui) {
        if let Some(op) = self
            .feeds
            .show(ui, &self.s.profile.subscriptions, self.s.running)
        {
            self.send(Action::Subscription(op));
        }
        ui.separator();
        ui.label(format!("数据目录：{}", self.dir.display()));
        ui.label(format!(
            "内核：Mihomo    /    当前规则：{} 条",
            self.rules.len()
        ));
    }
    fn rules(&mut self, ui: &mut egui::Ui) {
        if let Some(a) = self.router.show(ui, &self.s, &self.rules) {
            self.send(a)
        }
    }
}
fn switch(ui: &mut egui::Ui, name: &str, on: bool, status: &str) -> bool {
    ui.horizontal(|ui| {
        let (rect, response) = ui.allocate_exact_size(egui::vec2(48., 26.), egui::Sense::click());
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::Checkbox, ui.is_enabled(), on, name)
        });
        let t = ui.ctx().animate_bool(response.id, on);
        let track = if on {
            Color32::from_rgb(14, 133, 111)
        } else {
            Color32::from_rgb(111, 120, 132)
        };
        let painter = ui.painter();
        painter.rect_filled(rect, 13., track);
        let center = egui::pos2(rect.left() + 13. + 22. * t, rect.center().y);
        painter.circle_filled(
            center,
            if response.hovered() { 11. } else { 10. },
            Color32::WHITE,
        );
        if response.has_focus() {
            painter.rect_stroke(
                rect.expand(2.),
                15.,
                ui.visuals().selection.stroke,
                egui::StrokeKind::Outside,
            );
        }
        let label =
            ui.add(egui::Label::new(RichText::new(name).strong()).sense(egui::Sense::click()));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let color = match status {
                "运行中" | "已启用" => settings::accent(ui.visuals().dark_mode),
                "未运行" | "未生效" | "未知" | "控制接口无响应" => {
                    ui.visuals().error_fg_color
                }
                _ => ui.visuals().text_color(),
            };
            ui.colored_label(color, status);
        });
        response
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .clicked()
            || label.clicked()
    })
    .inner
}
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        while let Ok(e) = self.rx.try_recv() {
            match e {
                Event::Nodes(nodes) => self.s.nodes = nodes,
                Event::Strategy(msg) => self.strategy_msg = msg,
                Event::Done(s, msg) => {
                    self.pending_kernel = None;
                    let imported = self.s.profile.source != s.profile.source;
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
                    unresponsive,
                    tun,
                    system,
                } => {
                    self.s.unresponsive = unresponsive;
                    self.s.tun = tun;
                    self.s.system = system;
                }
                Event::Failure(s, msg) => {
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
        if self.service_checked.elapsed() >= Duration::from_secs(2) {
            self.service_status = service::status();
            self.service_checked = std::time::Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(if self.busy { 80 } else { 500 }));
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                if self.busy {
                    ui.spinner();
                }
                ui.colored_label(
                    if self.error {
                        ui.visuals().error_fg_color
                    } else {
                        settings::accent(ui.visuals().dark_mode)
                    },
                    &self.msg,
                );
            });
        });
        egui::SidePanel::left("nav")
            .exact_width(175.)
            .resizable(false)
            .show(ctx, |ui| {
                ui.add_space(20.);
                ui.heading(
                    RichText::new("Rust Proxy")
                        .strong()
                        .color(settings::accent(ui.visuals().dark_mode)),
                );
                ui.label(format!("内核 · {}", self.kernel_status()));
                ui.add_space(25.);
                for page in Page::ALL {
                    if ui
                        .add_sized(
                            [155., 40.],
                            egui::SelectableLabel::new(page == self.page, page.title()),
                        )
                        .clicked()
                    {
                        self.page = page;
                    }
                }
                ui.separator();
                if self.s.system {
                    ui.label("系统代理  ·  开");
                }
                if self.s.tun {
                    ui.label("TUN  ·  开");
                }
            });
        egui::CentralPanel::default()
            .frame(egui::Frame::central_panel(&ctx.style()).inner_margin(26))
            .show(ctx, |ui| {
                ui.heading(self.page.title());
                ui.add_space(15.);
                ui.add_enabled_ui(!self.busy || self.page == Page::Settings, |ui| {
                    match self.page {
                        Page::Home => {
                            egui::ScrollArea::vertical().show(ui, |ui| self.home(ui));
                        }
                        Page::Nodes => self.nodes(ui),
                        Page::Subscriptions => {
                            egui::ScrollArea::vertical().show(ui, |ui| self.subscription(ui));
                        }
                        Page::Routing => self.rules(ui),
                        Page::Settings => {
                            if let Some(op) = self.settings.show(
                                ui,
                                &self.dir,
                                self.service_status,
                                self.s.running,
                                self.s.via_service,
                                self.busy,
                            ) {
                                self.send(Action::Maintain(op));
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
    }
}
