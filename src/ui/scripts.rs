use crate::{
    engine::{Action, State},
    scripts::Script,
};
use eframe::egui;

pub struct Editor {
    list: Vec<Script>,
    current: usize,
    hosts: String,
}
impl Editor {
    pub fn new(saved: &[Script]) -> Self {
        Self {
            list: saved.to_vec(),
            current: 0,
            hosts: "bing.com, bing.com.cn, cn.bing.com, dola.com".into(),
        }
    }
    pub fn show(&mut self, ui: &mut egui::Ui, state: &State) -> Option<Action> {
        let mut action = None;
        egui::ScrollArea::vertical().show(ui,|ui|{
            ui.label("订阅合并后按顺序执行 main(config, profileName)。仅使用可信脚本，它可读取节点凭据并修改出口。");
            if !state.profile.routes.active.follow{
                ui.colored_label(ui.visuals().warn_fg_color,"当前分流方案会替换订阅规则，脚本写入的 rules 不会生效。请切换到「跟随订阅」。");
            }else if state.profile.mode!=0{
                ui.colored_label(ui.visuals().warn_fg_color,"当前为全局或直连模式。切换到规则模式后才按规则分流。");
            }
            ui.horizontal_wrapped(|ui|{
                if ui.add_enabled(self.list.len()<32,egui::Button::new("添加 Bing / Dola 模板")).clicked(){
                    self.current=self.list.len();
                    self.list.push(Script::example());
                }
                if ui.add_enabled(self.list.len()<32,egui::Button::new("新建脚本")).clicked(){
                    self.current=self.list.len();
                    self.list.push(Script{enabled:true,name:format!("脚本 {}",self.current+1),code:"function main(config, profileName) {\n  return config;\n}".into()});
                }
                if ui.button("撤销修改").clicked(){*self=Self::new(&state.profile.scripts);}
                if self.list!=state.profile.scripts{ui.strong("未保存");}
            });
            ui.horizontal_wrapped(|ui|{
                for (i,s) in self.list.iter().enumerate(){
                    let label=format!("{}. {}{}",i+1,if s.enabled{""}else{"[停用] "},s.name);
                    ui.selectable_value(&mut self.current,i,label);
                }
            });
            if !self.list.is_empty(){
                let i=self.current;
                ui.horizontal_wrapped(|ui|{
                    ui.checkbox(&mut self.list[i].enabled,"启用");
                    ui.text_edit_singleline(&mut self.list[i].name);
                    if ui.add_enabled(i>0,egui::Button::new("上移")).clicked(){self.list.swap(i,i-1);self.current-=1;}
                    if ui.add_enabled(i+1<self.list.len(),egui::Button::new("下移")).clicked(){self.list.swap(i,i+1);self.current+=1;}
                    if ui.button("复制代码").clicked(){ui.ctx().copy_text(self.list[i].code.clone());}
                    if ui.button("删除").clicked(){self.list.remove(i);self.current=i.saturating_sub(1);}
                });
                if let Some(s)=self.list.get_mut(self.current){
                    egui::ScrollArea::both().id_salt(("js",self.current)).max_height((ui.available_height()-155.).clamp(160.,390.)).show(ui,|ui|{
                        ui.add(egui::TextEdit::multiline(&mut s.code).code_editor().desired_rows(12).desired_width(ui.available_width()));
                    });
                }
            }
            ui.separator();
            if let Some(feed)=state.profile.subscriptions.first(){
                ui.horizontal_wrapped(|ui|{
                    ui.label("测试域名 · TCP 443");
                    ui.add(egui::TextEdit::singleline(&mut self.hosts).desired_width(350.).hint_text("最多 8 个，用逗号分隔"));
                });
                ui.horizontal_wrapped(|ui|{
                    ui.label(format!("主订阅：{}",feed.name));
                    if ui.button("试运行").clicked(){action=Some(Action::Scripts(self.list.clone(),true,self.hosts.clone()));}
                    if ui.button(if state.running{"应用并热重载"}else{"校验并保存"}).clicked(){action=Some(Action::Scripts(self.list.clone(),false,self.hosts.clone()));}
                });
            }else{ui.label("请先添加订阅，再试运行或保存。");}
            if !state.script_report.is_empty(){
                ui.strong("上次运行结果 · 日志与生成的前 30 条规则");
                ui.monospace(&state.script_report);
            }
        });
        action
    }
}
