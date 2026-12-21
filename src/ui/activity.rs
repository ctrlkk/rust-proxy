use super::{Page, design::*};
use crate::engine::{
    Action, State,
    monitor::{self, Bytes, Display, Outbound, Ranking, Scope},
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
    scope: Scope,
    traffic_tab: usize,
    app_period: usize,
    selected_app: Option<String>,
    confirm_clear: bool,
    confirm_retention: Option<u32>,
    rank_cache: monitor::RankCache,
}
pub(super) fn size(n: u64) -> String {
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
    pub fn show(&mut self, ui: &mut Ui, page: Page, s: &State) -> Option<Action> {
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
                if !v.disk_error.is_empty() {
                    ui.colored_label(ui.visuals().error_fg_color, &v.disk_error);
                }
                let feeds: Vec<_> = s
                    .profile
                    .subscriptions
                    .iter()
                    .map(|f| (f.traffic_id(), &f.name))
                    .collect();
                let selected = &mut self.scope.feed;
                if !feeds.iter().any(|(key, _)| key == selected) {
                    selected.clear();
                }
                let global = "全部流量";
                card(ui).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal_wrapped(|ui| {
                        ui.strong("订阅");
                        ComboBox::from_id_salt("traffic_feed")
                            .width(165.)
                            .selected_text(
                                feeds
                                    .iter()
                                    .find(|(id, _)| id == selected)
                                    .map_or(global, |(_, name)| name.as_str()),
                            )
                            .show_ui(ui, |ui| {
                                ui.selectable_value(selected, String::new(), global);
                                for (id, name) in feeds {
                                    ui.selectable_value(selected, id, name.as_str());
                                }
                            });
                        ui.separator();
                        ui.strong("出站");
                        for (choice, label) in [
                            (Outbound::All, "全部"),
                            (Outbound::Direct, "直连"),
                            (Outbound::Proxy, "代理"),
                        ] {
                            ui.selectable_value(&mut self.scope.outbound, choice, label);
                        }
                    });
                    if !selected.is_empty() {
                        ui.weak("直连归入连接建立时的主订阅，代理按实际出口节点归属。");
                    }
                });
                ui.horizontal_wrapped(|ui| {
                    for (i, tab) in ["流量概览", "软件排行", "全部域名"].into_iter().enumerate()
                    {
                        if ui.selectable_value(&mut self.traffic_tab, i, tab).clicked() {
                            self.selected_app = None;
                            self.confirm_clear = false;
                            self.confirm_retention = None;
                        }
                    }
                });
                if v.usage_error {
                    ui.colored_label(
                        ui.visuals().error_fg_color,
                        "服务未返回连接用量，请更新并重启服务。",
                    );
                }
                if self.traffic_tab != 0 {
                    return self.app_traffic(ui, &v);
                }
                if self.scope != Scope::default() {
                    ui.weak(
                        "按活动连接估算，短连接和断开前的流量可能漏计。旧记录仅保留可识别的分类。",
                    );
                }
                traffic(ui, &v.summary(&self.scope), s.running);
            }
            _ => {}
        }
        None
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
impl Panel {
    fn app_traffic(&mut self, ui: &mut Ui, v: &Display) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            for (i, label) in ["今日", "本月", "累计"].into_iter().enumerate() {
                ui.selectable_value(&mut self.app_period, i, label);
            }
            ui.separator();
            let mut enabled = v.record_domains;
            if ui
                .checkbox(&mut enabled, "记录域名用量")
                .on_hover_text("在本机按软件保存主域名与每日用量，关闭后保留历史。")
                .changed()
            {
                action = Some(Action::RecordDomains(enabled));
            }
            let label = |n| {
                if n == 0 {
                    "永久".to_owned()
                } else {
                    format!("{n} 天")
                }
            };
            ComboBox::from_id_salt("domain_retention")
                .width(95.)
                .selected_text(format!("保留 {}", label(v.retention)))
                .show_ui(ui, |ui| {
                    for days in [0, 30, 90, 365] {
                        if ui
                            .selectable_label(days == v.retention, label(days))
                            .clicked()
                            && days != v.retention
                        {
                            self.confirm_clear = false;
                            self.confirm_retention = None;
                            if days == 0 {
                                action = Some(Action::DomainRetention(0));
                            } else {
                                self.confirm_retention = Some(days);
                            }
                        }
                    }
                });
            if v.has_domains() && ui.small_button("清除域名历史").clicked() {
                self.confirm_retention = None;
                self.confirm_clear = true;
            }
        });
        if let Some(days) = self.confirm_retention {
            ui.horizontal_wrapped(|ui| {
                ui.label(format!("只保留所有软件最近 {days} 天的域名用量？过期记录和旧 JSON 备份中的域名将被删除。"));
                if ui.button("确认设置").clicked() {
                    action=Some(Action::DomainRetention(days));
                    self.confirm_retention=None;
                }
                if ui.button("取消").clicked(){self.confirm_retention=None;}
            });
        }
        if self.confirm_clear {
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    "清除所有软件的域名历史（含旧 JSON 备份中的域名）？软件总量和记录开关将保留。",
                );
                if ui.button("确认清除").clicked() {
                    action = Some(Action::ClearDomains);
                    self.confirm_clear = false;
                }
                if ui.button("取消").clicked() {
                    self.confirm_clear = false;
                }
            });
        }
        if v.legacy_service {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "服务未返回软件用量，请更新并重启服务。",
            );
        }
        if v.missing_hosts && v.record_domains {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "服务未返回域名，请更新并重启服务。",
            );
        }
        if self.selected_app.is_some() && ui.small_button("← 返回软件排行").clicked() {
            self.selected_app = None;
        }
        let details = self.traffic_tab == 2 || self.selected_app.is_some();
        let kind = if details {
            if let Some(app) = &self.selected_app {
                ui.strong(format!("{app} · 域名流量"));
            } else {
                ui.strong("全部软件 · 相同主域名合并统计");
            }
            ui.weak("仅含开启记录期间的用量。子域名已合并，视频等资源可能计入 CDN 域名。");
            Ranking::Domains(self.selected_app.as_deref())
        } else {
            ui.weak("点击进程名查看域名详情。按活动连接估算，短连接和断开前的流量可能漏计。");
            Ranking::Apps
        };
        let day = monitor::today();
        let prefix = match self.app_period {
            0 => day.as_str(),
            1 => &day[..7],
            _ => "",
        };
        let ranking = match self.rank_cache.get(v, &self.scope, prefix, kind) {
            Ok(Some(data)) => data,
            Ok(None) => {
                ui.weak("正在读取流量统计…");
                ui.ctx().request_repaint_after(Duration::from_millis(40));
                return action;
            }
            Err(e) => {
                ui.colored_label(ui.visuals().error_fg_color, e.to_string());
                return action;
            }
        };
        let rows = &ranking.rows;
        if rows.is_empty() {
            ui.weak(match (details, v.record_domains) {
                (true, false) => "该时段暂无域名记录。勾选「记录域名用量」后开始统计所有软件。",
                (true, true) => "该时段暂无域名记录",
                _ => "该时段暂无软件流量记录",
            });
            return action;
        }
        let bytes = ranking.total;
        let recorded = bytes[0] as u128 + bytes[1] as u128;
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!(
                "{} 个{}",
                rows.len(),
                if details { "域名" } else { "进程" }
            ));
            ui.label(totals(bytes));
            ui.strong(format!("合计 {}", size(bytes[0].saturating_add(bytes[1]))));
        });
        let first = if details { "主域名" } else { "进程名" };
        ui.columns(4, |cols| {
            for (col, label) in cols.iter_mut().zip([
                first,
                "下载",
                "上传",
                if details {
                    "合计 ↓ / 占比"
                } else {
                    "合计 ↓"
                },
            ]) {
                col.strong(label);
            }
        });
        ui.separator();
        let height = ui
            .text_style_height(&TextStyle::Body)
            .max(ui.spacing().interact_size.y);
        ScrollArea::vertical()
            .id_salt((
                "app_traffic",
                self.traffic_tab,
                &self.selected_app,
                self.app_period,
                &self.scope,
            ))
            .show_rows(ui, height, rows.len(), |ui, range| {
                ui.style_mut().wrap_mode = Some(TextWrapMode::Truncate);
                for &(ref name, bytes, total) in &rows[range] {
                    ui.columns(4, |cols| {
                        cols[0].set_min_height(height);
                        if details {
                            cols[0].add(Label::new(name).truncate()).on_hover_text(name);
                        } else {
                            let color = cols[0].visuals().hyperlink_color;
                            if cols[0]
                                .add(
                                    Label::new(RichText::new(name).color(color))
                                        .truncate()
                                        .sense(Sense::click()),
                                )
                                .on_hover_cursor(CursorIcon::PointingHand)
                                .on_hover_text(format!("{name} · 查看域名详情"))
                                .clicked()
                            {
                                self.selected_app = Some(name.to_owned());
                            }
                        }
                        cols[1].label(size(bytes[0]));
                        cols[2].label(size(bytes[1]));
                        if details {
                            cols[3].strong(format!(
                                "{} · {:.1}%",
                                size(total),
                                total as f64 * 100. / recorded as f64
                            ));
                        } else {
                            cols[3].strong(size(total));
                        }
                    });
                }
            });
        action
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
