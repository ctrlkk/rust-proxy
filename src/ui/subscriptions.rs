use super::{
    activity::size,
    design::{accent, badge, card, primary},
};
use crate::subscriptions::{Change, Feed, Plan};
use chrono::{DateTime, Local, NaiveDate};
use eframe::egui;
use std::time::{SystemTime, UNIX_EPOCH};

fn expiry(plan: &Plan, now: DateTime<Local>) -> Option<(String, bool)> {
    if let Some(end) = plan.expire.and_then(|t| DateTime::from_timestamp(t, 0)) {
        let end = end.with_timezone(&Local);
        let left = end.timestamp() - now.timestamp();
        let status = match left {
            ..=0 => "已到期".to_owned(),
            1..=86399 => "不足 1 天".to_owned(),
            _ => format!("剩余 {} 天", left / 86400),
        };
        return Some((
            format!("到期 {} · {status}", end.format("%Y-%m-%d %H:%M")),
            left <= 7 * 86400,
        ));
    }
    let label = plan.expiry_label.as_ref()?;
    if let Ok(date) = NaiveDate::parse_from_str(label, "%Y-%m-%d") {
        let days = (date - now.date_naive()).num_days();
        let status = match days {
            ..=-1 => "已到期".into(),
            0 => "今日到期".into(),
            _ => format!("剩余 {days} 天"),
        };
        Some((format!("到期 {date} · {status}"), days <= 7))
    } else {
        Some((label.clone(), false))
    }
}

#[test]
fn expiry_status() {
    let now = Local::now();
    let mut plan = Plan {
        expire: Some(now.timestamp() + 3600),
        ..Default::default()
    };
    assert!(expiry(&plan, now).unwrap().0.contains("不足 1 天"));
    plan.expire = Some(now.timestamp() - 1);
    assert!(expiry(&plan, now).unwrap().0.contains("已到期"));
    plan.expire = None;
    plan.expiry_label = Some(now.date_naive().to_string());
    assert!(expiry(&plan, now).unwrap().0.contains("今日到期"));
}

fn plan_info(ui: &mut egui::Ui, feed: &Feed) {
    let empty = Plan::default();
    let plan = feed.plan.as_ref().unwrap_or(&empty);
    let normal = accent(ui.visuals().dark_mode);
    let warn = ui.visuals().warn_fg_color;
    let ratio = plan
        .used()
        .zip(plan.total.filter(|&n| n > 0))
        .map(|(used, total)| used as f64 / total as f64);
    let color = if ratio.is_some_and(|p| p >= 0.9) {
        warn
    } else {
        normal
    };
    ui.horizontal_wrapped(|ui| {
        if let Some(remaining) = plan.remaining() {
            ui.colored_label(
                color,
                egui::RichText::new(format!("剩余 {}", size(remaining))).strong(),
            );
        } else if let Some(left) = &plan.remaining_label {
            ui.colored_label(normal, format!("剩余 {left}"))
                .on_hover_text("来自订阅节点名称");
        } else {
            ui.weak("剩余 —");
        }
        let amount = |n: Option<u64>| n.map(size).unwrap_or_else(|| "—".into());
        if plan.used().is_none() && plan.total.is_none() {
            ui.weak("已用 — / 总量 —");
        } else {
            ui.label(format!(
                "已用 {} / 总量 {}",
                amount(plan.used()),
                amount(plan.total)
            ));
        }
        if let Some(p) = ratio {
            ui.label(format!("{:.1}%", p * 100.));
        }
        if let Some((text, soon)) = expiry(plan, Local::now()) {
            ui.colored_label(
                if soon {
                    warn
                } else {
                    ui.visuals().text_color()
                },
                text,
            );
        } else {
            ui.weak("到期 —");
        }
    });
    if let Some(p) = ratio {
        ui.add(
            egui::ProgressBar::new(p.min(1.) as f32)
                .desired_height(5.)
                .fill(color),
        );
    }
    if plan.upload.is_some() || plan.download.is_some() || plan.interval_hours.is_some() {
        ui.horizontal_wrapped(|ui| {
            if let Some(n) = plan.download {
                ui.weak(format!("↓ 下载 {}", size(n)));
            }
            if let Some(n) = plan.upload {
                ui.weak(format!("↑ 上传 {}", size(n)));
            }
            if let Some(h) = plan.interval_hours {
                ui.weak(format!("建议每 {h} 小时更新"));
            }
        });
    }
}

#[derive(Default)]
pub struct Editor {
    adding: bool,
    editing: Option<usize>,
    deleting: Option<usize>,
    name: String,
    url: String,
}
impl Editor {
    pub(super) fn dirty(&self, feeds: &[Feed]) -> bool {
        if let Some(feed) = self.editing.and_then(|i| feeds.get(i)) {
            return self.name != feed.name || self.url != feed.url;
        }
        !self.name.is_empty() || !self.url.is_empty()
    }
    pub fn show(&mut self, ui: &mut egui::Ui, feeds: &[Feed], running: bool) -> Option<Change> {
        let mut op = None;
        let editing = self.editing.is_some();
        let top = ui.cursor().min;
        let form = feeds.is_empty() || editing || self.adding;
        if form {
            card(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal_wrapped(|ui| {
                    ui.strong(if editing {
                        "编辑订阅"
                    } else {
                        "添加订阅"
                    });
                    if feeds.is_empty() {
                        badge(ui, "首份订阅自动设为主订阅", true);
                    }
                    if !feeds.is_empty() && ui.button("取消").clicked() {
                        *self = Self::default();
                    }
                });
                ui.add_space(2.);
                ui.label("订阅地址");
                let address = ui.add(
                    super::design::input(&mut self.url)
                        .hint_text("Clash / Mihomo 订阅链接 https://…")
                        .desired_width(f32::INFINITY),
                );
                ui.label("订阅名称");
                let name = ui.add(
                    super::design::input(&mut self.name)
                        .desired_width(f32::INFINITY)
                        .hint_text("可选，留空使用域名"),
                );
                let submit = (name.lost_focus() || address.lost_focus())
                    && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let valid = !self.url.trim().is_empty();
                ui.add_space(3.);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(
                            valid,
                            primary(if editing {
                                "保存修改"
                            } else {
                                "下载并添加"
                            }),
                        )
                        .clicked()
                        || (valid && submit)
                    {
                        op = Some(Change::Edit(
                            self.editing,
                            self.name.trim().into(),
                            self.url.trim().into(),
                        ));
                    }
                    ui.weak("地址明文显示，截图时请注意遮挡。地址和节点凭据以明文保存在本机。");
                });
            });
        }
        if feeds.is_empty() {
            return op;
        }
        let count = feeds.iter().filter(|f| f.enabled).count();
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("已启用 {count} / {}", feeds.len()));
            if !form && ui.add(primary("添加订阅")).clicked() {
                self.adding = true;
                self.deleting = None;
            }
            if ui
                .add_enabled(
                    !form && feeds.iter().any(|f| !f.url.is_empty()),
                    egui::Button::new("全部更新"),
                )
                .clicked()
            {
                op = Some(Change::Refresh(None));
            }
        });
        ui.collapsing("切换和合并有什么区别？", |ui| {
            ui.label(
                "主订阅提供规则和策略组。其他订阅只合并节点，使用 RP 策略组可选取合并后的节点。",
            );
            ui.weak("「设为主订阅」保留原有节点池；「仅用此订阅」关闭其他来源。运行中自动热重载。");
        });
        ui.add_enabled_ui(!form, |ui| {
            for (i, f) in feeds.iter().enumerate() {
                card(ui).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong(&f.name);
                        badge(
                            ui,
                            if i == 0 {
                                "主订阅"
                            } else if f.enabled {
                                "已合并"
                            } else {
                                "未启用"
                            },
                            f.enabled,
                        );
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
                    plan_info(ui, f);
                    ui.add_space(3.);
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
                            ui.scroll_to_rect(
                                egui::Rect::from_min_size(top, egui::Vec2::ZERO),
                                Some(egui::Align::Min),
                            );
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
