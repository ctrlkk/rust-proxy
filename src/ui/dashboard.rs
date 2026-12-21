use super::{Action, App, Page, design::*, service};
use eframe::egui::*;

impl Page {
    fn icon(self) -> Icon {
        match self {
            Self::Apps => Icon::Apps,
            Self::Environment => Icon::Environment,
            Self::Connections => Icon::Connections,
            Self::Logs => Icon::Logs,
            Self::Traffic => Icon::Traffic,
            Self::Home => Icon::Overview,
            Self::Nodes => Icon::Nodes,
            Self::Subscriptions => Icon::Feeds,
            Self::Routing => Icon::Routes,
            Self::Strategy => Icon::Sliders,
            Self::Scripts => Icon::Code,
            Self::Settings => Icon::Settings,
        }
    }
}
impl App {
    fn nav_item(&mut self, ui: &mut Ui, page: Page) {
        let active = self.page == page;
        let height = ((ui.ctx().screen_rect().height() - 150.) / 12.).clamp(29., 34.);
        let (r, response) =
            ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::SelectableLabel, true, active, page.title())
        });
        let d = ui.visuals().dark_mode;
        let color = if active {
            accent(d)
        } else {
            ui.visuals().text_color()
        };
        let p = ui.painter();
        if active || response.hovered() || response.has_focus() {
            p.rect_filled(
                r,
                5,
                if active {
                    tint(d)
                } else {
                    ui.visuals().faint_bg_color
                },
            );
        }
        icon(p, r.left_center() + vec2(16., 0.), page.icon(), color);
        p.text(
            r.left_center() + vec2(34., 0.),
            Align2::LEFT_CENTER,
            page.title(),
            FontId::proportional(14.),
            color,
        );
        if response.clicked() {
            self.page = page;
        }
    }
    pub(super) fn sidebar(&mut self, ctx: &Context) {
        let v = ctx.style().visuals.clone();

        SidePanel::left("nav")
            .exact_width(148.)
            .resizable(false)
            .frame(
                Frame::new()
                    .fill(v.window_fill)
                    .inner_margin(Margin::symmetric(10, 12)),
            )
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 3.;
                let (r, _) =
                    ui.allocate_exact_size(vec2(ui.available_width(), 34.), Sense::hover());
                let c = r.left_center() + vec2(14., 0.);
                ui.painter().rect_filled(
                    Rect::from_center_size(c, Vec2::splat(26.)),
                    6,
                    rgb(0x008474),
                );
                plane(ui.painter(), c, 18., Color32::WHITE);
                ui.painter().text(
                    c + vec2(19., 0.),
                    Align2::LEFT_CENTER,
                    "Rust Proxy",
                    heading(16.),
                    v.strong_text_color(),
                );
                ui.add_space(8.);
                for page in [
                    Page::Home,
                    Page::Nodes,
                    Page::Subscriptions,
                    Page::Routing,
                    Page::Strategy,
                    Page::Scripts,
                    Page::Apps,
                    Page::Environment,
                    Page::Connections,
                    Page::Traffic,
                    Page::Logs,
                ] {
                    if matches!(page, Page::Routing | Page::Apps | Page::Connections) {
                        ui.separator();
                    }
                    self.nav_item(ui, page);
                }
                ui.with_layout(Layout::bottom_up(Align::Min), |ui| {
                    self.nav_item(ui, Page::Settings);
                    ui.separator();
                    if self.page != Page::Home && ui.available_height() > 46. {
                        ui.horizontal(|ui| {
                            ui.add_space(6.);
                            let (r, _) = ui.allocate_exact_size(vec2(10., 20.), Sense::hover());
                            ui.painter()
                                .circle_filled(r.center(), 4., self.status_color(ui));
                            ui.label(RichText::new(self.kernel_status()).size(14.));
                        });
                    }
                });
            });
    }
    fn status_color(&self, ui: &Ui) -> Color32 {
        if self.s.unresponsive {
            ui.visuals().error_fg_color
        } else if self.pending_kernel.is_some() {
            ui.visuals().warn_fg_color
        } else if self.s.running {
            rgb(0x19be8d)
        } else {
            rgb(0x94a3b3)
        }
    }
    pub(super) fn header(&self, ui: &mut Ui) {
        ui.horizontal(|ui| {
            ui.heading(RichText::new(self.page.title()).strong());
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if self.page == Page::Home && self.s.running {
                    let (total, proxy) = {
                        let view = self.s.monitor.lock().unwrap();
                        (view.global.speed, view.proxy_speed)
                    };
                    let proxy = proxy
                        .map(super::activity::rates)
                        .unwrap_or_else(|| "—".into());
                    ui.colored_label(accent(ui.visuals().dark_mode), format!("代理 {proxy}"))
                        .on_hover_text("按活动连接估算，短连接和断开前的流量可能漏计。");
                    ui.separator();
                    ui.label(format!("全部 {}", super::activity::rates(total)));
                }
                if self.page != Page::Home && self.s.tun {
                    badge(ui, "TUN", true);
                }
                if self.page != Page::Home && self.s.system {
                    badge(ui, "系统代理", true);
                }
            });
        });
    }
    pub(super) fn home(&mut self, ui: &mut Ui) {
        let running = self.s.running;
        let prefs = self.s.switches;
        let empty = self.s.profile.source.is_empty();
        Frame::new()
            .fill(rgb(0x123f46))
            .corner_radius(7)
            .inner_margin(Margin::symmetric(18, 14))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.allocate_ui_with_layout(
                    vec2(ui.available_width(), 50.),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(26.), Sense::hover());
                        let dot = if self.s.unresponsive {
                            rgb(0xff9d92)
                        } else if self.pending_kernel.is_some() {
                            rgb(0xffce83)
                        } else if running {
                            rgb(0x65efbd)
                        } else {
                            rgb(0xc2d4d9)
                        };
                        ui.painter()
                            .circle_filled(r.center(), 12., dot.gamma_multiply(0.19));
                        ui.painter().circle_filled(r.center(), 6., dot);
                        ui.allocate_ui_with_layout(
                            vec2(310., 50.),
                            Layout::top_down(Align::Min),
                            |ui| {
                                ui.spacing_mut().item_spacing.y = 3.;
                                ui.label(
                                    RichText::new(format!("内核{}", self.kernel_status()))
                                        .font(heading(20.))
                                        .color(Color32::WHITE),
                                );
                                ui.label(
                                    RichText::new(if empty {
                                        "请先添加订阅".to_owned()
                                    } else {
                                        let n = self.s.profile.network;
                                        format!(
                                            "HTTP / SOCKS5   127.0.0.1:{}{}",
                                            n.port,
                                            if n.lan { "   ·   局域网" } else { "" }
                                        )
                                    })
                                    .size(13.)
                                    .color(rgb(0xb6d9d9)),
                                );
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let label = if empty {
                                "添加订阅"
                            } else if running {
                                "停止内核"
                            } else {
                                "启动内核"
                            };
                            if ui
                                .add(
                                    Button::new(RichText::new(label).color(rgb(0x103b40)))
                                        .fill(if running {
                                            rgb(0xe6f4f3)
                                        } else {
                                            rgb(0x8cebcf)
                                        })
                                        .min_size(vec2(100., 34.)),
                                )
                                .clicked()
                            {
                                if empty {
                                    self.page = Page::Subscriptions;
                                } else {
                                    self.send(Action::Kernel(!running));
                                }
                            }
                        });
                    },
                );
            });
        if prefs.kernel
            && !running
            && self.pending_kernel.is_none()
            && ui.button("取消下次自动启动").clicked()
        {
            self.send(Action::Kernel(false));
        }

        let status = |actual, enabled: bool| {
            if actual {
                "已启用"
            } else if !enabled {
                "已关闭"
            } else if running {
                "未生效"
            } else {
                "等待内核启动"
            }
        };
        ui.columns(2, |cols| {
            if toggle_card(
                &mut cols[0],
                Icon::Monitor,
                "系统代理",
                prefs.system,
                status(self.s.system, prefs.system),
                "停止内核或退出时恢复 Windows 原代理。",
            ) {
                self.send(Action::System(!prefs.system));
            }
            let hint = if self.s.via_service
                || (!running && self.service_status == service::Status::Running)
            {
                "系统服务已就绪，可直接切换 TUN。"
            } else {
                "使用 TUN 需要系统服务或管理员权限。"
            };
            let tun = if running { self.s.tun } else { prefs.tun };
            if toggle_card(
                &mut cols[1],
                Icon::Shield,
                "TUN 虚拟网卡",
                tun,
                if self.s.unresponsive {
                    "未知"
                } else {
                    status(self.s.tun, prefs.tun)
                },
                hint,
            ) {
                self.send(Action::Tun(!tun));
            }
        });
        if self.service_status == service::Status::Legacy {
            ui.horizontal_wrapped(|ui| {
                ui.colored_label(
                    ui.visuals().warn_fg_color,
                    "检测到旧版服务，使用 TUN 前请更新。",
                );
                if ui.link("前往设置").clicked() {
                    self.page = Page::Settings;
                }
            });
        }
        card(ui).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.strong("代理模式");
                for (i, name) in ["规则", "全局", "直连"].into_iter().enumerate() {
                    let selected = self.s.profile.mode == i;
                    if ui.selectable_label(selected, name).clicked() && !selected {
                        if i == 1 {
                            self.group = "GLOBAL".into();
                        }
                        self.send(Action::Mode(i));
                    }
                }
                ui.weak(
                    [
                        "按顺序匹配分流规则",
                        "使用 GLOBAL 组，请确认出口",
                        "经过内核直接访问目标",
                    ][self.s.profile.mode],
                );
            });
        });
        ui.add_space(4.);
        if running {
            card(ui).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    ui.label(RichText::new("节点选择").font(heading(16.)));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.link("全部节点与测速").clicked() {
                            self.page = Page::Nodes;
                        }
                    });
                });
                self.quick_nodes(ui);
            });
        }
        let list = &self.s.profile.subscriptions;
        ui.columns(2, |cols| {
            if shortcut(
                &mut cols[0],
                "主订阅",
                list.first().map_or("添加订阅", |f| &f.name),
                &format!(
                    "启用 {} / {} 份",
                    list.iter().filter(|f| f.enabled).count(),
                    list.len()
                ),
            ) {
                self.page = Page::Subscriptions;
            }
            if shortcut(
                &mut cols[1],
                "分流方案",
                &self.s.profile.routes.active.name,
                &format!("{} 条规则", self.rules.len()),
            ) {
                self.page = Page::Routing;
            }
        });
        if !running {
            ui.weak("下次打开客户端时自动恢复开关状态。");
        }
    }
}

fn shortcut(ui: &mut Ui, title: &str, value: &str, detail: &str) -> bool {
    let r = card(ui)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                ui.weak(title);
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(RichText::new(detail).small().weak());
                });
            });
            ui.set_max_width(ui.available_width() - 24.);
            ui.add(
                Label::new(RichText::new(value).strong().size(15.))
                    .truncate()
                    .selectable(false),
            );
        })
        .response
        .rect;
    let resp = ui.interact(r, ui.id().with(title), Sense::click());
    let color = accent(ui.visuals().dark_mode);
    icon(
        ui.painter(),
        r.right_bottom() - vec2(22., 22.),
        Icon::Arrow,
        color,
    );
    if resp.hovered() || resp.has_focus() {
        ui.painter()
            .rect_stroke(r, CARD_RADIUS, Stroke::new(1., color), StrokeKind::Inside);
    }
    resp.on_hover_text(value).clicked()
}
fn toggle_card(ui: &mut Ui, kind: Icon, title: &str, on: bool, status: &str, hint: &str) -> bool {
    let d = ui.visuals().dark_mode;
    let r = card(ui)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (r, _) = ui.allocate_exact_size(Vec2::splat(24.), Sense::hover());
                ui.painter().rect_filled(r, 4, tint(d));
                icon(ui.painter(), r.center(), kind, accent(d));
                ui.strong(title);
                if !matches!(status, "已关闭" | "已启用") {
                    ui.colored_label(
                        match status {
                            "未生效" | "未知" => ui.visuals().error_fg_color,
                            _ => ui.visuals().weak_text_color(),
                        },
                        status,
                    );
                }
            });
        })
        .response
        .rect;
    let resp = ui.interact(r, ui.id().with(title), Sense::click());
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), on, title));
    paint_switch(ui, resp.id, r.right_center() - vec2(29., 0.), on);
    if resp.hovered() || resp.has_focus() {
        ui.painter().rect_stroke(
            r,
            CARD_RADIUS,
            Stroke::new(1., accent(d)),
            StrokeKind::Inside,
        );
    }
    resp.on_hover_text(format!("{status} · {hint}")).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn toggle_card_click_and_disabled_state() {
        let ctx = Context::default();
        ctx.all_styles_mut(style);
        let pos = pos2(260., 29.);
        let frame = |enabled, pressed: Option<bool>| {
            let mut input = RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(300., 160.))),
                ..Default::default()
            };
            input.events.push(Event::PointerMoved(pos));
            if let Some(pressed) = pressed {
                input.events.push(Event::PointerButton {
                    pos,
                    button: PointerButton::Primary,
                    pressed,
                    modifiers: Modifiers::NONE,
                });
            }
            let mut clicked = false;
            let _ = ctx.run(input, |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    ui.add_enabled_ui(enabled, |ui| {
                        clicked =
                            toggle_card(ui, Icon::Monitor, "系统代理", false, "已关闭", "测试");
                    });
                });
            });
            clicked
        };
        for enabled in [true, false] {
            frame(enabled, None);
            assert!(!frame(enabled, Some(true)));
            assert_eq!(frame(enabled, Some(false)), enabled);
        }
    }
}
