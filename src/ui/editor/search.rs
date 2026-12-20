use super::{byte, select};
use eframe::egui::{Key, Ui, text::CCursorRange};

#[derive(Default)]
pub(super) struct Search {
    pub open: bool,
    pub replace: bool,
    pub focus: bool,
    pub query: String,
    replacement: String,
}
impl Search {
    pub fn show(
        &mut self,
        ui: &mut Ui,
        text: &mut String,
        cursor: CCursorRange,
    ) -> Option<CCursorRange> {
        let mut result = None;
        let [a, b] = cursor.sorted();
        let start = byte(text, a.index);
        let end = byte(text, b.index);
        let short = ui.available_width() < 500.;
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 5.;
            ui.spacing_mut().button_padding.x = 5.;
            let w = (ui.available_width() - if short { 216. } else { 288. }).clamp(60., 300.);
            let field = ui.add(
                crate::ui::design::input(&mut self.query)
                    .desired_width(w)
                    .hint_text("查找 · 区分大小写"),
            );
            if std::mem::take(&mut self.focus) {
                field.request_focus();
            }
            let enter = field.lost_focus() && ui.input(|i| i.key_pressed(Key::Enter));
            if enter {
                field.request_focus();
            }
            let count = if self.query.is_empty() {
                0
            } else {
                text.matches(&self.query).count()
            };
            ui.small(format!("{count} 处"));
            let prev = ui
                .small_button(if short { "↑" } else { "上一个" })
                .on_hover_text("上一个 · Shift+Enter")
                .clicked();
            let next = ui
                .small_button(if short { "↓" } else { "下一个" })
                .on_hover_text("下一个 · Enter")
                .clicked();
            if count > 0 && (enter || prev || next || field.changed()) {
                result = find(
                    text,
                    &self.query,
                    if field.changed() { start } else { end },
                    start,
                    prev || (enter && ui.input(|i| i.modifiers.shift)),
                );
            }
            if ui
                .small_button(if self.replace { "收起" } else { "替换" })
                .clicked()
            {
                self.replace = !self.replace;
            }
            if ui.small_button("×").clicked() {
                self.open = false;
            }
        });
        if self.replace {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 5.;
                ui.spacing_mut().button_padding.x = 6.;
                let w = (ui.available_width() - 172.).clamp(62., 300.);
                ui.add(
                    crate::ui::design::input(&mut self.replacement)
                        .desired_width(w)
                        .hint_text("替换为"),
                );
                if ui.button("替换").clicked() && !self.query.is_empty() {
                    let mut from = end;
                    if text[start..end] == self.query {
                        text.replace_range(start..end, &self.replacement);
                        from = start + self.replacement.len();
                    }
                    result = find(text, &self.query, from, start, false).or_else(|| {
                        let i = text[..from].chars().count();
                        Some(select(i, i))
                    });
                }
                if ui.button("全部替换").clicked() && !self.query.is_empty() {
                    if replace_all(text, &self.query, &self.replacement) {
                        result = Some(select(0, 0));
                    } else {
                        ui.colored_label(ui.visuals().error_fg_color, "超过 256 KiB");
                    }
                }
            });
        }
        result
    }
}
fn replace_all(text: &mut String, query: &str, replacement: &str) -> bool {
    if query.is_empty() {
        return false;
    }
    let count = text.matches(query).count();
    let size =
        (text.len() - count * query.len()).saturating_add(count.saturating_mul(replacement.len()));
    if size > 256 * 1024 {
        return false;
    }
    *text = text.replace(query, replacement);
    true
}
#[test]
fn bounded_unicode_replace() {
    let mut text = "一二一".to_owned();
    assert!(replace_all(&mut text, "一", "😃"));
    assert_eq!(text, "😃二😃");
    assert!(!replace_all(&mut text, "😃", &"a".repeat(140000)));
    assert_eq!(text, "😃二😃");
}
fn find(
    text: &str,
    query: &str,
    from: usize,
    before: usize,
    reverse: bool,
) -> Option<CCursorRange> {
    let pos = if reverse {
        text[..before].rfind(query).or_else(|| text.rfind(query))
    } else {
        text[from..]
            .find(query)
            .map(|i| from + i)
            .or_else(|| text.find(query))
    }?;
    let i = text[..pos].chars().count();
    Some(select(i, i + query.chars().count()))
}
#[test]
fn wrapping_unicode() {
    let text = "一😃二😃";
    assert_eq!(
        find(text, "😃", text.len(), 0, false)
            .unwrap()
            .primary
            .index,
        2
    );
    assert_eq!(find(text, "😃", 0, 0, true).unwrap().primary.index, 4);
}
