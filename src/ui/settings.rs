//! Desktop preferences and service controls.
use crate::{
    platform, profile,
    service::{Maintenance, Status},
};
use eframe::egui::{self, Color32, ThemePreference};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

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
    theme: Theme,
    #[serde(skip)]
    feedback: Option<Result<String, String>>,
}

pub fn accent(dark: bool) -> Color32 {
    if dark {
        Color32::from_rgb(106, 222, 198)
    } else {
        Color32::from_rgb(12, 104, 92)
    }
}

pub fn style(s: &mut egui::Style) {
    s.spacing.item_spacing = egui::vec2(10., 10.);
    s.spacing.button_padding = egui::vec2(13., 7.);
    let v = &mut s.visuals;
    v.selection.bg_fill = if v.dark_mode {
        Color32::from_rgb(24, 84, 78)
    } else {
        Color32::from_rgb(181, 229, 217)
    };
    v.selection.stroke.color = accent(v.dark_mode);
    v.hyperlink_color = accent(v.dark_mode);
    v.error_fg_color = if v.dark_mode {
        Color32::from_rgb(255, 153, 153)
    } else {
        Color32::from_rgb(167, 37, 45)
    };
    s.text_styles
        .insert(egui::TextStyle::Body, egui::FontId::proportional(16.));
    s.text_styles
        .insert(egui::TextStyle::Button, egui::FontId::proportional(16.));
}

impl Settings {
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
    pub fn show(
        &mut self,
        ui: &mut egui::Ui,
        dir: &Path,
        status: Status,
        running: bool,
        via_service: bool,
        busy: bool,
    ) -> Option<Maintenance> {
        let mut action = None;
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.strong("外观");
            let old = self.theme;
            ui.horizontal_wrapped(|ui| {
                ui.label("主题");
                ui.selectable_value(&mut self.theme, Theme::System, "跟随系统");
                ui.selectable_value(&mut self.theme, Theme::Light, "浅色");
                ui.selectable_value(&mut self.theme, Theme::Dark, "暗色");
            });
            if old != self.theme {
                self.apply(ui.ctx());
                self.feedback = Some(
                    self.save(dir)
                        .map(|_| "主题已保存".into())
                        .map_err(|e| format!("本次已切换主题，保存失败：{e}")),
                );
            }
            ui.add_space(8.);
            ui.separator();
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
            ui.separator();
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
            match &self.feedback {
                Some(Ok(msg)) => {
                    ui.colored_label(accent(ui.visuals().dark_mode), msg);
                }
                Some(Err(msg)) => {
                    ui.colored_label(ui.visuals().error_fg_color, msg);
                }
                None => (),
            }
        });
        action
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn theme_round_trip_and_fallback() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let ctx = egui::Context::default();
        ctx.all_styles_mut(style);
        let mut settings = Settings::load(dir);
        assert!(settings.theme == Theme::System);
        for theme in [Theme::Dark, Theme::Light, Theme::System] {
            settings.theme = theme;
            settings.save(dir).unwrap();
            let loaded = Settings::load(dir);
            assert!(loaded.theme == theme);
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
