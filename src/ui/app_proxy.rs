use super::design::{accent, card, switch};
use crate::platform::app_proxy::{Change, NAMES, Status, Target, Values};
use eframe::egui::*;
use std::{path::Path, thread::JoinHandle};

const ALL: [Target; 5] = [
    Target::OpenCode,
    Target::Codex,
    Target::ClaudeCode,
    Target::Git,
    Target::User,
];
type Read = Result<Status, String>;
struct Output {
    list: Vec<(Target, Read)>,
    result: Option<(Target, Result<String, String>)>,
}
struct Confirm {
    target: Target,
    kind: Change,
    before: Status,
    after: Values,
}
#[derive(Default)]
struct Address {
    custom: bool,
    value: String,
    extra: String,
}
impl Address {
    fn show(&mut self, ui: &mut Ui, port: u16, running: bool) -> String {
        let local = format!("http://127.0.0.1:{port}");
        ui.horizontal_wrapped(|ui| {
            switch(ui, ui.id().with("custom"), "自定义地址", &mut self.custom);
            if self.custom {
                if self.value.is_empty() {
                    self.value = local.clone();
                }
                ui.add(super::design::input(&mut self.value).desired_width(215.));
            } else {
                ui.strong(&local);
                if !running {
                    ui.colored_label(ui.visuals().warn_fg_color, "内核未启动");
                }
            }
        });
        if self.custom {
            self.value.clone()
        } else {
            local
        }
    }
}
#[derive(Default)]
pub(super) struct Panel {
    data: [Option<Read>; ALL.len()],
    worker: Option<JoinHandle<Output>>,
    confirm: Option<Confirm>,
    notice: [Option<Result<String, String>>; 2],
    addresses: [Address; 2],
}
impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(job) = self.worker.take() {
            let _ = job.join();
        }
    }
}
fn hint(t: Target) -> &'static str {
    match t {
        Target::OpenCode => {
            "更改服务变量会中断当前请求并重新启动 OpenCode 后台服务，不修改 CLI 终端环境。"
        }
        Target::Codex => "桌面版与 CLI 共用 Codex 后端的 .env。请完全退出并重新打开 Codex。",
        Target::ClaudeCode => {
            "仅修改 Claude Code 用户设置中的代理变量。重启 Claude Code CLI 后可用 /status 核对代理。"
        }
        Target::Git => "仅修改 Git 全局 HTTP(S) 配置。SSH、仓库及特定网址的单独配置不变。",
        Target::User => "影响读取代理环境变量的所有新进程。请重开终端及相关软件；系统级变量只读。",
    }
}
fn label(c: Change) -> &'static str {
    match c {
        Change::Apply => "应用",
        Change::Clear => "清除",
        Change::Restore => "恢复原值",
    }
}
impl Panel {
    pub(super) fn dirty(&self) -> bool {
        self.confirm.is_some()
            || self
                .addresses
                .iter()
                .any(|a| a.custom || !a.extra.is_empty())
    }
    pub fn poll(&mut self, ctx: &Context) {
        if let Some(job) = &self.worker {
            if !job.is_finished() {
                ctx.request_repaint_after(std::time::Duration::from_millis(120));
                return;
            }
            match self.worker.take().unwrap().join() {
                Ok(output) => {
                    for (t, data) in output.list {
                        self.data[t as usize] = Some(data);
                    }
                    if let Some((t, msg)) = output.result {
                        self.notice[usize::from(t == Target::User)] = Some(msg);
                    }
                }
                Err(_) => self.notice.fill(Some(Err("读取或修改失败，请刷新".into()))),
            }
        }
    }
    fn start(&mut self, dir: &Path, user: bool, confirm: Option<Confirm>) {
        if self.worker.is_some() {
            return;
        }
        let dir = dir.to_owned();
        self.notice[user as usize] = None;
        self.worker = Some(std::thread::spawn(move || {
            let result = confirm.map(|c| {
                let result = c
                    .target
                    .change(&dir, &c.before, c.kind, &c.after)
                    .map(|_| format!("{} · {}成功", c.target.title(), label(c.kind)))
                    .map_err(|e| format!("{e:#}"));
                (c.target, result)
            });
            let list = ALL
                .into_iter()
                .filter(|&t| (t == Target::User) == user)
                .map(|t| (t, t.status(&dir).map_err(|e| format!("{e:#}"))))
                .collect();
            Output { list, result }
        }));
    }
    pub fn show(&mut self, ui: &mut Ui, user: bool, dir: &Path, port: u16, running: bool) {
        let idx = user as usize;
        if self
            .confirm
            .as_ref()
            .is_some_and(|c| (c.target == Target::User) != user)
        {
            self.confirm = None;
        }
        let first = if user { Target::User } else { Target::OpenCode };
        if self.data[first as usize].is_none() {
            self.start(dir, user, None);
        }
        ScrollArea::vertical().show(ui,|ui|{
            if let Some(c)=self.confirm.take(){
                card(ui).show(ui,|ui|{
                    ui.set_width(ui.available_width());
                    ui.strong(format!("{} · 确认{}",c.target.title(),label(c.kind)));
                    ui.label(hint(c.target));
                    ui.weak(&c.before.location);
                    for &i in c.target.keys(){
                        ui.label(format!("{}　{}  →  {}",c.target.key(i),c.before.values.label(i),c.after.label(i)));
                    }
                    ui.colored_label(ui.visuals().warn_fg_color,"配置会持续生效。关闭内核后，指向该端口的应用可能无法联网。");
                    ui.horizontal(|ui|{
                        if ui.button("确认修改").clicked(){self.start(dir,user,Some(c));}
                        else if !ui.button("取消").clicked(){self.confirm=Some(c);}
                    });
                });
                return;
            }
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(self.worker.is_none(),Button::new("刷新")).clicked(){self.start(dir,user,None);}
                if self.worker.is_some(){ui.spinner();ui.weak("正在处理…");}
                else{ui.weak(if user{"只修改当前用户的四个变量，不改 PATH 或 Windows 系统代理。"}else{"仅修改所选应用，不改用户环境变量、系统代理或 TUN。"});}
            });
            if let Some(msg)=&self.notice[idx]{
                match msg{
                    Ok(s)=>ui.colored_label(accent(ui.visuals().dark_mode),s),
                    Err(e)=>ui.colored_label(ui.visuals().error_fg_color,e),
                };
            }
            let address=self.addresses[idx].show(ui,port,running);
            if user{
                ui.horizontal_wrapped(|ui|{
                    ui.label("追加绕过");
                    ui.add(super::design::input(&mut self.addresses[idx].extra).hint_text("逗号分隔，保留原有 NO_PROXY").desired_width(300.));
                });
            }
            ui.spacing_mut().item_spacing.y=5.;
            for t in ALL.into_iter().filter(|&t|(t==Target::User)==user){
                let Some(data)=&self.data[t as usize]else{continue;};
                card(ui).inner_margin(Margin::symmetric(14,9)).show(ui,|ui|{
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y=4.;
                    let status=match data{
                        Ok(status)=>status,
                        Err(e)=>{ui.strong(t.title());ui.colored_label(ui.visuals().error_fg_color,e);return;}
                    };
                    let old=&status.values;
                    let configured=old.configured(t,&address,&self.addresses[idx].extra);
                    ui.horizontal_wrapped(|ui|{
                        ui.strong(t.title()).on_hover_text(&status.location);
                        ui.add_enabled_ui(self.worker.is_none(),|ui|{
                            for (kind,enabled) in [
                                (Change::Apply,configured.as_ref().is_ok_and(|v|v!=old)),
                                (Change::Clear,old.vars.iter().any(Option::is_some)),
                                (Change::Restore,status.original.is_some()),
                            ]{
                                if ui.add_enabled(enabled,Button::new(label(kind))).clicked(){
                                    let after=match kind{
                                        Change::Clear=>Values::default(),
                                        Change::Apply=>configured.as_ref().unwrap().clone(),
                                        Change::Restore=>status.original.clone().unwrap(),
                                    };
                                    self.confirm=Some(Confirm{target:t,kind,before:status.clone(),after});
                                }
                            }
                        });
                    });
                    if let Err(e)=configured{ui.colored_label(ui.visuals().error_fg_color,e.to_string());}
                    if let Some(machine)=&status.machine{
                        ui.columns(3,|cols|{
                            for (col,heading) in cols.iter_mut().zip(["变量","当前用户","系统级 · 只读"]){col.strong(heading);}
                        });
                        for (i,key) in NAMES.iter().enumerate(){
                            ui.columns(3,|cols|{
                                cols[0].label(*key);
                                cols[1].label(old.label(i));
                                cols[2].label(machine.label(i));
                            });
                        }
                        if machine.vars[..3].iter().any(Option::is_some){
                            ui.colored_label(ui.visuals().warn_fg_color,"系统级仍有代理变量，清除用户变量后可能继承这些值。");
                        }
                    }else{
                        let same=old.vars[0]==old.vars[1];
                        let summary=if same{format!("HTTP / HTTPS   {}",old.label(0))}else{format!("HTTP  {}   HTTPS  {}",old.label(0),old.label(1))};
                        ui.add(Label::new(&summary).truncate()).on_hover_text(&summary);
                        ui.push_id(t.title(),|ui|ui.collapsing("查看配置",|ui|{
                            ui.weak(&status.location);
                            for &i in t.keys(){ui.label(format!("{}   {}",t.key(i),old.label(i)));}
                        }));
                    }
                    ui.weak(hint(t));
                });
            }
            ui.weak("首次修改前备份原值。更换端口后请重新应用；清除配置后，应用仍可能继承其他代理设置。");
        });
    }
}
