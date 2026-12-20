use crate::subscriptions::{Change, Feed};
use eframe::egui;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Default)]
pub struct Editor {
    editing: Option<usize>,
    deleting: Option<usize>,
    name: String,
    url: String,
}
impl Editor {
    pub fn show(&mut self, ui: &mut egui::Ui, feeds: &[Feed], running: bool) -> Option<Change> {
        let mut op = None;
        let editing = self.editing.is_some();
        let form = ui.group(|ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.strong(if editing {
                    "编辑订阅"
                } else {
                    "添加订阅"
                });
                ui.add(
                    egui::TextEdit::singleline(&mut self.name).hint_text("名称（默认使用域名）"),
                );
                if editing && ui.button("取消编辑").clicked() {
                    *self = Self::default();
                }
            });
            ui.add(
                egui::TextEdit::singleline(&mut self.url)
                    .password(true)
                    .hint_text("Clash / Mihomo 订阅地址 https://…")
                    .desired_width(f32::INFINITY),
            );
            ui.horizontal_wrapped(|ui| {
                if ui
                    .add_enabled(
                        !self.url.trim().is_empty(),
                        egui::Button::new(if editing {
                            "保存修改"
                        } else {
                            "下载并添加"
                        }),
                    )
                    .clicked()
                {
                    op = Some(Change::Edit(
                        self.editing,
                        self.name.trim().into(),
                        self.url.trim().into(),
                    ));
                }
                ui.weak("仅导入可信来源。地址和节点凭据以明文保存在本机。");
            });
        });
        if feeds.is_empty() {
            ui.label("第一份订阅将自动设为主订阅。");
            return op;
        }
        ui.add_space(10.);
        let count = feeds.iter().filter(|f| f.enabled).count();
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("已启用 {count} / {}", feeds.len()));
            if ui
                .add_enabled(
                    !editing && feeds.iter().any(|f| !f.url.is_empty()),
                    egui::Button::new("全部更新"),
                )
                .clicked()
            {
                op = Some(Change::Refresh(None));
            }
        });
        ui.label("主订阅提供规则和策略组。其他订阅只合并节点，使用 RP 策略组可选取合并后的节点。");
        ui.weak("「设为主订阅」保留原有节点池；「仅用此订阅」关闭其他来源。运行中自动热重载。");
        ui.add_enabled_ui(!editing, |ui| {
            for (i, f) in feeds.iter().enumerate() {
                ui.add_space(6.);
                ui.group(|ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&f.name);
                        ui.label(if i == 0 {
                            "主订阅"
                        } else if f.enabled {
                            "已合并"
                        } else {
                            "未启用"
                        });
                        ui.weak(format!("{} 个静态节点 · {} 个提供器", f.nodes, f.providers));
                        if f.updated > 0 {
                            let mins = SystemTime::now()
                                .duration_since(UNIX_EPOCH)
                                .unwrap_or_default()
                                .as_secs()
                                .saturating_sub(f.updated)
                                / 60;
                            ui.weak(match mins {
                                0 => "刚刚更新".into(),
                                1..60 => format!("{mins} 分钟前更新"),
                                60..1440 => format!("{} 小时前更新", mins / 60),
                                _ => format!("{} 天前更新", mins / 1440),
                            });
                        }
                    });
                    ui.horizontal_wrapped(|ui| {
                        if i != 0 {
                            if ui
                                .button(if f.enabled {
                                    "移出节点池"
                                } else {
                                    "合并节点"
                                })
                                .clicked()
                            {
                                op = Some(Change::Toggle(i));
                            }
                            if ui.button("设为主订阅").clicked() {
                                op = Some(Change::Primary(i, false));
                            }
                        }
                        if (i != 0 || count > 1) && ui.button("仅用此订阅").clicked() {
                            op = Some(Change::Primary(i, true));
                        }
                        if !f.url.is_empty() && ui.button("更新").clicked() {
                            op = Some(Change::Refresh(Some(i)));
                        }
                        if ui.button("编辑").clicked() {
                            self.editing = Some(i);
                            self.deleting = None;
                            self.name = f.name.clone();
                            self.url = f.url.clone();
                            form.response.scroll_to_me(Some(egui::Align::Min));
                        }
                        if self.deleting == Some(i) {
                            if ui.button("确认删除").clicked() {
                                op = Some(Change::Remove(i));
                            }
                            if ui.button("取消").clicked() {
                                self.deleting = None;
                            }
                        } else if ui
                            .add_enabled(
                                i != 0 || (feeds.len() == 1 && !running),
                                egui::Button::new("删除"),
                            )
                            .on_disabled_hover_text("请先切换主订阅；删除最后一份前请停止内核")
                            .clicked()
                        {
                            self.deleting = Some(i);
                        }
                    });
                });
            }
        });
        op
    }
}
