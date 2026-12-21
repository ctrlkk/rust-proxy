//! Desktop shell. All changes to the running core go through engine actions.
mod activity;
mod app_proxy;
mod dashboard;
mod design;
mod editor;
mod host;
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
    sync::{
        OnceLock,
        mpsc::{Receiver, TryRecvError},
    },
    time::Duration,
};

// egui clones owned font bytes into ab_glyph. Borrow the system files instead,
// so only the pages used for glyph lookup need to be resident.
type FontFile = OnceLock<Option<(memmap2::Mmap, fs::File)>>;
static ZH: FontFile = OnceLock::new();
static ZH_BOLD: FontFile = OnceLock::new();
static LATIN_BOLD: FontFile = OnceLock::new();

fn system_font(cache: &'static FontFile, path: &str) -> Option<egui::FontData> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
    let (map, _) = cache
        .get_or_init(|| {
            let file = fs::File::options()
                .read(true)
                .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
                .open(path)
                .ok()?;
            // SAFETY: only installed Windows fonts are mapped. Keep the handle open
            // denying writes for the lifetime of the mapping. Replacement by rename
            // leaves the existing mapping backed by the original file.
            let map = unsafe { memmap2::Mmap::map(&file) }.ok()?;
            Some((map, file))
        })
        .as_ref()?;
    Some(egui::FontData::from_static(map))
}

#[test]
fn installed_fonts_are_borrowed_and_render_glyphs() {
    for (cache, path, text) in [
        (&ZH, r"C:\Windows\Fonts\msyh.ttc", "订阅流量"),
        (&ZH_BOLD, r"C:\Windows\Fonts\msyhbd.ttc", "节点选择"),
        (&LATIN_BOLD, r"C:\Windows\Fonts\segoeuib.ttf", "Rust Proxy"),
    ] {
        if !std::path::Path::new(path).exists() {
            continue;
        }
        let data = system_font(cache, path).expect("map installed font");
        assert!(matches!(data.font, std::borrow::Cow::Borrowed(_)));
        let mut fonts = egui::FontDefinitions::default();
        fonts.font_data.insert("test".into(), data.into());
        fonts
            .families
            .insert(egui::FontFamily::Proportional, vec!["test".into()]);
        let ctx = egui::Context::default();
        ctx.set_fonts(fonts);
        let _ = ctx.run(Default::default(), |ctx| {
            assert!(ctx.fonts(|f| f.has_glyphs(&egui::FontId::proportional(16.), text)));
        });
    }
}

pub fn run() -> eframe::Result {
    maintenance::entry();
    if std::env::args_os().nth(1).is_none_or(|s| s != "--ui") {
        if let Err(e) = host::run() {
            tray::error(&format!("启动失败：{e:#}"));
        }
        return Ok(());
    }
    let Ok(rx) = host::connect() else {
        return Ok(());
    };
    let (window, settings) = std::env::var_os("LOCALAPPDATA")
        .map(|root| {
            let dir = PathBuf::from(root).join("RustProxy");
            (settings::Window::load(&dir), settings::Settings::load(&dir))
        })
        .unwrap_or_default();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_active(true)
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
            if let Some(data) = system_font(&ZH, r"C:\Windows\Fonts\msyh.ttc") {
                fonts.font_data.insert("zh".into(), data.into());
                for family in fonts.families.values_mut() {
                    family.push("zh".into());
                }
            }
            let mut headings = Vec::new();
            for (name, cache, path) in [
                ("latin-bold", &LATIN_BOLD, r"C:\Windows\Fonts\segoeuib.ttf"),
                ("zh-bold", &ZH_BOLD, r"C:\Windows\Fonts\msyhbd.ttc"),
            ] {
                if let Some(data) = system_font(cache, path) {
                    fonts.font_data.insert(name.into(), data.into());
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
            Ok(match App::new(window, settings, cc, rx) {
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
#[derive(Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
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
    tray_available: bool,
    last_poll: Option<std::time::Instant>,
    polling: bool,
    dir: PathBuf,
    settings: settings::Settings,
    window: settings::Window,
    saved_window: settings::Window,
    maximize_on_start: bool,
    service_status: service::Status,
    service_checked: std::time::Instant,
    strategy: strategy::Options,
    strategy_msg: String,
    rx: Receiver<host::Reply>,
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
        if self.window != self.saved_window {
            let _ = self.window.save(&self.dir);
        }
        if !std::thread::panicking() {
            host::send(host::Request::Closed {
                exit: self.settings.exit_on_close,
                page: self.page,
            });
        }
    }
}
impl App {
    fn new(
        window: settings::Window,
        settings: settings::Settings,
        cc: &eframe::CreationContext<'_>,
        rx: Receiver<host::Reply>,
    ) -> anyhow::Result<Self> {
        use anyhow::Context;
        let dir = PathBuf::from(std::env::var_os("LOCALAPPDATA").context("无法定位用户目录")?)
            .join("RustProxy");
        let host::Reply::Initial {
            state,
            busy,
            msg,
            error,
            tray_available,
            page,
        } = rx.recv()?
        else {
            anyhow::bail!("后台握手失败")
        };
        let hwnd = tray::attach(cc, window.position)?;
        anyhow::ensure!(host::send(host::Request::Ready(hwnd)), "后台连接失败");
        let s = *state;
        let p = &s.profile;
        let page = page.unwrap_or(if p.source.is_empty() {
            Page::Subscriptions
        } else {
            Page::Home
        });
        let mut app = Self {
            proxies: Default::default(),
            activity: Default::default(),
            tray_available,
            last_poll: None,
            polling: false,
            settings,
            window,
            saved_window: window,
            maximize_on_start: window.maximized,
            service_status: service::Status::Unknown,
            service_checked: std::time::Instant::now(),
            strategy: p.strategy.clone(),
            strategy_msg: String::new(),
            dir,
            rx,
            page,
            busy,
            error,
            msg,
            pending_kernel: (busy && s.switches.kernel && !s.running).then_some(true),
            router: routing_ui::Editor::new(p),
            feeds: Default::default(),
            scripts: scripts::Editor::new(&p.scripts),
            s,
            group: String::new(),
            filter: String::new(),
            by_delay: false,
            delay: HashMap::new(),
            rules: vec![],
        };
        app.read_rules();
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
        self.busy = host::send(host::Request::Action(a));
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
        if std::mem::take(&mut self.maximize_on_start) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Maximized(true));
        } else {
            let zoom = ctx.zoom_factor();
            ctx.input(|i| self.window.observe(i.viewport(), zoom));
        }
        loop {
            let e = match self.rx.try_recv() {
                Ok(host::Reply::Event(e)) => *e,
                Ok(host::Reply::Busy) => {
                    self.busy = true;
                    continue;
                }
                Ok(host::Reply::Speed(speed, proxy_speed)) => {
                    let mut view = self.s.monitor.lock().unwrap();
                    view.global.speed = speed;
                    view.proxy_speed = proxy_speed;
                    self.polling = false;
                    continue;
                }
                Ok(host::Reply::Meter(display)) => {
                    *self.s.monitor.lock().unwrap() = *display;
                    self.polling = false;
                    continue;
                }
                Ok(host::Reply::Initial { .. }) | Err(TryRecvError::Disconnected) => {
                    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    return;
                }
                Err(TryRecvError::Empty) => break,
            };
            match e {
                Event::Nodes(nodes) => self.s.nodes = nodes,
                Event::Strategy(msg) => self.strategy_msg = msg,
                Event::Done(mut s, msg) => {
                    s.monitor = self.s.monitor.clone();
                    self.last_poll = None;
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
                Event::Failure(mut s, msg) => {
                    s.monitor = self.s.monitor.clone();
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
        if !self.polling
            && self
                .last_poll
                .is_none_or(|last| last.elapsed() >= Duration::from_millis(900))
        {
            self.polling = host::send(host::Request::Poll {
                traffic: self.page == Page::Traffic,
                details: matches!(self.page, Page::Logs | Page::Connections),
                dark: ctx.style().visuals.dark_mode,
            });
            self.last_poll = Some(std::time::Instant::now());
        }
        self.proxies.poll(ctx);
        if self.page == Page::Settings && self.service_checked.elapsed() >= Duration::from_secs(2) {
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
        tray::keep_draft(
            self.tray_available
                && !self.settings.exit_on_close
                && (self.scripts.dirty(&self.s)
                    || self.router.dirty(&self.s.profile)
                    || self.strategy != self.s.profile.strategy
                    || self.feeds.dirty(&self.s.profile.subscriptions)
                    || self.settings.dirty(self.s.profile.network)
                    || self.proxies.dirty()),
        );
    }
}
