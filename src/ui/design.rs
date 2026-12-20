//! Shared colors, controls and resolution-independent artwork.
use eframe::egui::*;

pub fn heading(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("heading".into()))
}

pub fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}
pub fn pair(dark: bool, light: u32, night: u32) -> Color32 {
    rgb(if dark { night } else { light })
}
pub fn accent(dark: bool) -> Color32 {
    pair(dark, 0x007668, 0x63dfc4)
}
pub fn tint(dark: bool) -> Color32 {
    pair(dark, 0xdaf4ed, 0x18433e)
}
pub fn paint_switch(ui: &Ui, id: Id, center: Pos2, on: bool) {
    let t = ui.ctx().animate_bool(id, on);
    let track = if on {
        rgb(0x00977e)
    } else {
        pair(ui.visuals().dark_mode, 0xb4c1cc, 0x526774)
    };
    ui.painter()
        .rect_filled(Rect::from_center_size(center, vec2(36., 20.)), 10, track);
    ui.painter()
        .circle_filled(center + vec2(16. * t - 8., 0.), 7.5, Color32::WHITE);
}

pub fn switch(ui: &mut Ui, id: Id, label: &str, on: &mut bool) -> Response {
    let text = ui.painter().layout_no_wrap(
        label.to_owned(),
        TextStyle::Button.resolve(ui.style()),
        ui.visuals().text_color(),
    );
    let (_, rect) = ui.allocate_space(vec2(43. + text.size().x, ui.spacing().interact_size.y));
    let mut resp = ui.interact(rect, id, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    resp.widget_info(|| WidgetInfo::selected(WidgetType::Checkbox, ui.is_enabled(), *on, label));
    let center = rect.left_center() + vec2(18., 0.);
    paint_switch(ui, id, center, *on);
    if resp.has_focus() || resp.hovered() {
        ui.painter().rect_stroke(
            Rect::from_center_size(center, vec2(40., 24.)),
            12,
            ui.visuals().selection.stroke,
            StrokeKind::Inside,
        );
    }
    ui.painter().galley(
        rect.left_center() + vec2(43., -text.size().y / 2.),
        text,
        ui.visuals().text_color(),
    );
    resp
}
pub fn style(s: &mut Style) {
    s.spacing.item_spacing = vec2(10., 8.);
    s.spacing.button_padding = vec2(10., 4.);
    s.spacing.interact_size.y = 28.;
    s.spacing.combo_width = 145.;
    s.spacing.scroll = style::ScrollStyle::floating();
    s.spacing.scroll.floating_allocated_width = 6.;
    s.interaction.selectable_labels = true;
    let v = &mut s.visuals;
    let d = v.dark_mode;
    let ink = pair(d, 0x243545, 0xe1eeee);
    let line = pair(d, 0xdfe7eb, 0x30414b);
    v.panel_fill = pair(d, 0xf3f6f9, 0x101920);
    v.window_fill = pair(d, 0xffffff, 0x19262f);
    v.extreme_bg_color = pair(d, 0xf6f9fb, 0x111c23);
    v.faint_bg_color = pair(d, 0xf1f6f8, 0x21323c);
    v.selection.bg_fill = tint(d);
    v.selection.stroke = Stroke::new(1., accent(d));
    v.text_cursor.stroke = Stroke::new(1.2, accent(d));
    v.hyperlink_color = accent(d);
    v.error_fg_color = pair(d, 0xc33e46, 0xff9295);
    v.warn_fg_color = pair(d, 0x99540c, 0xffc880);
    v.interact_cursor = Some(CursorIcon::PointingHand);
    for (w, bg, fg, border) in [
        (&mut v.widgets.noninteractive, v.window_fill, ink, line),
        (
            &mut v.widgets.inactive,
            pair(d, 0xebf1f5, 0x293b46),
            ink,
            line,
        ),
        (&mut v.widgets.hovered, tint(d), accent(d), accent(d)),
        (
            &mut v.widgets.active,
            tint(d),
            pair(d, 0x112c38, 0xf3fafb),
            accent(d),
        ),
        (&mut v.widgets.open, tint(d), accent(d), line),
    ] {
        w.bg_fill = bg;
        w.weak_bg_fill = bg;
        w.fg_stroke = Stroke::new(1.5, fg);
        w.bg_stroke = Stroke::new(1., border);
        w.corner_radius = 5.into();
        w.expansion = 0.;
    }
    v.window_stroke = Stroke::new(1., line);
    for (kind, size) in [
        (TextStyle::Body, 14.),
        (TextStyle::Button, 14.),
        (TextStyle::Small, 13.),
        (TextStyle::Heading, 18.),
    ] {
        s.text_styles.insert(kind, FontId::proportional(size));
    }
}
/// Keep the caret clear of the frame, including for CJK fallback glyphs.
pub fn input(value: &mut String) -> TextEdit<'_> {
    TextEdit::singleline(value)
        .margin(Margin::symmetric(8, 5))
        .min_size(vec2(0., 30.))
        .vertical_align(Align::Center)
}
pub const CARD_RADIUS: u8 = 6;
#[test]
fn input_centers_text_clear_of_frame() {
    let ctx = Context::default();
    ctx.all_styles_mut(style);
    let mut text = "国内直连 (2)".to_owned();
    let _ = ctx.run(RawInput::default(), |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            let field = input(&mut text).desired_width(162.).show(ui);
            // egui 0.31 returns the inner text area as response.rect.
            let rect = field.response.interact_rect;
            let glyphs = Rect::from_min_size(field.galley_pos, field.galley.size());
            assert!(rect.height() >= 30.);
            assert!((rect.center().y - glyphs.center().y).abs() < 1.);
            assert!(glyphs.top() - rect.top() >= 4. && glyphs.left() - rect.left() >= 7.);
        });
    });
}
pub fn card(ui: &Ui) -> Frame {
    Frame::new()
        .fill(ui.visuals().window_fill)
        .stroke(ui.visuals().window_stroke)
        .corner_radius(CARD_RADIUS)
        .inner_margin(Margin::symmetric(14, 11))
}
pub fn primary(label: &str) -> Button<'_> {
    Button::new(RichText::new(label).strong().color(Color32::WHITE))
        .fill(rgb(0x008474))
        .corner_radius(5)
        .min_size(vec2(88., 29.))
}
pub fn badge(ui: &mut Ui, label: &str, active: bool) {
    let v = ui.visuals();
    let (bg, fg) = if active {
        (tint(v.dark_mode), accent(v.dark_mode))
    } else {
        (v.faint_bg_color, v.weak_text_color())
    };
    Frame::new()
        .fill(bg)
        .inner_margin(Margin::symmetric(6, 1))
        .corner_radius(4)
        .show(ui, |ui| {
            ui.label(RichText::new(label).size(13.).color(fg));
        });
}
pub fn plane(p: &Painter, c: Pos2, size: f32, color: Color32) {
    let pt = |x, y| c + vec2(x, y) * size;
    for tri in [
        [pt(-0.51, -0.09), pt(0.48, -0.46), pt(-0.16, 0.08)],
        [pt(-0.08, 0.16), pt(0.48, -0.46), pt(0.18, 0.49)],
    ] {
        p.add(Shape::convex_polygon(tri.into(), color, Stroke::NONE));
    }
}
pub fn app_icon() -> IconData {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64 {
        for x in 0..64 {
            let pt = vec2(x as f32 - 31.5, y as f32 - 31.5);
            let corner = (pt.abs() - Vec2::splat(15.)).max(Vec2::ZERO);
            let color = if corner.length() > 17. {
                Color32::TRANSPARENT
            } else if plane_pixel(pt / 43.) {
                Color32::WHITE
            } else {
                rgb(0x008474)
            };
            rgba.extend_from_slice(&color.to_array());
        }
    }
    IconData {
        rgba,
        width: 64,
        height: 64,
    }
}
fn plane_pixel(pt: Vec2) -> bool {
    let tip = vec2(0.48, -0.46);
    [
        (vec2(-0.51, -0.09), vec2(-0.16, 0.08)),
        (vec2(-0.08, 0.16), vec2(0.18, 0.49)),
    ]
    .into_iter()
    .any(|(a, b)| {
        let cross = |a: Vec2, b: Vec2| (b - a).rot90().dot(pt - a);
        let sides = [cross(a, b), cross(b, tip), cross(tip, a)];
        sides.iter().all(|v| *v >= 0.) || sides.iter().all(|v| *v <= 0.)
    })
}
pub enum Icon {
    Apps,
    Environment,
    Connections,
    Logs,
    Traffic,
    Overview,
    Nodes,
    Feeds,
    Routes,
    Settings,
    Sliders,
    Code,
    Monitor,
    Shield,
    Arrow,
}
pub fn icon(p: &Painter, c: Pos2, kind: Icon, color: Color32) {
    let pt = |x, y| c + vec2(x, y);
    let s = Stroke::new(1.65, color);
    let path = |points: &[(f32, f32)]| {
        p.add(Shape::line(
            points.iter().map(|&(x, y)| pt(x, y)).collect(),
            s,
        ));
    };
    let circle = |x, y, r| {
        p.circle_stroke(pt(x, y), r, s);
    };
    let rect = |x, y, w, h| {
        p.rect_stroke(
            Rect::from_center_size(pt(x, y), vec2(w, h)),
            2,
            s,
            StrokeKind::Middle,
        );
    };
    match kind {
        Icon::Apps => {
            rect(0., 0., 17., 15.);
            path(&[(-8., -3.), (8., -3.)]);
            path(&[(-4., 1.), (-1., 3.), (-4., 5.)]);
            path(&[(1., 5.), (5., 5.)]);
        }
        Icon::Environment => {
            path(&[(-4., -8.), (-7., -8.), (-7., 8.), (-4., 8.)]);
            path(&[(4., -8.), (7., -8.), (7., 8.), (4., 8.)]);
            path(&[(-3., -3.), (3., 3.)]);
            path(&[(3., -3.), (-3., 3.)]);
        }
        Icon::Connections => {
            path(&[(-8., -4.), (8., -4.), (4., -8.)]);
            path(&[(8., 4.), (-8., 4.), (-4., 8.)]);
        }
        Icon::Traffic => path(&[
            (-9., 1.),
            (-5., 1.),
            (-2., -7.),
            (2., 7.),
            (5., -1.),
            (9., -1.),
        ]),
        Icon::Logs => {
            rect(0., 0., 15., 17.);
            for y in [-4., 0., 4.] {
                path(&[(-4., y), (4., y)]);
            }
        }
        Icon::Overview => {
            for x in [-5., 5.] {
                for y in [-5., 5.] {
                    rect(x, y, 6.5, 6.5)
                }
            }
        }
        Icon::Nodes => {
            path(&[(-5., 4.), (-1., -4.)]);
            path(&[(1., -4.), (5., 4.)]);
            path(&[(-4., 6.), (4., 6.)]);
            for (x, y) in [(0., -6.), (-6., 6.), (6., 6.)] {
                circle(x, y, 2.5)
            }
        }
        Icon::Feeds => {
            for r in [9., 15.] {
                p.add(Shape::line(
                    (0..=20)
                        .map(|i| {
                            let a = i as f32 * std::f32::consts::FRAC_PI_2 / 20.;
                            pt(-7. + r * a.cos(), 7. - r * a.sin())
                        })
                        .collect(),
                    s,
                ));
            }
            p.circle_filled(pt(-6., 6.), 2., color);
        }
        Icon::Routes => {
            path(&[(0., 9.), (0., -3.), (-5., -7.), (-8., -7.)]);
            path(&[(0., 3.), (8., -5.)]);
            path(&[(2., -5.), (8., -5.), (8., 1.)]);
            path(&[(-4., -10.), (-8., -7.), (-5., -3.)]);
        }
        Icon::Settings => {
            circle(0., 0., 3.);
            circle(0., 0., 7.);
            for i in 0..8 {
                let v = Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4);
                p.line_segment([c + v * 7., c + v * 9.], Stroke::new(2.6, color));
            }
        }
        Icon::Sliders => {
            for (x, y) in [(-3., -6.), (4., 0.), (-2., 6.)] {
                path(&[(-9., y), (x - 2., y)]);
                circle(x, y, 2.);
                path(&[(x + 2., y), (9., y)])
            }
        }
        Icon::Code => {
            path(&[(-5., -5.), (-10., 0.), (-5., 5.)]);
            path(&[(5., -5.), (10., 0.), (5., 5.)]);
            path(&[(2., -8.), (-2., 8.)]);
        }
        Icon::Monitor => {
            rect(0., -2., 18., 13.);
            path(&[(0., 5.), (0., 8.)]);
            path(&[(-5., 8.), (5., 8.)]);
        }
        Icon::Shield => {
            path(&[
                (0., -9.),
                (8., -6.),
                (7., 3.),
                (4., 7.),
                (0., 9.),
                (-4., 7.),
                (-7., 3.),
                (-8., -6.),
                (0., -9.),
            ]);
            path(&[(-3., 0.), (-1., 2.), (3., -2.)]);
        }
        Icon::Arrow => path(&[(-2., -5.), (3., 0.), (-2., 5.)]),
    }
}
