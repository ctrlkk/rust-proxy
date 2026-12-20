use super::{Page, design::*};
use crate::engine::{
    State,
    monitor::{self, Bytes, Display},
};
use eframe::egui::*;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(super) struct Panel {
    query: String,
    log_query: String,
    level: usize,
    paused: Option<Arc<String>>,
    order: usize,
    traffic_feed: Option<String>,
}
fn size(n: u64) -> String {
    let mut value = n as f64;
    for unit in ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"] {
        if value < 1024. {
            return if unit == "B" {
                format!("{n} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.;
    }
    unreachable!()
}
pub(super) fn rates([down, up]: Bytes) -> String {
    format!("↓ {}/s    ↑ {}/s", size(down), size(up))
}
fn totals([down, up]: Bytes) -> String {
    format!("↓ {}    ↑ {}", size(down), size(up))
}
fn sum(a: Bytes, b: &Bytes) -> Bytes {
    [a[0].saturating_add(b[0]), a[1].saturating_add(b[1])]
}
impl Panel {
    pub fn show(&mut self, ui: &mut Ui, page: Page, s: &State) {
        let v = {
            let mut v = s.monitor.lock().unwrap();
            if matches!(page, Page::Connections | Page::Logs) {
                v.details_until = Some(Instant::now() + Duration::from_secs(2));
            }
            v.clone()
        };
        if !v.sample_error.is_empty() && page != Page::Logs {
            ui.colored_label(ui.visuals().error_fg_color, &v.sample_error);
        }
        match page {
            Page::Connections => self.connections(ui, &v, s.running),
            Page::Logs => self.logs(ui, &v),
            Page::Traffic => {
                let feeds: Vec<_> = s
                    .profile
                    .subscriptions
                    .iter()
                    .map(|f| (f.traffic_id(), &f.name))
                    .collect();
                if self
                    .traffic_feed
                    .as_ref()
                    .is_none_or(|id| !id.is_empty() && !feeds.iter().any(|(key, _)| key == id))
                {
                    self.traffic_feed = feeds.first().map(|(key, _)| key.clone());
                }
                let selected = self.traffic_feed.get_or_insert_default();
                let global = "全部流量（含直连）";
                ComboBox::from_label("统计范围")
                    .selected_text(
                        feeds
                            .iter()
                            .find(|(id, _)| id == selected)
                            .map_or(global, |(_, name)| name.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        for (id, name) in feeds {
                            ui.selectable_value(selected, id, name.as_str());
                        }
                        ui.selectable_value(selected, String::new(), global);
                    });
                if !v.disk_error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &v.disk_error);
                }
                if selected.is_empty() {
                    traffic(ui, &v.global, s.running);
                } else {
                    if v.usage_error {
                        ui.colored_label(
                            ui.visuals().error_fg_color,
                            "服务未返回连接用量，请更新并重启服务。",
                        );
                    }
                    ui.weak("本机按活动连接估算，排除直连。短连接和断开前的流量可能漏计，未计入节点倍率及协议开销。");
                    traffic(
                        ui,
                        v.feeds.get(selected).unwrap_or(&monitor::Usage::default()),
                        s.running,
                    );
                }
            }
            _ => {}
        }
    }
    fn connections(&mut self, ui: &mut Ui, v: &Display, running: bool) {
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("{} 条活动连接", v.count));
            ui.add(
                super::design::input(&mut self.query)
                    .hint_text("域名、IP、进程、出口")
                    .desired_width(176.),
            );
            for (i, label) in ["默认", "下载量", "上传量"].iter().enumerate() {
                ui.selectable_value(&mut self.order, i, *label);
            }
        });
        if !running {
            ui.weak("内核已停止，启动后显示实时连接。");
            return;
        }
        let query = self.query.trim().to_lowercase();
        let mut items: Vec<_> = v
            .rows
            .as_array()
            .into_iter()
            .flatten()
            .filter(|r| query.is_empty() || r.to_string().to_lowercase().contains(&query))
            .collect();
        if self.order != 0 {
            let key = if self.order == 1 {
                "download"
            } else {
                "upload"
            };
            items.sort_by_key(|r| std::cmp::Reverse(r[key].as_u64().unwrap_or_default()));
        }
        if v.count > 500 {
            ui.weak("仅展示前 500 条连接");
        }
        if items.is_empty() {
            ui.weak(if v.count == 0 {
                "暂无活动连接"
            } else {
                "暂无匹配结果"
            });
            return;
        }
        ScrollArea::vertical()
            .auto_shrink([false, false])
            .show_rows(ui, 52., items.len(), |ui, range| {
                for i in range {
                    let r = items[i];
                    let get = |k: &str| r[k].as_str().unwrap_or_default();
                    let host = if get("host").is_empty() {
                        get("ip")
                    } else {
                        get("host")
                    };
                    let chain = r["chains"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|n| n.as_str())
                        .collect::<Vec<_>>()
                        .join(" → ");
                    let via = [get("process"), get("network"), get("rule"), &chain]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join("  ·  ");
                    let bytes = [
                        r["download"].as_u64().unwrap_or_default(),
                        r["upload"].as_u64().unwrap_or_default(),
                    ];
                    let (rect, resp) =
                        ui.allocate_exact_size(vec2(ui.available_width(), 52.), Sense::hover());
                    let p = ui.painter();
                    p.rect_filled(rect, 5, ui.visuals().window_fill);
                    let right = p.text(
                        rect.right_top() + vec2(-9., 6.),
                        Align2::RIGHT_TOP,
                        totals(bytes),
                        FontId::proportional(13.),
                        accent(ui.visuals().dark_mode),
                    );
                    let dest = format!("{}:{}", host, get("port"));
                    p.with_clip_rect(Rect::from_min_max(
                        rect.min,
                        pos2(right.left() - 6., rect.bottom()),
                    ))
                    .text(
                        rect.min + vec2(9., 5.),
                        Align2::LEFT_TOP,
                        &dest,
                        FontId::proportional(15.),
                        ui.visuals().strong_text_color(),
                    );
                    p.with_clip_rect(rect.shrink(3.)).text(
                        rect.min + vec2(9., 28.),
                        Align2::LEFT_TOP,
                        &via,
                        FontId::proportional(13.),
                        ui.visuals().weak_text_color(),
                    );
                    resp.on_hover_text(format!(
                        "{dest}\n{via}\n来源：{}   目标 IP：{}\n命中：{} {}\n开始：{}",
                        get("source"),
                        get("ip"),
                        get("rule"),
                        get("payload"),
                        get("start")
                    ));
                }
            });
    }
    fn logs(&mut self, ui: &mut Ui, v: &Display) {
        ui.horizontal_wrapped(|ui| {
            ui.add(
                super::design::input(&mut self.log_query)
                    .hint_text("筛选内核日志")
                    .desired_width(150.),
            );
            for (i, name) in ["全部", "信息", "警告", "错误"].iter().enumerate() {
                ui.selectable_value(&mut self.level, i, *name);
            }
            if ui
                .button(if self.paused.is_some() {
                    "继续"
                } else {
                    "暂停"
                })
                .clicked()
            {
                self.paused = if self.paused.is_some() {
                    None
                } else {
                    Some(v.logs.clone())
                };
            }
        });
        let text = self.paused.as_ref().unwrap_or(&v.logs);
        let query = self.log_query.to_lowercase();
        let rows: Vec<_> = text
            .lines()
            .filter_map(|line| {
                let lower = line.to_lowercase();
                let level = if lower.contains("level=error") || lower.contains("level=fatal") {
                    3
                } else if lower.contains("level=warn") {
                    2
                } else {
                    1
                };
                ((self.level == 0 || self.level == level) && lower.contains(&query))
                    .then_some((level, line))
            })
            .collect();
        ui.horizontal(|ui| {
            ui.weak(format!(
                "最近 64 KiB · {} 行 · 可能含访问地址，请谨慎分享",
                rows.len()
            ));
            if ui.small_button("复制筛选结果").clicked() {
                ui.ctx()
                    .copy_text(rows.iter().map(|x| x.1).collect::<Vec<_>>().join("\n"));
            }
        });
        if rows.is_empty() {
            ui.weak("暂无匹配日志");
            return;
        }
        let row_height = ui.fonts(|f| f.row_height(&FontId::monospace(13.)));
        ScrollArea::both()
            .auto_shrink([false, false])
            .stick_to_bottom(true)
            .show_rows(ui, row_height, rows.len(), |ui, range| {
                for &(level, line) in &rows[range] {
                    let color = match level {
                        3 => ui.visuals().error_fg_color,
                        2 => ui.visuals().warn_fg_color,
                        _ => ui.visuals().text_color(),
                    };
                    ui.add(
                        Label::new(RichText::new(line).monospace().size(13.).color(color))
                            .extend()
                            .selectable(true),
                    );
                }
            });
    }
}
fn traffic(ui: &mut Ui, v: &monitor::Usage, running: bool) {
    let day = monitor::today();
    let today = v.days.get(&day).copied().unwrap_or_default();
    let month = v
        .days
        .iter()
        .filter(|(date, _)| date.starts_with(&day[..7]))
        .map(|(_, b)| b)
        .fold([0; 2], sum);
    let all = v.days.values().fold([0; 2], sum);
    let down = accent(ui.visuals().dark_mode);
    let up = pair(ui.visuals().dark_mode, 0x486ace, 0x91adff);
    ScrollArea::vertical().show(ui, |ui| {
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(down, format!("↓ 下载 {}/s", size(v.speed[0])));
                ui.colored_label(up, format!("↑ 上传 {}/s", size(v.speed[1])));
                ui.weak("最近 60 个采样点");
            });
            let (r, _) = ui.allocate_exact_size(vec2(ui.available_width(), 100.), Sense::hover());
            let peak = v
                .history
                .iter()
                .flatten()
                .copied()
                .max()
                .unwrap_or(0)
                .max(1) as f32;
            for i in 0..=4 {
                ui.painter().hline(
                    r.x_range(),
                    r.top() + r.height() * i as f32 / 4.,
                    ui.visuals().widgets.noninteractive.bg_stroke,
                );
            }
            for (i, color) in [down, up].into_iter().enumerate() {
                let points: Vec<_> = v
                    .history
                    .iter()
                    .rev()
                    .enumerate()
                    .map(|(n, b)| {
                        pos2(
                            r.right() - n as f32 * r.width() / 59.,
                            r.bottom() - b[i] as f32 / peak * r.height(),
                        )
                    })
                    .collect();
                if points.len() > 1 {
                    ui.painter()
                        .add(Shape::line(points, Stroke::new(2., color)));
                }
            }
        });
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            for (name, bytes) in [
                (
                    if running {
                        "本次运行"
                    } else {
                        "上次运行"
                    },
                    v.session,
                ),
                ("今日", today),
                ("本月", month),
                ("累计", all),
            ] {
                ui.columns(4, |cols| {
                    cols[0].strong(name);
                    cols[1].colored_label(down, format!("↓ {}", size(bytes[0])));
                    cols[2].colored_label(up, format!("↑ {}", size(bytes[1])));
                    cols[3].strong(format!("合计 {}", size(bytes[0].saturating_add(bytes[1]))));
                });
            }
        });
        ui.strong("每日用量（本机日期）");
        for (day, &bytes) in v.days.iter().rev() {
            ui.horizontal(|ui| {
                ui.label(day);
                ui.label(totals(bytes));
                ui.strong(format!("合计 {}", size(bytes[0].saturating_add(bytes[1]))));
            });
        }
    });
}
