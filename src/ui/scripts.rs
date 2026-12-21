//! Script workspace. Closing a tab never removes a script from the execution chain.
use super::{
    design::{accent, primary},
    editor::CodeEditor,
};
use crate::{
    engine::{Action, State},
    platform,
    scripts::Script,
};
use eframe::egui::*;
use std::{io::Read, path::Path};

#[cfg(test)]
#[path = "script_ui_tests.rs"]
mod tests;

struct Document {
    id: u64,
    script: Script,
    open: bool,
}
impl Document {
    fn new(script: Script) -> Self {
        Self {
            id: rand::random(),
            script,
            open: true,
        }
    }
}
#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Log,
    Rules,
    Problems,
}

pub struct Editor {
    docs: Vec<Document>,
    current: Option<usize>,
    hosts: String,
    editor: CodeEditor,
    panel: Option<Panel>,
    list: bool,
    pub maximized: bool,
    notice: String,
    pending: bool,
    confirm: Option<u64>,
    reveal: bool,
}

fn import(path: &Path) -> anyhow::Result<Script> {
    anyhow::ensure!(
        path.extension()
            .is_some_and(|s| s.eq_ignore_ascii_case("js")),
        "请选择 .js 文件"
    );
    let mut bytes = Vec::new();
    std::fs::File::open(path)?
        .take(256 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    anyhow::ensure!(bytes.len() <= 256 * 1024, "文件超过 256 KiB");
    let code = std::str::from_utf8(&bytes).map_err(|_| anyhow::anyhow!("请将脚本转换为 UTF-8"))?;
    let name = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_string();
    anyhow::ensure!(name.len() <= 256, "脚本名称超过 256 字节");
    Ok(Script {
        name,
        enabled: false,
        code: code.trim_start_matches('\u{feff}').replace("\r\n", "\n"),
    })
}

impl Editor {
    pub fn new(saved: &[Script]) -> Self {
        Self {
            docs: saved.iter().cloned().map(Document::new).collect(),
            current: (!saved.is_empty()).then_some(0),
            hosts: "bing.com, bing.com.cn, cn.bing.com, dola.com".into(),
            editor: CodeEditor::default(),
            panel: None,
            list: true,
            maximized: false,
            notice: String::new(),
            pending: false,
            confirm: None,
            reveal: true,
        }
    }
    pub fn finished(&mut self, error: Option<&str>) {
        if std::mem::take(&mut self.pending) {
            self.notice = error.unwrap_or_default().to_owned();
            self.panel = Some(Panel::Log);
        }
    }
    fn activate(&mut self, index: usize) {
        self.docs[index].open = true;
        self.current = Some(index);
        self.confirm = None;
        self.reveal = true;
        self.editor.reset_view();
    }
    fn add(&mut self, script: Script) {
        self.docs.push(Document::new(script));
        self.activate(self.docs.len() - 1);
        self.notice.clear();
    }
    fn close(&mut self, i: usize, delete: bool) {
        let active = self
            .current
            .and_then(|j| (j != i).then_some(self.docs[j].id));
        if delete {
            self.docs.remove(i);
        } else {
            self.docs[i].open = false;
        }
        self.current = self
            .docs
            .iter()
            .position(|d| Some(d.id) == active)
            .or_else(|| self.docs.iter().rposition(|d| d.open));
        if let Some(j) = self.current {
            self.activate(j);
        } else {
            self.list = true;
            self.confirm = None;
        }
    }
    fn reorder(&mut self, i: usize, j: usize) {
        self.docs.swap(i, j);
        self.activate(j);
    }
    pub(super) fn dirty(&self, state: &State) -> bool {
        !self
            .docs
            .iter()
            .map(|d| &d.script)
            .eq(&state.profile.scripts)
    }
    fn toolbar(&mut self, ui: &mut Ui, state: &State) -> Option<Action> {
        let mut preview = false;
        let mut save =
            ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::S));
        if ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::F11)) {
            self.maximized = !self.maximized;
        }
        let dirty = self.dirty(state);
        let has_feed = !state.profile.subscriptions.is_empty();
        ui.horizontal_wrapped(|ui| {
            if ui.selectable_label(self.list, "列表").clicked() {
                self.list = !self.list;
            }
            let can_add = self.docs.len() < 32;
            if ui.add_enabled(can_add, Button::new("新建")).clicked() {
                self.add(Script {
                    enabled: true,
                    name: format!("脚本 {}", self.docs.len() + 1),
                    code: "function main(config, profileName) {\n  return config;\n}\n".into(),
                });
            }
            if ui
                .add_enabled(can_add, Button::new("导入"))
                .on_hover_text("导入 UTF-8 .js 文件，默认停用")
                .clicked()
            {
                match platform::choose_script()
                    .and_then(|path| path.map(|p| import(&p)).transpose())
                {
                    Ok(Some(s)) => {
                        self.add(s);
                        self.notice = "已导入，默认停用。确认来源可信后再启用。".into();
                    }
                    Err(e) => self.notice = e.to_string(),
                    _ => (),
                }
            }
            ui.menu_button("更多", |ui| {
                if ui
                    .add_enabled(can_add, Button::new("添加 Bing / Dola 模板"))
                    .clicked()
                {
                    self.add(Script::example());
                    ui.close_menu();
                }
                if ui.button("查找   Ctrl+F").clicked() {
                    self.editor.search(false);
                    ui.close_menu();
                }
                if ui.button("替换   Ctrl+H").clicked() {
                    self.editor.search(true);
                    ui.close_menu();
                }
                ui.separator();
                ui.label("测试域名 · TCP 443");
                ui.add(
                    super::design::input(&mut self.hosts)
                        .desired_width(252.)
                        .hint_text("最多 8 个，用逗号分隔"),
                );
                ui.menu_button("撤销全部修改", |ui| {
                    if ui.button("确认恢复已保存的脚本").clicked() {
                        self.docs = state
                            .profile
                            .scripts
                            .iter()
                            .cloned()
                            .map(Document::new)
                            .collect();
                        self.current = (!self.docs.is_empty()).then_some(0);
                        self.editor.reset_view();
                        self.notice.clear();
                        self.confirm = None;
                        self.reveal = true;
                        ui.close_menu();
                    }
                });
                ui.separator();
                ui.weak("Tab / Shift+Tab 缩进   Ctrl+/ 注释");
                ui.weak("Ctrl+Z 撤销   Ctrl+Y 重做   Ctrl+S 保存");
                ui.weak("仅使用可信脚本。脚本能读取节点凭据并修改出口。");
            });
            if ui
                .button(if self.maximized { "还原" } else { "专注" })
                .on_hover_text("切换编辑器最大化  F11")
                .clicked()
            {
                self.maximized = !self.maximized;
            }
            preview = ui
                .add_enabled(has_feed, Button::new("试运行"))
                .on_disabled_hover_text("请先添加订阅")
                .clicked();
            save |= ui
                .add_enabled(
                    has_feed,
                    primary(if state.running {
                        "应用并热重载"
                    } else {
                        "校验并保存"
                    }),
                )
                .on_hover_text("Ctrl+S · 保存整个脚本链")
                .on_disabled_hover_text("请先添加订阅")
                .clicked();
            if dirty {
                ui.colored_label(ui.visuals().warn_fg_color, "未保存");
            }
        });
        if !state.profile.routes.active.follow {
            ui.colored_label(
                ui.visuals().warn_fg_color,
                "当前分流方案会替换订阅规则，脚本写入的 rules 不会生效。",
            );
        } else if state.profile.mode != 0 {
            ui.colored_label(ui.visuals().warn_fg_color, "切换到规则模式后才按规则分流。");
        }
        if !has_feed {
            ui.weak("请先添加订阅，再试运行或保存。脚本可读取节点凭据，仅启用可信来源。");
        }
        if save || preview {
            if !has_feed {
                return None;
            }
            self.pending = true;
            self.notice.clear();
            self.panel = Some(Panel::Log);
            return Some(Action::Scripts(
                self.docs.iter().map(|d| d.script.clone()).collect(),
                preview,
                self.hosts.clone(),
            ));
        }
        None
    }
    fn sidebar(&mut self, ui: &mut Ui) {
        SidePanel::left("script-order")
            .width_range(108.0..=(ui.available_width() * 0.36).max(108.))
            .default_width(157.)
            .resizable(true)
            .frame(
                Frame::new()
                    .fill(ui.visuals().window_fill)
                    .inner_margin(7)
                    .corner_radius(7),
            )
            .show_inside(ui, |ui| {
                ui.strong(format!("执行顺序 · {}", self.docs.len()));
                ScrollArea::vertical().id_salt("chain").show(ui, |ui| {
                    for i in 0..self.docs.len() {
                        ui.horizontal(|ui| {
                            let s = &self.docs[i].script;
                            let text = RichText::new(format!("{}. {}", i + 1, s.name));
                            let text = if s.enabled { text } else { text.weak() };
                            let button = Button::new(text)
                                .selected(self.current == Some(i))
                                .truncate()
                                .frame(self.current == Some(i));
                            if ui
                                .add_sized([ui.available_width(), 27.], button)
                                .on_hover_text(format!(
                                    "{} · {}",
                                    s.name,
                                    if s.enabled { "已启用" } else { "已停用" }
                                ))
                                .clicked()
                            {
                                self.activate(i);
                            }
                        });
                    }
                });
            });
    }
    fn tabs(&mut self, ui: &mut Ui) {
        let reveal = std::mem::take(&mut self.reveal);
        ScrollArea::horizontal()
            .id_salt("script-tabs")
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 3.;
                    for i in 0..self.docs.len() {
                        if !self.docs[i].open {
                            continue;
                        }
                        let active = self.current == Some(i);
                        let title = &self.docs[i].script.name;
                        let short = if title.chars().count() > 18 {
                            format!("{}…", title.chars().take(17).collect::<String>())
                        } else {
                            title.clone()
                        };
                        let tab = ui
                            .selectable_label(
                                active,
                                if short.is_empty() {
                                    "未命名"
                                } else {
                                    &short
                                },
                            )
                            .on_hover_text(title);
                        if reveal && active {
                            tab.scroll_to_me(None);
                        }
                        if tab.clicked() {
                            self.activate(i);
                        }
                        if ui
                            .small_button("×")
                            .on_hover_text("关闭标签，保留脚本和修改")
                            .clicked()
                        {
                            self.close(i, false);
                            break;
                        }
                        ui.separator();
                    }
                });
            });
    }
    fn metadata(&mut self, ui: &mut Ui) {
        let Some(i) = self.current else {
            return;
        };
        ui.horizontal_wrapped(|ui| {
            let id = self.docs[i].id;
            ui.spacing_mut().item_spacing.x = 7.;
            if super::design::switch(
                ui,
                Id::new(("script-enabled", id)),
                "启用",
                &mut self.docs[i].script.enabled,
            )
            .on_hover_text("脚本可读取节点凭据，仅启用可信来源")
            .changed()
            {
                self.notice.clear();
            }
            let w = (ui.available_width() - 185.).clamp(65., 270.);
            ui.add(
                super::design::input(&mut self.docs[i].script.name)
                    .id_salt(id)
                    .desired_width(w)
                    .hint_text("脚本名称"),
            );
            ui.menu_button("脚本操作", |ui| {
                if ui.add_enabled(i > 0, Button::new("上移")).clicked() {
                    self.reorder(i, i - 1);
                    ui.close_menu();
                }
                if ui
                    .add_enabled(i + 1 < self.docs.len(), Button::new("下移"))
                    .clicked()
                {
                    self.reorder(i, i + 1);
                    ui.close_menu();
                }
                if ui.button("复制代码").clicked() {
                    ui.ctx().copy_text(self.docs[i].script.code.clone());
                    ui.close_menu();
                }
                if ui.button("删除脚本").clicked() {
                    self.confirm = Some(id);
                    ui.close_menu();
                }
            });
            if self.confirm == Some(id) {
                if ui.button("确认删除").clicked() {
                    self.close(i, true);
                }
                if ui.button("取消").clicked() {
                    self.confirm = None;
                }
            }
        });
    }
    fn bottom(&mut self, ui: &mut Ui, state: &State) {
        let has_doc = self.current.is_some();
        let count = if has_doc {
            self.editor.problems().len()
        } else {
            0
        };
        let cap = (ui.available_height() * 0.43).max(78.);
        let open = self.panel.is_some();
        TopBottomPanel::bottom(if open {
            "script-results"
        } else {
            "script-results-collapsed"
        })
        .resizable(open)
        .default_height(if open { 128. } else { 32. })
        .height_range(if open { 74.0..=cap } else { 32.0..=32.0 })
        .frame(
            Frame::new()
                .fill(ui.visuals().window_fill)
                .inner_margin(Margin::symmetric(6, 2)),
        )
        .show_inside(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                for (kind, label) in [
                    (Panel::Log, "输出".into()),
                    (Panel::Rules, "规则预览".into()),
                    (Panel::Problems, format!("问题 {count}")),
                ] {
                    let active = self.panel == Some(kind);
                    let text = if kind == Panel::Problems && count > 0 {
                        RichText::new(label).color(ui.visuals().error_fg_color)
                    } else {
                        RichText::new(label)
                    };
                    if ui.selectable_label(active, text).clicked() {
                        self.panel = (!active).then_some(kind);
                    }
                }
                if has_doc {
                    let (row, col) = self.editor.position;
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.small(format!("行 {row}  列 {col}"))
                            .on_hover_text("JavaScript · UTF-8 · 空格 2");
                        if ui.available_width() > 155. {
                            ui.weak("JavaScript  UTF-8  空格 2");
                        }
                    });
                }
            });
            if let Some(panel) = self.panel {
                ScrollArea::both()
                    .id_salt("results")
                    .show(ui, |ui| match panel {
                        Panel::Log => {
                            if self.pending {
                                ui.label("正在运行…");
                            } else if !self.notice.is_empty() {
                                ui.label(&self.notice);
                            } else if state.script_report.log.is_empty() {
                                ui.weak("试运行后显示日志和域名预测。");
                            } else {
                                ui.weak(format!(
                                    "上次生成配置 · {:.1} ms",
                                    state.script_report.elapsed.as_secs_f64() * 1000.
                                ));
                                ui.monospace(&state.script_report.log);
                            }
                        }
                        Panel::Rules => {
                            if state.script_report.rules.is_empty() {
                                ui.weak("试运行后显示前 30 条规则。");
                            } else {
                                ui.monospace(&state.script_report.rules);
                            }
                        }
                        Panel::Problems => {
                            if count == 0 {
                                ui.weak(if has_doc {
                                    "当前脚本未发现语法错误"
                                } else {
                                    "未打开脚本"
                                });
                            }
                            let mut jump = None;
                            if has_doc {
                                for p in self.editor.problems() {
                                    if ui
                                        .link(format!(
                                            "{}:{}  {}",
                                            p.row + 1,
                                            p.column + 1,
                                            p.message
                                        ))
                                        .clicked()
                                    {
                                        jump = Some(p.byte);
                                    }
                                }
                            }
                            if let Some(offset) = jump {
                                self.editor.jump(offset);
                            }
                        }
                    });
            }
        });
    }
    pub fn show(&mut self, ui: &mut Ui, state: &State) -> Option<Action> {
        let action = self.toolbar(ui, state);
        if !self.notice.is_empty() && self.panel != Some(Panel::Log) {
            ui.add(
                Label::new(RichText::new(&self.notice).color(ui.visuals().warn_fg_color))
                    .truncate(),
            )
            .on_hover_text(&self.notice);
        }
        if self.docs.is_empty() {
            Frame::new().fill(ui.visuals().window_fill).inner_margin(16).corner_radius(9).show(ui,|ui|{
                ui.set_width(ui.available_width());
                ui.strong("JavaScript 扩展");
                ui.label("订阅合并后依次执行 main(config, profileName)。仅启用可信脚本，它可以读取节点凭据并修改出口。");
                if ui.button("从 Bing / Dola 模板开始").clicked(){self.add(Script::example());}
            });
            return action;
        }
        if self.list {
            self.sidebar(ui);
        }
        CentralPanel::default()
            .frame(Frame::NONE)
            .show_inside(ui, |ui| {
                self.tabs(ui);
                self.metadata(ui);
                self.bottom(ui, state);
                if let Some(i) = self.current {
                    let doc = &mut self.docs[i];
                    self.editor.show(ui, doc.id, &mut doc.script.code);
                } else {
                    ui.colored_label(
                        accent(ui.visuals().dark_mode),
                        "从列表重新打开脚本，关闭标签不会删除修改。",
                    );
                }
            });
        action
    }
}
