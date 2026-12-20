use super::{Action, App, egui, strategy};

impl App {
    pub(super) fn nodes(&mut self, ui: &mut egui::Ui) {
        if !self.s.running {
            ui.label("请先在概览启动内核。");
            return;
        }
        let Some(map) = self.s.nodes.as_object() else {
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
        ui.horizontal(|ui| {
            egui::ComboBox::from_id_salt("groups")
                .selected_text(&self.group)
                .width(250.)
                .show_ui(ui, |ui| {
                    for g in groups {
                        ui.selectable_value(&mut self.group, g.clone(), g);
                    }
                });
            ui.add(
                egui::TextEdit::singleline(&mut self.filter)
                    .hint_text("搜索节点")
                    .desired_width(160.),
            );
        });
        let group = &self.s.nodes[&self.group];
        let selectable = group["type"] == "Selector"
            && !self
                .s
                .profile
                .routes
                .active
                .smart_groups()
                .contains(&self.group);
        let current = group["now"].as_str().unwrap_or("").to_owned();
        let names: Vec<String> = group["all"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|n| n.as_str())
            .filter(|n| n.to_lowercase().contains(&self.filter.to_lowercase()))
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
        let mut leaf = if group["type"] == "LoadBalance" {
            self.group.clone()
        } else {
            current.clone()
        };
        for _ in 0..16 {
            if self.s.nodes[&leaf]["type"] == "LoadBalance" {
                break;
            }
            let Some(next) = self.s.nodes[&leaf]["now"]
                .as_str()
                .filter(|s| !s.is_empty())
            else {
                break;
            };
            leaf = next.to_string();
        }
        let load_balance = self.s.nodes[&leaf]["type"] == "LoadBalance";
        let ms = self
            .delay
            .get(&leaf)
            .copied()
            .or_else(|| self.s.nodes[&leaf]["history"].as_array()?.last()?["delay"].as_u64());
        let suffix = match ms {
            Some(0) => " · 测试失败".into(),
            Some(v) => format!(" · {v} ms"),
            None => String::new(),
        };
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
        if load_balance {
            ui.label(format!("{leaf} · 按连接分配出口"));
        } else if current != leaf {
            ui.label(format!("{current} → {leaf}{suffix}"));
        } else {
            ui.label(format!("当前：{current}{suffix}"));
        }
        if current == strategy::SMART || self.group == strategy::SMART {
            ui.horizontal_wrapped(|ui| {
                if ui.button("立即优选").clicked() {
                    self.send(Action::Evaluate);
                }
                ui.weak(&self.strategy_msg);
            });
        }
        if current == strategy::MANUAL && ui.button("选择手动节点").clicked() {
            self.group = strategy::MANUAL.into();
            self.filter.clear();
        }
        ui.horizontal(|ui| {
            if ui.button(format!("测试列表 ({})", names.len())).clicked() {
                self.send(Action::Test(names.clone()))
            }
            if ui.button("刷新策略组").clicked() {
                self.send(Action::Refresh)
            }
            ui.weak("HTTPS 延迟 · gstatic.com");
        });
        ui.separator();
        egui::ScrollArea::vertical().show_rows(ui, 36., names.len(), |ui, range| {
            for i in range {
                let n = &names[i];
                ui.horizontal(|ui| {
                    if ui.button("测试").clicked() {
                        self.send(Action::Test(vec![n.clone()]))
                    }
                    let delay = self.delay.get(n).copied().or_else(|| {
                        self.s.nodes[n]["history"].as_array()?.last()?["delay"].as_u64()
                    });
                    let text = match delay {
                        None => "—".into(),
                        Some(0) => "失败".into(),
                        Some(d) => format!("{d} ms"),
                    };
                    ui.add_sized([85., 32.], egui::Label::new(text));
                    if ui
                        .add_enabled(selectable, egui::SelectableLabel::new(*n == current, n))
                        .clicked()
                    {
                        self.send(Action::Select(self.group.clone(), n.clone()))
                    }
                });
            }
        });
    }
    pub(super) fn strategy_page(&mut self, ui: &mut egui::Ui) {
        egui::ScrollArea::vertical().show(ui,|ui|{
            ui.label("在「节点」中选择 GLOBAL 或订阅的手动策略组，再点击策略名称。分流规则也可以直接引用 RP 组。");
            egui::Grid::new("policy_list").striped(true).show(ui,|ui|{
                for (name,desc) in strategy::GROUPS.into_iter().zip([
                    "固定节点，不受自动筛选限制","按延迟和切换容差选出节点","按订阅顺序使用首个可用节点",
                    "依次分配新连接","尽量让相同目标使用同一出口","尽量保持来源与目标对应的出口",
                    "成功率 40% · 延迟 30% · 波动 20% · 历史可用性 10%"
                ]){ui.strong(name);ui.label(desc);ui.end_row();}
            });
            ui.separator();
            ui.strong("自动策略参数");
            let opts=&mut self.strategy;
            egui::Grid::new("policy_opts").show(ui,|ui|{
                ui.label("测试间隔");ui.add(egui::DragValue::new(&mut opts.interval).range(30..=3600).suffix(" 秒"));
                ui.label("测试超时");ui.add(egui::DragValue::new(&mut opts.timeout).range(1000..=15000).speed(100).suffix(" ms"));ui.end_row();
                ui.label("切换容差");ui.add(egui::DragValue::new(&mut opts.tolerance).range(0..=1000).suffix(" ms"));
                ui.label("连续失败");ui.add(egui::DragValue::new(&mut opts.failures).range(1..=10).suffix(" 次"));ui.end_row();
            });
            ui.label("地区或节点名包含（留空不限，多个关键词用逗号分隔）");
            ui.add(egui::TextEdit::singleline(&mut opts.include).desired_width(f32::INFINITY).hint_text("香港, HK, 日本, JP"));
            ui.label("排除名称包含");
            ui.add(egui::TextEdit::singleline(&mut opts.exclude).desired_width(f32::INFINITY).hint_text("到期, 剩余流量, 香港 03"));
            ui.weak("智能优选使用本次运行的测试记录。自动策略会通过候选节点访问 www.gstatic.com。");
            if self.s.running{ui.weak("停止内核后可保存，下次启动时生效。");}
            ui.horizontal(|ui|{
                if ui.add_enabled(!self.s.running,egui::Button::new("保存策略")).clicked(){
                    self.send(Action::Strategy(self.strategy.clone()));
                }
                if ui.button("恢复默认值").clicked(){self.strategy=Default::default();}
                if ui.button("撤销修改").clicked(){self.strategy=self.s.profile.strategy.clone();}
            });
        });
    }
}
