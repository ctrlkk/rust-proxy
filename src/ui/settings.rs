//! Desktop preferences and service controls.
use crate::{
    platform, profile,
    service::{Maintenance, Status},
};
use eframe::egui::{self, ThemePreference};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

/// Logical client size, independent of monitor DPI and the editor zoom.
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
pub(super) struct Window {
    pub size: [f32; 2],
    /// Outer frame origin in physical virtual-desktop pixels (may be negative).
    #[serde(default)]
    pub position: Option<[i32; 2]>,
    pub maximized: bool,
}
impl Default for Window {
    fn default() -> Self {
        Self {
            size: [900., 560.],
            position: None,
            maximized: false,
        }
    }
}
impl Window {
    pub const MIN: [f32; 2] = [760., 520.];
    fn valid(self) -> bool {
        self.size
            .into_iter()
            .zip(Self::MIN)
            .all(|(n, min)| (min..=32768.).contains(&n))
    }
    pub fn load(dir: &Path) -> Self {
        fs::read(dir.join("window.json"))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Self>(&bytes).ok())
            .filter(|w| w.valid())
            .unwrap_or_default()
    }
    pub fn save(&self, dir: &Path) -> anyhow::Result<()> {
        profile::save(&dir.join("window.json"), self)
    }
    pub fn observe(&mut self, view: &egui::ViewportInfo, zoom: f32) {
        if view.minimized == Some(true) || view.fullscreen == Some(true) {
            return;
        }
        if view.maximized == Some(true) {
            self.maximized = true;
            return;
        }
        if let Some(rect) = view.inner_rect {
            let size = (rect.size() * zoom).round().into();
            let normal = Self {
                size,
                position: view
                    .outer_rect
                    .zip(view.native_pixels_per_point)
                    .map(|(outer, dpi)| {
                        let point = outer.min * (dpi * zoom);
                        [point.x.round() as i32, point.y.round() as i32]
                    })
                    .or(self.position),
                maximized: false,
            };
            if normal.valid() {
                *self = normal;
            }
        }
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Theme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    #[serde(skip)]
    network: Option<profile::Network>,
    theme: Theme,
    pub(super) exit_on_close: bool,
    pub(super) silent_start: bool,
    #[serde(skip)]
    startup: Option<bool>,
    #[serde(skip)]
    feedback: Option<Result<String, String>>,
}

use super::design::{accent, card};
impl Settings {
    pub(super) fn dark(&self) -> bool {
        match self.theme {
            Theme::Dark => true,
            Theme::Light => false,
            Theme::System => winreg::RegKey::predef(winreg::enums::HKEY_CURRENT_USER)
                .open_subkey(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize")
                .and_then(|k| k.get_value::<u32, _>("AppsUseLightTheme"))
                .is_ok_and(|value| value == 0),
        }
    }
    pub(super) fn dirty(&self, saved: profile::Network) -> bool {
        self.network.is_some_and(|draft| draft != saved)
    }
    pub fn load(dir: &Path) -> Self {
        match fs::read(dir.join("settings.json")) {
            Ok(data) => serde_json::from_slice(&data).unwrap_or_else(|_| Self::warning()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(_) => Self::warning(),
        }
    }
    fn warning() -> Self {
        Self {
            feedback: Some(Err("无法读取 settings.json，已暂时跟随系统主题。".into())),
            ..Self::default()
        }
    }
    pub fn apply(&self, ctx: &egui::Context) {
        ctx.set_theme(match self.theme {
            Theme::System => ThemePreference::System,
            Theme::Dark => ThemePreference::Dark,
            Theme::Light => ThemePreference::Light,
        });
    }
    fn save(&self, dir: &Path) -> anyhow::Result<()> {
        profile::save(&dir.join("settings.json"), self)
    }
    fn persist(&mut self, ctx: &egui::Context, dir: &Path) {
        self.apply(ctx);
        self.feedback = Some(
            self.save(dir)
                .map(|_| "设置已保存".into())
                .map_err(|e| format!("本次设置已生效，保存失败：{e}")),
        );
    }
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        status: Status,
        state: &crate::engine::State,
        busy: bool,
    ) -> Option<crate::engine::Action> {
        let running = state.running;
        let via_service = state.via_service;
        let mut network_action = None;
        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            card(ui).show(ui,|ui|{ui.set_width(ui.available_width());ui.strong("外观");
            let old = self.theme;
            ui.horizontal_wrapped(|ui| {
                ui.label("主题");
                ui.selectable_value(&mut self.theme, Theme::System, "跟随系统");
                ui.selectable_value(&mut self.theme, Theme::Light, "浅色");
                ui.selectable_value(&mut self.theme, Theme::Dark, "暗色");
            });
            let mut hide = !self.exit_on_close;
            if super::design::switch(ui,ui.id().with("tray"),"关闭到托盘",&mut hide).changed() {
                self.exit_on_close = !hide;
                self.persist(ui.ctx(),dir);
            }
            ui.weak("关闭到托盘时释放界面，保留内核运行。存在未保存的草稿时仅隐藏窗口。");
            if old != self.theme {
                self.persist(ui.ctx(),dir);
            }
            });
            card(ui).show(ui,|ui|{
                ui.set_width(ui.available_width());
                ui.strong("启动");
                if self.startup.is_none() {
                    match platform::startup::configure(None) {
                        Ok(on) => self.startup = Some(on),
                        Err(e) => {
                            ui.colored_label(ui.visuals().error_fg_color,format!("读取启动项失败：{e}"));
                        }
                    }
                }
                if let Some(mut on) = self.startup
                    && super::design::switch(ui,ui.id().with("startup"),"开机自启动",&mut on).changed() {
                    match platform::startup::configure(Some(on)) {
                        Ok(saved) => self.startup = Some(saved),
                        Err(e) => self.feedback = Some(Err(format!("启动项设置失败：{e}"))),
                    }
                }
                ui.weak("登录当前 Windows 账户时自动启动 Rust Proxy。");
                if super::design::switch(ui,ui.id().with("silent"),"静默启动",&mut self.silent_start).changed() {
                    self.persist(ui.ctx(),dir);
                }
                ui.weak("启动时只显示托盘图标。点击图标或再次运行程序可打开主窗口。");
            });
            card(ui).show(ui,|ui|{
                ui.set_width(ui.available_width());
                ui.horizontal(|ui|{
                    ui.strong("代理监听");
                    if running {ui.weak("停止内核后可修改");}
                });
                let saved=state.profile.network;
                if running{self.network=None;}
                let draft=self.network.get_or_insert(saved);
                ui.add_enabled_ui(!busy&&!running,|ui|{
                    ui.horizontal_wrapped(|ui|{
                        ui.label("HTTP / SOCKS5 端口");
                        ui.add(egui::DragValue::new(&mut draft.port).range(1..=65535).speed(1.));
                        ui.add_space(6.);
                        super::design::switch(ui,ui.id().with("lan"),"允许局域网连接",&mut draft.lan);
                        if ui.add_enabled(*draft!=saved,egui::Button::new("保存")).clicked(){
                            network_action=Some(crate::engine::Action::Network(*draft));
                        }
                        if *draft!=saved&&ui.button("撤销").clicked(){*draft=saved;}
                    });
                });
                if draft.lan{
                    ui.colored_label(ui.visuals().warn_fg_color,"同一私有网络的设备可通过本机 IPv4 地址使用代理，无需密码。仅在可信网络开启。");
                }else{ui.weak("仅本机可用。控制接口始终只允许本机访问。");}
            });
            card(ui).show(ui,|ui|{ui.set_width(ui.available_width());
            ui.strong("系统服务");
            let state=match status{
                Status::Missing=>"未安装",Status::Stopped=>"已停止",Status::Running=>"运行中",
                Status::Changing=>"正在切换",Status::Unknown=>"状态未知",Status::Legacy=>"旧版运行中，请更新"
            };
            let mode=if !running{"内核已停止"}else if via_service{"服务模式"}else{"本地模式"};
            let role=if platform::admin(){"管理员"}else{"普通用户"};
            ui.label(format!("服务：{state}    ·    {mode}    ·    客户端：{role}"));
            ui.weak("服务随 Windows 启动，仅在客户端请求时运行内核。安装后当前账户无需以管理员身份运行客户端即可使用 TUN。");
            ui.add_enabled_ui(!running&&!busy,|ui|{
                ui.horizontal_wrapped(|ui|{
                    match status{
                        Status::Missing if ui.button("安装系统服务").clicked()=>action=Some(Maintenance::Install),
                        Status::Stopped|Status::Running|Status::Legacy=>{
                            if ui.button("更新服务").clicked(){action=Some(Maintenance::Upgrade)}
                            if status!=Status::Legacy&&ui.button(if status==Status::Stopped{"启动服务"}else{"重启服务"}).clicked(){action=Some(Maintenance::Restart)}
                            if ui.button("卸载服务").clicked(){action=Some(Maintenance::Remove)}
                        }
                        _=>()
                    }
                });
            });
            ui.weak("维护前请先停止内核。安装、重启和卸载需要 Windows 管理员授权。");
            });card(ui).show(ui,|ui|{ui.set_width(ui.available_width());
            ui.strong("数据保存目录");
            let path = dir.display().to_string();
            egui::Frame::group(ui.style())
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.add(egui::Label::new(&path).wrap().selectable(true));
                });
            ui.horizontal_wrapped(|ui| {
                if ui.button("打开目录").clicked() {
                    self.feedback = platform::open_directory(dir)
                        .err()
                        .map(|e| Err(e.to_string()));
                }
                if ui.button("复制路径").clicked() {
                    ui.ctx().copy_text(path);
                    self.feedback = Some(Ok("数据目录路径已复制".into()));
                }
            });
            ui.weak(
                "这里保存订阅、分流规则、界面设置和内核日志。订阅文件包含明文凭据，请勿直接分享。",
            );
            });match &self.feedback {
                Some(Ok(msg)) => {
                    ui.colored_label(accent(ui.visuals().dark_mode), msg);
                }
                Some(Err(msg)) => {
                    ui.colored_label(ui.visuals().error_fg_color, msg);
                }
                None => (),
            }
        });
        network_action.or_else(|| action.map(crate::engine::Action::Maintain))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn window_remembers_normal_size_across_maximize_and_minimize() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let mut window = Window::load(temp.path());
        assert_eq!(window, Window::default());
        fs::write(
            temp.path().join("window.json"),
            r#"{"size":[800,530],"maximized":false}"#,
        )?;
        let old = Window::load(temp.path());
        assert_eq!(old.position, None);
        assert_eq!(old.size, [800., 530.]);
        let mut v = egui::ViewportInfo {
            native_pixels_per_point: Some(1.5),
            outer_rect: Some(egui::Rect::from_min_size(
                egui::pos2(-640., 80.),
                egui::vec2(816., 560.),
            )),
            inner_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(800., 520.),
            )),
            ..Default::default()
        };
        window.observe(&v, 1.25);
        v.outer_rect = Some(egui::Rect::ZERO);
        v.maximized = Some(true);
        window.observe(&v, 1.);
        v.maximized = Some(false);
        v.minimized = Some(true);
        window.observe(&v, 1.);
        window.save(temp.path())?;
        assert_eq!(
            Window::load(temp.path()),
            Window {
                size: [1000., 650.],
                position: Some([-1200, 150]),
                maximized: true
            }
        );
        fs::write(
            temp.path().join("window.json"),
            r#"{"size":[0,0],"maximized":true}"#,
        )?;
        assert_eq!(Window::load(temp.path()), Window::default());
        Ok(())
    }
    #[test]
    fn theme_round_trip_and_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(crate::ui::design::style);
        let mut settings = Settings::load(dir);
        assert!(settings.theme == Theme::System);
        assert!(!settings.exit_on_close);
        assert!(!settings.silent_start);
        settings.silent_start = true;
        settings.exit_on_close = true;
        for theme in [Theme::Dark, Theme::Light, Theme::System] {
            settings.theme = theme;
            settings.save(dir).unwrap();
            let loaded = Settings::load(dir);
            assert!(loaded.theme == theme);
            assert!(loaded.exit_on_close);
            assert!(loaded.silent_start);
            loaded.apply(&ctx);
            if theme != Theme::System {
                assert_eq!(ctx.style().visuals.dark_mode, theme == Theme::Dark)
            }
        }
        fs::write(dir.join("settings.json"), "{").unwrap();
        assert!(Settings::load(dir).theme == Theme::System);
        assert!(!dir.join("profile.json").exists());
    }
}
