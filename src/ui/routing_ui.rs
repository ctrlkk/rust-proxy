//! Routing plan editor and match preview.
use crate::{
    engine::{Action, State},
    profile::Profile,
    routing::*,
    strategy,
};
use eframe::egui::{self, ComboBox, ScrollArea, TextEdit, Ui};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Default)]
pub struct Editor {
    pub draft: Book,
    tab: usize,
    raw: bool,
    query: String,
    exchange: String,
    notice: String,
    kind: String,
    value: String,
    target: String,
    edit: Option<usize>,
    host: String,
    process: String,
    port: String,
    network: String,
    exits: Vec<String>,
    nodes: Vec<String>,
    region_query: String,
    rule_query: String,
}
fn choice(
    ui: &mut Ui,
    key: &str,
    value: &mut String,
    values: impl IntoIterator<Item = impl AsRef<str>>,
    width: f32,
) {
    ComboBox::from_id_salt(key)
        .width(width)
        .selected_text(if value.is_empty() {
            "不启用"
        } else {
            value.as_str()
        })
        .show_ui(ui, |ui| {
            for entry in values {
                let v = entry.as_ref();
                ui.selectable_value(value, v.to_owned(), if v.is_empty() { "不启用" } else { v });
            }
        });
}
fn auto_targets(plan: &Plan, exits: &[String]) -> Vec<String> {
    let mut list = exits.to_vec();
    list.extend(plan.regions.keys().map(|label| region_name(label)));
    list
}
fn display(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn current_exit(state: &State, mut target: String) -> String {
    let mut chain = vec![target.clone()];
    for _ in 0..12 {
        let n = &state.nodes[&target];
        if n["type"] == "LoadBalance" {
            chain.push("按连接分配".into());
            break;
        }
        let next = display(&n["now"]);
        if next.is_empty() || chain.iter().any(|s| s == next) {
            break;
        }
        target = next.into();
        chain.push(target.clone());
    }
    if let Some(ms) = state.nodes[&target]["history"]
        .as_array()
        .and_then(|a| a.last())
        .and_then(|v| v["delay"].as_u64())
    {
        chain.push(if ms > 0 {
            format!("{ms} ms")
        } else {
            "测试失败".into()
        });
    }
    chain.join(" → ")
}
impl Editor {
    pub(super) fn dirty(&self, profile: &Profile) -> bool {
        self.draft != profile.routes || !self.exchange.is_empty() || !self.value.is_empty()
    }
    pub fn new(p: &Profile) -> Self {
        let mut e = Self {
            draft: p.routes.clone(),
            kind: "DOMAIN-SUFFIX".into(),
            target: "DIRECT".into(),
            network: "TCP".into(),
            ..Default::default()
        };
        e.refresh(p);
        e
    }
    pub fn refresh(&mut self, p: &Profile) {
        self.exits = ["DIRECT", "REJECT", "GLOBAL"].map(String::from).to_vec();
        self.nodes.clear();
        if let Ok(cfg) = p.config(false, 1, "", p.network.port) {
            for g in cfg["proxy-groups"].as_sequence().into_iter().flatten() {
                if let Some(n) = g["name"].as_str()
                    && !REGIONS.iter().any(|(label, _)| region_name(label) == n)
                {
                    self.exits.push(n.into());
                }
            }
            for node in cfg["proxies"].as_sequence().into_iter().flatten() {
                if let Some(n) = node["name"].as_str() {
                    self.nodes.push(n.into());
                }
            }
            self.exits.extend(self.nodes.clone());
        }
    }
    pub fn show(&mut self, ui: &mut Ui, state: &State, rules: &[String]) -> Option<Action> {
        let mut action = None;
        ui.horizontal_wrapped(|ui| {
            ui.strong(format!("已应用：{}", state.profile.routes.active.name));
            if self.draft != state.profile.routes {
                ui.label(format!("草稿：{}", self.draft.active.name));
            }
            if ui
                .add_enabled(
                    !state.profile.source.is_empty(),
                    super::design::primary(if state.running {
                        "应用并热重载"
                    } else {
                        "校验并保存"
                    }),
                )
                .clicked()
            {
                self.notice.clear();
                action = Some(Action::Routing(Box::new(self.draft.clone())));
            }
            if ui.button("撤销修改").clicked() {
                self.draft = state.profile.routes.clone();
                self.edit = None;
                self.notice.clear();
            }
        });
        ui.horizontal_wrapped(|ui| {
            for (i, name) in [
                "方案",
                "分类分流",
                "自定义规则",
                "规则集",
                "地区",
                "匹配测试",
                "生效顺序",
            ]
            .iter()
            .enumerate()
            {
                if ui.selectable_label(self.tab == i, *name).clicked() {
                    self.tab = i;
                    self.notice.clear();
                    if i == 3 && state.running {
                        action = Some(Action::Providers(None));
                    }
                }
            }
        });
        ui.separator();
        if !self.notice.is_empty() {
            ui.label(&self.notice);
        }
        if state.profile.mode != 0 {
            ui.weak("当前为全局或直连模式，切回规则模式后才会按规则分流。");
        }
        let targets = auto_targets(&self.draft.active, &self.exits);
        if self.tab == 6 {
            ui.add(super::design::input(&mut self.rule_query).hint_text("搜索已应用的规则"));
            let matches: Vec<_> = rules
                .iter()
                .enumerate()
                .filter(|(_, s)| s.contains(&self.rule_query))
                .collect();
            ScrollArea::both().show_rows(ui, 22., matches.len(), |ui, range| {
                for i in range {
                    let (index, text) = matches[i];
                    ui.label(format!("{:04}    {text}", index + 1));
                }
            });
            return action;
        }
        ScrollArea::vertical()
            .id_salt(("routing", self.tab))
            .show(ui, |ui| match self.tab {
                0 => self.plans(ui, &targets),
                1 => self.categories(ui, &targets),
                2 => self.custom(ui, &targets),
                3 => self.providers(ui, state, &targets, &mut action),
                4 => self.regions(ui, state),
                _ => self.test(ui, state, &mut action),
            });
        action
    }
    fn replace(&mut self, mut plan: Plan) {
        let base = plan.name.clone();
        let mut i = 2;
        while self.draft.active.name == plan.name
            || self.draft.others.iter().any(|p| p.name == plan.name)
        {
            plan.name = format!("{base} ({i})");
            i += 1;
        }
        self.draft
            .others
            .push(std::mem::replace(&mut self.draft.active, plan));
        self.edit = None;
    }
    fn plans(&mut self, ui: &mut Ui, targets: &[String]) {
        ui.strong("从预设新建方案");
        ui.horizontal_wrapped(|ui| {
            for (i, name) in PRESETS.iter().enumerate() {
                if ui.button(*name).clicked() {
                    self.replace(Plan::preset(i));
                }
            }
        });
        ui.weak("新建会保留原方案。国内直连默认其余走智能优选；国外代理默认其余直连；精细化分流包含广告拦截。首次使用分类需要联网获取规则集。");
        ui.separator();
        ui.horizontal_wrapped(|ui| {
            ui.label("编辑方案");
            ui.add(
                super::design::input(&mut self.draft.active.name)
                    .desired_width(162.)
                    .hint_text("方案名称"),
            );
            if ui.button("复制方案").clicked() {
                self.replace(self.draft.active.clone());
            }
            if ui.button("导出到剪贴板").clicked()
                && let Ok(text) = serde_json::to_string_pretty(&self.draft.active)
            {
                ui.ctx().copy_text(text);
                self.notice = "已复制方案 JSON，可能包含私人规则集地址，请谨慎分享。".into();
            }
        });
        ui.checkbox(
            &mut self.draft.active.follow,
            "保留订阅原始分流规则（排在自定义规则和分类之后）",
        );
        ui.horizontal_wrapped(|ui| {
            ui.label("没有 MATCH 时的兜底出口");
            choice(
                ui,
                "fallback",
                &mut self.draft.active.fallback,
                targets,
                190.,
            );
        });
        ui.weak("保存时同时保存方案库，当前编辑的方案会成为生效方案。");
        let mut switch = None;
        let mut delete = None;
        for (i, p) in self.draft.others.iter().enumerate() {
            ui.horizontal_wrapped(|ui| {
                if ui.button("切换").clicked() {
                    switch = Some(i);
                }
                if ui.button("删除").clicked() {
                    delete = Some(i);
                }
                ui.label(&p.name);
            });
        }
        if let Some(i) = switch {
            std::mem::swap(&mut self.draft.active, &mut self.draft.others[i]);
            self.edit = None;
        }
        if let Some(i) = delete {
            self.draft.others.remove(i);
        }
        ui.collapsing("导入方案 JSON", |ui| {
            ui.add(
                TextEdit::multiline(&mut self.exchange)
                    .desired_width(f32::INFINITY)
                    .desired_rows(4),
            );
            if ui.button("导入为新方案").clicked() {
                match serde_json::from_str::<Plan>(&self.exchange) {
                    Ok(p)
                        if !p.name.trim().is_empty()
                            && !p.regions.values().any(|v| *v >= strategy::GROUPS.len()) =>
                    {
                        self.replace(p);
                        self.exchange.clear();
                        self.notice = "已导入草稿，请检查规则和远程地址后应用".into();
                    }
                    _ => self.notice = "方案 JSON 或策略编号无效".into(),
                }
            }
        });
    }
    fn categories(&mut self, ui: &mut Ui, targets: &[String]) {
        ui.weak("按列表顺序优先匹配。数据来自 MetaCubeX，使用 MRS 格式，每天更新。可在「地区」添加地区出口。");
        let p = &mut self.draft.active;
        for (title, key) in CATEGORIES {
            ui.push_id(key, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add_sized([108., 30.], egui::Label::new(title));
                    let mut value = p.categories.get(key).cloned().unwrap_or_default();
                    choice(
                        ui,
                        "exit",
                        &mut value,
                        std::iter::once("").chain(targets.iter().map(String::as_str)),
                        195.,
                    );
                    if value.is_empty() {
                        p.categories.remove(key);
                    } else {
                        p.categories.insert(key.into(), value);
                    }
                    ui.weak(key);
                })
            });
        }
    }
    fn custom(&mut self, ui: &mut Ui, targets: &[String]) {
        let text = &mut self.draft.active.text;
        ui.horizontal_wrapped(|ui| {
            ui.selectable_value(&mut self.raw, false, "列表编辑");
            if ui
                .selectable_value(&mut self.raw, true, "文本 / 批量导入")
                .clicked()
            {
                self.edit = None;
            }
            if ui.button("复制全部规则").clicked() {
                ui.ctx().copy_text(text.clone());
            }
        });
        if self.raw {
            ui.weak("每行一条，# 开头为注释。支持 Mihomo 高级规则；# OFF 后的规则已禁用。");
            ui.add(
                TextEdit::multiline(text)
                    .desired_rows(10)
                    .desired_width(f32::INFINITY)
                    .hint_text("DOMAIN-SUFFIX,example.org,DIRECT\nPROCESS-NAME,steam.exe,DIRECT"),
            );
        } else {
            let mut lines: Vec<String> = text.lines().map(str::to_string).collect();
            ui.horizontal_wrapped(|ui| {
                choice(
                    ui,
                    "kind",
                    &mut self.kind,
                    [
                        "DOMAIN",
                        "DOMAIN-SUFFIX",
                        "DOMAIN-KEYWORD",
                        "DOMAIN-REGEX",
                        "IP-CIDR",
                        "IP-CIDR6",
                        "GEOIP",
                        "GEOSITE",
                        "PROCESS-NAME",
                        "PROCESS-PATH",
                        "DST-PORT",
                        "NETWORK",
                        "RULE-SET",
                        "MATCH",
                    ],
                    151.,
                );
                if self.kind != "MATCH" {
                    ui.add(
                        super::design::input(&mut self.value)
                            .desired_width(146.)
                            .hint_text("匹配内容"),
                    );
                }
                choice(ui, "target", &mut self.target, targets, 150.);
                if ui
                    .button(if self.edit.is_some() {
                        "更新"
                    } else {
                        "添加"
                    })
                    .clicked()
                {
                    if self.kind != "MATCH"
                        && (self.value.trim().is_empty() || self.value.contains(','))
                    {
                        self.notice = "请填写匹配内容；含逗号的规则请用文本模式".into();
                    } else {
                        let line = if self.kind == "MATCH" {
                            format!("MATCH,{}", self.target)
                        } else {
                            format!("{},{},{}", self.kind, self.value.trim(), self.target)
                        };
                        if let Some(i) = self.edit.take().filter(|i| *i < lines.len()) {
                            lines[i] = if lines[i].starts_with("# OFF ") {
                                format!("# OFF {line}")
                            } else {
                                line
                            };
                        } else {
                            lines.push(line);
                        }
                        self.notice.clear();
                        self.value.clear();
                    }
                }
                if self.edit.is_some() && ui.button("取消").clicked() {
                    self.edit = None;
                    self.value.clear();
                }
            });
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    super::design::input(&mut self.query)
                        .hint_text("搜索规则")
                        .desired_width(180.),
                );
                ui.weak("拖动序号调整优先级；高级规则请在文本中编辑。");
            });
            let mut remove = None;
            let mut reorder = None;
            for (i, line) in lines.iter_mut().enumerate() {
                if !line.contains(&self.query) {
                    continue;
                }
                ui.push_id(i, |ui| {
                    let row = ui
                        .horizontal_wrapped(|ui| {
                            ui.dnd_drag_source(ui.id().with("move"), i, |ui| {
                                ui.label(format!("≡ {:02}", i + 1))
                            });
                            let mut enabled = !line.starts_with("# OFF ");
                            if !enabled || !line.trim_start().starts_with('#') {
                                if ui.checkbox(&mut enabled, "").changed() {
                                    *line = if enabled {
                                        line.trim_start_matches("# OFF ").into()
                                    } else {
                                        format!("# OFF {line}")
                                    };
                                }
                                let fields: Vec<_> =
                                    line.trim_start_matches("# OFF ").split(',').collect();
                                if ui.button("编辑").clicked() {
                                    if fields.len() == 3
                                        || fields.len() == 2 && fields[0] == "MATCH"
                                    {
                                        self.kind = fields[0].into();
                                        self.value = if fields.len() == 3 {
                                            fields[1].into()
                                        } else {
                                            String::new()
                                        };
                                        self.target = fields.last().unwrap().to_string();
                                        self.edit = Some(i);
                                    } else {
                                        self.raw = true;
                                        self.edit = None;
                                    }
                                }
                            }
                            if ui.button("删除").clicked() {
                                remove = Some(i);
                            }
                            ui.label(line.trim_start_matches("# OFF "));
                        })
                        .response;
                    if row.dnd_hover_payload::<usize>().is_some() {
                        ui.painter().hline(
                            row.rect.x_range(),
                            row.rect.bottom(),
                            ui.visuals().selection.stroke,
                        );
                    }
                    if let Some(from) = row.dnd_release_payload::<usize>() {
                        reorder = Some((*from, i));
                    }
                });
            }
            if let Some(i) = remove {
                lines.remove(i);
                self.edit = None;
            }
            if let Some((from, to)) = reorder
                && from < lines.len()
                && to < lines.len()
            {
                let item = lines.remove(from);
                lines.insert(to, item);
                self.edit = None;
            }
            if !text.lines().eq(lines.iter().map(String::as_str)) {
                *text = lines.join("\n");
            }
        }
        for msg in warnings(text).into_iter().take(5) {
            ui.colored_label(ui.visuals().warn_fg_color, msg);
        }
    }
    fn providers(
        &mut self,
        ui: &mut Ui,
        state: &State,
        targets: &[String],
        action: &mut Option<Action>,
    ) {
        ui.horizontal_wrapped(|ui| {
            if ui.button("添加远程规则集").clicked() {
                self.draft.active.providers.push(Provider::default());
            }
            if ui
                .add_enabled(state.running, egui::Button::new("刷新状态"))
                .clicked()
            {
                *action = Some(Action::Providers(None));
            }
            if ui
                .add_enabled(state.running, egui::Button::new("全部更新"))
                .clicked()
            {
                *action = Some(Action::Providers(Some(String::new())));
            }
        });
        ui.weak(
            "自定义规则集排在分类之前。出口选择「不启用」时仅注册规则集，供 RULE-SET 规则引用。",
        );
        let mut remove = None;
        for (i, p) in self.draft.active.providers.iter_mut().enumerate() {
            ui.push_id(i, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.add(
                        super::design::input(&mut p.name)
                            .hint_text("规则集名称")
                            .desired_width(135.),
                    );
                    choice(
                        ui,
                        "behavior",
                        &mut p.behavior,
                        ["domain", "ipcidr", "classical"],
                        110.,
                    );
                    choice(ui, "format", &mut p.format, ["mrs", "yaml", "text"], 70.);
                    ui.add(
                        egui::DragValue::new(&mut p.interval)
                            .range(300..=2592000)
                            .suffix(" 秒"),
                    );
                    if ui.button("删除").clicked() {
                        remove = Some(i);
                    }
                });
                ui.add(
                    super::design::input(&mut p.url)
                        .desired_width(f32::INFINITY)
                        .hint_text("https://…"),
                );
                choice(
                    ui,
                    "provider_target",
                    &mut p.target,
                    std::iter::once("").chain(targets.iter().map(String::as_str)),
                    180.,
                );
                ui.separator();
            });
        }
        if let Some(i) = remove {
            self.draft.active.providers.remove(i);
        }
        ui.strong("内核已加载的规则集");
        if !state.running {
            ui.label("启动内核后可查看数量、更新时间并手动更新。");
        }
        if let Some(items) = state.providers.as_object() {
            if items.is_empty() {
                ui.weak("当前没有已加载的规则集。");
            }
            for (name, v) in items {
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(v["vehicleType"] != "Inline", egui::Button::new("更新"))
                        .clicked()
                    {
                        *action = Some(Action::Providers(Some(name.clone())));
                    }
                    ui.label(name);
                    ui.label(format!("{} 条", v["ruleCount"]));
                    ui.weak(display(&v["updatedAt"]));
                });
            }
        }
    }
    fn regions(&mut self, ui: &mut Ui, state: &State) {
        ui.weak("开启后可在分类和规则中选择对应地区。无匹配节点时拒绝连接，不自动跨区。手动修正按节点全名保存。");
        let mut names = self.nodes.clone();
        if let Some(all) = state.nodes[strategy::MANUAL]["all"].as_array() {
            names = all
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect();
        }
        let p = &mut self.draft.active;
        let mut counts = BTreeMap::new();
        for n in &names {
            let label = p
                .overrides
                .get(n)
                .map(String::as_str)
                .unwrap_or_else(|| region_of(n));
            *counts.entry(label.to_string()).or_insert(0) += 1;
        }
        for (label, _) in REGIONS {
            ui.push_id(label, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let mut on = p.regions.contains_key(label);
                    if ui
                        .checkbox(
                            &mut on,
                            format!("{}（{}）", label, counts.get(label).unwrap_or(&0)),
                        )
                        .changed()
                    {
                        if on {
                            p.regions.insert(label.into(), 1);
                        } else {
                            p.regions.remove(label);
                        }
                    }
                    if let Some(kind) = p.regions.get_mut(label) {
                        ComboBox::from_id_salt("mode")
                            .selected_text(*strategy::GROUPS.get(*kind).unwrap_or(&"无效策略"))
                            .show_ui(ui, |ui| {
                                for (i, s) in strategy::GROUPS.iter().enumerate() {
                                    ui.selectable_value(kind, i, *s);
                                }
                            });
                    }
                })
            });
        }
        ui.separator();
        ui.add(super::design::input(&mut self.region_query).hint_text("搜索节点并修正地区"));
        for name in names.iter().filter(|n| n.contains(&self.region_query)) {
            ui.push_id(name, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let mut label = p
                        .overrides
                        .get(name)
                        .cloned()
                        .unwrap_or_else(|| region_of(name).into());
                    choice(ui, "region", &mut label, REGIONS.map(|(l, _)| l), 100.);
                    if label == region_of(name) {
                        p.overrides.remove(name);
                    } else {
                        p.overrides.insert(name.clone(), label);
                    }
                    ui.label(name);
                })
            });
        }
    }
    fn test(&mut self, ui: &mut Ui, state: &State, action: &mut Option<Action>) {
        ui.weak("使用已保存规则和本地缓存的内置 MRS 做预测，不发起网络请求。其他规则集、地理库及需要 DNS 的规则可能无法判断。");
        ui.horizontal_wrapped(|ui| {
            ui.add(
                super::design::input(&mut self.host)
                    .hint_text("域名或 IP")
                    .desired_width(190.),
            );
            ui.add(
                super::design::input(&mut self.process)
                    .hint_text("进程名称或路径")
                    .desired_width(160.),
            );
            ui.add(
                super::design::input(&mut self.port)
                    .hint_text("端口")
                    .desired_width(64.),
            );
            choice(ui, "network", &mut self.network, ["TCP", "UDP"], 68.);
            if ui.button("预测匹配").clicked() {
                *action = Some(Action::Predict(
                    self.host.clone(),
                    self.process.clone(),
                    self.port.clone(),
                    self.network.clone(),
                ));
            }
        });
        if let Some((line, target, uncertain)) = &state.prediction {
            ui.strong(format!("上次预测：{line}"));
            ui.label(format!("出口：{}", current_exit(state, target.clone())));
            if *uncertain {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "存在未判断的前置规则，请以实际连接为准。",
                );
            }
        }
        ui.separator();
        if ui
            .add_enabled(state.running, egui::Button::new("读取实际连接"))
            .clicked()
        {
            *action = Some(Action::Connections);
        }
        ui.weak("已建立的连接快照，按上方域名、IP 和进程筛选。仅当前会话可见。");
        if let Some(items) = state.connections.as_array() {
            let mut count = 0;
            for row in items {
                let host = format!("{} {}", display(&row["host"]), display(&row["ip"]));
                if !host.to_lowercase().contains(&self.host.to_lowercase())
                    || !display(&row["process"])
                        .to_lowercase()
                        .contains(&self.process.to_lowercase())
                {
                    continue;
                }
                let chain = row["chains"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .rev()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(" → ");
                ui.label(format!(
                    "{host}  {}\n{} {}  →  {chain}",
                    display(&row["process"]),
                    display(&row["rule"]),
                    display(&row["payload"])
                ));
                count += 1;
            }
            if count == 0 {
                ui.label("快照中没有匹配的活动连接。");
            }
        }
    }
}
