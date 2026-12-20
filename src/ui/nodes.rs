use super::{Action, App, egui, strategy};
use super::{Page, design::*};

fn rank(ms: Option<u64>) -> (u8, u64) {
    match ms {
        Some(0) => (2, 0),
        None => (1, 0),
        Some(n) => (0, n),
    }
}

impl App {
    pub(super) fn nodes(&mut self, ui: &mut egui::Ui) {
        if !self.s.running {
            card(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                let empty = self.s.profile.source.is_empty();
                ui.strong(if empty {
                    "还没有可用的订阅"
                } else {
                    "内核已停止"
                });
                ui.weak("启动内核后可查看策略组、选择节点并测试延迟。");
                if ui
                    .add(primary(if empty {
                        "添加订阅"
                    } else {
                        "启动内核"
                    }))
                    .clicked()
                {
                    if empty {
                        self.page = Page::Subscriptions;
                    } else {
                        self.send(Action::Kernel(true));
                    }
                }
            });
            return;
        }
        self.node_panel(ui, false);
    }

    pub(super) fn quick_nodes(&mut self, ui: &mut egui::Ui) {
        self.node_panel(ui, true);
    }

    fn node_panel(&mut self, ui: &mut egui::Ui, quick: bool) {
        let Some(map) = self.s.nodes.as_object() else {
            ui.weak("等待内核返回策略组…");
            return;
        };
        let mut groups: Vec<_> = map
            .iter()
            .filter(|(_, v)| v["all"].is_array())
            .map(|(n, _)| n.clone())
            .collect();
        groups.sort_by_key(|n| {
            (
                if self.s.profile.mode == 1 && n == "GLOBAL" {
                    0
                } else if strategy::GROUPS.contains(&n.as_str()) {
                    3
                } else if n == "GLOBAL" {
                    2
                } else if map[n]["type"] == "Selector" {
                    1
                } else {
                    4
                },
                n.clone(),
            )
        });
        if !groups.contains(&self.group) {
            self.group = groups.first().cloned().unwrap_or_default()
        }
        if groups.is_empty() {
            ui.weak("暂无可用的策略组");
            return;
        }
        if quick {
            self.quick_picker(ui, groups);
            return;
        }
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.strong("策略组");
                egui::ComboBox::from_id_salt("groups")
                    .selected_text(&self.group)
                    .truncate()
                    .width((ui.available_width() * 0.42).min(300.))
                    .show_ui(ui, |ui| {
                        for g in groups {
                            if ui.selectable_value(&mut self.group, g.clone(), g).changed() {
                                self.filter.clear();
                            }
                        }
                    });
                ui.add(
                    super::design::input(&mut self.filter)
                        .hint_text("搜索节点")
                        .desired_width(155.),
                );
                if !self.filter.is_empty() && ui.button("清空").clicked() {
                    self.filter.clear();
                }
            });
        });
        let group = &self.s.nodes[&self.group];
        let selectable = self.can_select();
        let current = group["now"].as_str().unwrap_or("").to_owned();
        let query = self.filter.trim().to_lowercase();
        let mut names: Vec<String> = group["all"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str())
            .filter(|n| query.is_empty() || n.to_lowercase().contains(&query))
            .map(String::from)
            .collect();
        let choices: Vec<_> = strategy::GROUPS
            .into_iter()
            .filter(|n| {
                group["all"]
                    .as_array()
                    .is_some_and(|items| items.iter().any(|v| v == *n))
            })
            .collect();
        if selectable && !choices.is_empty() {
            ui.horizontal_wrapped(|ui| {
                for name in choices {
                    if ui
                        .selectable_label(current == name, name.trim_start_matches("RP · "))
                        .clicked()
                    {
                        self.send(Action::Select(self.group.clone(), name.into()));
                    }
                }
            });
        }
        let summary = self.group_summary();
        ui.add(egui::Label::new(&summary).truncate())
            .on_hover_text(&summary);
        if current == strategy::SMART || self.group == strategy::SMART {
            ui.horizontal_wrapped(|ui| {
                if ui.button("立即优选").clicked() {
                    self.send(Action::Evaluate);
                }
                ui.add(egui::Label::new(egui::RichText::new(&self.strategy_msg).weak()).truncate())
                    .on_hover_text(&self.strategy_msg);
            });
        }
        if current == strategy::MANUAL && ui.button("选择手动节点").clicked() {
            self.group = strategy::MANUAL.into();
            self.filter.clear();
        }
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(
                    !names.is_empty(),
                    primary(&format!("测试列表 ({})", names.len())),
                )
                .clicked()
            {
                self.send(Action::Test(names.clone()))
            }
            if ui.button("刷新策略组").clicked() {
                self.send(Action::Refresh)
            }
            ui.checkbox(&mut self.by_delay, "低延迟优先")
                .on_hover_text("仅调整显示顺序，未测试和失败的节点排在末尾");
        });
        if names.is_empty() {
            ui.weak(if query.is_empty() {
                "该组暂无节点"
            } else {
                "没有匹配的节点，请更换关键词。"
            });
            return;
        }
        if self.by_delay {
            names.sort_by_cached_key(|n| rank(self.latency(n)));
        }
        let columns = (ui.available_width() / 280.).floor().clamp(1., 3.) as usize;
        let d = ui.visuals().dark_mode;
        egui::ScrollArea::vertical()
            .id_salt((&self.group, &query, self.by_delay))
            .show_rows(ui, 44., names.len().div_ceil(columns), |ui, range| {
                for i in range {
                    ui.columns(columns, |cols| {
                        for (ui, n) in cols.iter_mut().zip(&names[i * columns..]) {
                            let selected = n == &current;
                            let delay = self.latency(n);
                            let (text, color) = match delay {
                                None => ("未测试".into(), ui.visuals().weak_text_color()),
                                Some(0) => ("测试失败".into(), ui.visuals().error_fg_color),
                                Some(ms) => (
                                    format!("{ms} ms"),
                                    if ms > 250 {
                                        ui.visuals().warn_fg_color
                                    } else {
                                        pair(d, 0x536978, 0xb4c9ce)
                                    },
                                ),
                            };
                            let mut frame = card(ui).inner_margin(egui::Margin::symmetric(12, 7));
                            if selected {
                                frame =
                                    frame.fill(tint(d)).stroke(egui::Stroke::new(1., accent(d)));
                            }
                            let tile = frame.show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.horizontal(|ui| {
                                    let label = if selected {
                                        egui::RichText::new(n).strong().color(accent(d))
                                    } else {
                                        egui::RichText::new(n)
                                    };
                                    let w = ui.available_width() - 98.;
                                    ui.allocate_ui_with_layout(
                                        egui::vec2(w, 25.),
                                        egui::Layout::left_to_right(egui::Align::Center),
                                        |ui| {
                                            if selected {
                                                ui.colored_label(accent(d), "当前");
                                            }
                                            ui.add(
                                                egui::Label::new(label)
                                                    .truncate()
                                                    .selectable(false),
                                            );
                                        },
                                    );
                                    ui.with_layout(
                                        egui::Layout::right_to_left(egui::Align::Center),
                                        |ui| {
                                            let test = ui
                                                .add(
                                                    egui::Button::new(
                                                        egui::RichText::new(text)
                                                            .size(13.)
                                                            .color(color),
                                                    )
                                                    .frame(false)
                                                    .min_size(egui::vec2(74., 28.)),
                                                )
                                                .on_hover_text(
                                                    "点击测试延迟 · HTTPS / gstatic.com",
                                                );
                                            if test.clicked() {
                                                self.send(Action::Test(vec![n.clone()]));
                                            }
                                            test.rect.left()
                                        },
                                    )
                                    .inner
                                })
                                .inner
                            });
                            let mut region = tile.response.rect;
                            region.max.x = tile.inner - 3.;
                            let resp = ui.interact(
                                region,
                                ui.id().with(("node", n)),
                                if selectable {
                                    egui::Sense::click()
                                } else {
                                    egui::Sense::hover()
                                },
                            );
                            if selectable && (resp.hovered() || resp.has_focus()) {
                                ui.painter().rect_stroke(
                                    tile.response.rect,
                                    CARD_RADIUS,
                                    egui::Stroke::new(1., accent(d)),
                                    egui::StrokeKind::Inside,
                                );
                            }
                            if resp.on_hover_text(n).clicked() {
                                self.send(Action::Select(self.group.clone(), n.clone()));
                            }
                        }
                    });
                }
            });
    }
    fn can_select(&self) -> bool {
        self.s.nodes[&self.group]["type"] == "Selector"
            && !self
                .s
                .profile
                .routes
                .active
                .smart_groups()
                .contains(&self.group)
    }
    fn group_summary(&self) -> String {
        let current = self.s.nodes[&self.group]["now"].as_str().unwrap_or("");
        let mut leaf = self.group.as_str();
        for _ in 0..16 {
            let node = &self.s.nodes[leaf];
            if node["type"] == "LoadBalance" {
                return format!("{leaf} · 按连接分配出口");
            }
            let Some(next) = node["now"].as_str().filter(|n| !n.is_empty()) else {
                break;
            };
            leaf = next;
        }
        if current.is_empty() {
            return "暂无选定出口".into();
        }
        let suffix = match self.latency(leaf) {
            Some(0) => " · 测试失败".into(),
            Some(ms) => format!(" · {ms} ms"),
            None => String::new(),
        };
        if leaf == current {
            format!("当前：{current}{suffix}")
        } else {
            format!("{current} → {leaf}{suffix}")
        }
    }
    fn quick_picker(&mut self, ui: &mut egui::Ui, groups: Vec<String>) {
        ui.horizontal(|ui| {
            let width = (ui.available_width() - ui.spacing().item_spacing.x) / 2.;
            egui::ComboBox::from_id_salt("quick-group")
                .width(width)
                .truncate()
                .selected_text(&self.group)
                .show_ui(ui, |ui| {
                    for g in groups {
                        if ui.selectable_value(&mut self.group, g.clone(), g).changed() {
                            self.filter.clear();
                        }
                    }
                })
                .response
                .on_hover_text(format!("策略组：{}", self.group));
            let summary = self.group_summary();
            if !self.can_select() {
                ui.add(egui::Label::new(&summary).truncate())
                    .on_hover_text(&summary);
                return;
            }
            let mut picked = None;
            egui::ComboBox::from_id_salt("quick-node")
                .width(width)
                .height(195.)
                .truncate()
                .selected_text(&summary)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                .show_ui(ui, |ui| {
                    ui.add(
                        super::design::input(&mut self.filter)
                            .hint_text("搜索节点")
                            .desired_width(width - 22.),
                    );
                    let query = self.filter.trim().to_lowercase();
                    let group = &self.s.nodes[&self.group];
                    let mut matches: Vec<_> = group["all"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|v| v.as_str())
                        .filter(|n| query.is_empty() || n.to_lowercase().contains(&query))
                        .collect();
                    if self.by_delay {
                        matches.sort_by_cached_key(|n| rank(self.latency(n)));
                    }
                    if matches.is_empty() {
                        ui.weak("没有匹配的节点");
                    }
                    for n in matches {
                        if ui.selectable_label(group["now"] == n, n).clicked() {
                            picked = Some(n.to_owned());
                            ui.memory_mut(|m| m.close_popup());
                        }
                    }
                })
                .response
                .on_hover_text(&summary);
            if let Some(n) = picked {
                self.filter.clear();
                self.send(Action::Select(self.group.clone(), n));
            }
        });
    }
    fn latency(&self, n: &str) -> Option<u64> {
        self.delay
            .get(n)
            .copied()
            .or_else(|| self.s.nodes[n]["history"].as_array()?.last()?["delay"].as_u64())
    }
    pub(super) fn strategy_page(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui,|ui|{
            card(ui).show(ui,|ui|{
            ui.set_width(ui.available_width());
            ui.strong("策略说明");
            ui.weak("在「节点」中选择 GLOBAL 或订阅的手动策略组，再点击策略名称。分流规则也可以直接引用 RP 组。");
            egui::Grid::new("policy_list").striped(true).show(ui,|ui|{
                for (name,desc) in strategy::GROUPS.into_iter().zip([
                    "固定节点，不受自动筛选限制","按延迟和切换容差选出节点","按订阅顺序使用首个可用节点",
                    "依次分配新连接","尽量让相同目标使用同一出口","尽量保持来源与目标对应的出口",
                    "成功率 40% · 延迟 30% · 波动 20% · 历史可用性 10%"
                ]){ui.strong(name);ui.label(desc);ui.end_row();}
            });
            });
            card(ui).show(ui,|ui|{
            ui.set_width(ui.available_width());
            ui.strong("自动策略参数");
            let opts=&mut self.strategy;
            egui::Grid::new("policy_opts").show(ui,|ui|{
                ui.label("测试间隔");ui.add(egui::DragValue::new(&mut opts.interval).range(30..=3600).suffix(" 秒"));
                ui.label("测试超时");ui.add(egui::DragValue::new(&mut opts.timeout).range(1000..=15000).speed(100).suffix(" ms"));ui.end_row();
                ui.label("切换容差");ui.add(egui::DragValue::new(&mut opts.tolerance).range(0..=1000).suffix(" ms"));
                ui.label("连续失败");ui.add(egui::DragValue::new(&mut opts.failures).range(1..=10).suffix(" 次"));ui.end_row();
            });
            ui.label("地区或节点名包含（留空不限，多个关键词用逗号分隔）");
            ui.add(super::design::input(&mut opts.include).desired_width(f32::INFINITY).hint_text("香港, HK, 日本, JP"));
            ui.label("排除名称包含");
            ui.add(super::design::input(&mut opts.exclude).desired_width(f32::INFINITY).hint_text("到期, 剩余流量, 香港 03"));
            ui.weak("智能优选使用本次运行的测试记录。自动策略会通过候选节点访问 www.gstatic.com。");
            if self.s.running{ui.weak("停止内核后可保存，下次启动时生效。");}
            ui.horizontal(|ui|{
                if ui.add_enabled(!self.s.running,primary("保存策略")).clicked(){
                    self.send(Action::Strategy(self.strategy.clone()));
                }
                if ui.button("恢复默认值").clicked(){self.strategy=Default::default();}
                if ui.button("撤销修改").clicked(){self.strategy=self.s.profile.strategy.clone();}
            });
            });
        });
    }
}

#[test]
fn latency_order() {
    let mut values = [None, Some(0), Some(91), Some(23)];
    values.sort_by_key(|ms| rank(*ms));
    assert_eq!(values, [Some(23), Some(91), None, Some(0)]);
}
