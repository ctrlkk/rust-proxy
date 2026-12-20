//! One active syntax tree; per-document selection, scroll and undo live in egui.
mod diagnostics;
mod gutter;
mod highlight;
mod search;
mod shortcuts;
#[cfg(test)]
mod tests;
mod theme;

use eframe::egui::{
    text::{CCursor, CCursorRange},
    text_edit::TextEditState,
    *,
};
use highlight::Syntax;
use search::Search;

fn byte(text: &str, offset: usize) -> usize {
    text.char_indices()
        .nth(offset)
        .map_or(text.len(), |(i, _)| i)
}
fn select(a: usize, b: usize) -> CCursorRange {
    CCursorRange::two(CCursor::new(a), CCursor::new(b))
}

#[derive(Default)]
pub(super) struct CodeEditor {
    syntax: Syntax,
    search: Search,
    jump: Option<usize>,
    pub position: (usize, usize),
}

impl CodeEditor {
    pub fn problems(&self) -> &[diagnostics::Problem] {
        &self.syntax.problems
    }
    pub fn jump(&mut self, byte: usize) {
        self.jump = Some(byte);
    }
    pub fn search(&mut self, replace: bool) {
        self.search.open = true;
        self.search.replace = replace;
        self.search.focus = true;
    }
    pub fn reset_view(&mut self) {
        self.jump = None;
        self.search.open = false;
    }
    pub fn show(&mut self, ui: &mut Ui, doc: u64, code: &mut String) {
        let id = Id::new(("javascript", doc));
        let mut state = TextEditState::load(ui.ctx(), id).unwrap_or_default();
        let focused = ui.is_enabled() && ui.memory(|m| m.has_focus(id));
        let current = state.cursor.char_range().unwrap_or_default();
        if ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::F)) {
            self.search(false);
        }
        if ui.is_enabled() && ui.input_mut(|i| i.consume_key(Modifiers::COMMAND, Key::H)) {
            self.search(true);
        }
        if self.search.open && ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape)) {
            self.search.open = false;
            ui.memory_mut(|m| m.request_focus(id));
        }
        let old = if self.search.open || focused && ui.input(|i| !i.events.is_empty()) {
            Some(code.clone())
        } else {
            None
        };
        let mut change = None;
        if self.search.open {
            change = self.search.show(ui, code, current);
        }
        if focused && change.is_none() {
            change = shortcuts::handle(ui, code, current);
        }
        if let Some(offset) = self.jump.take() {
            let n = code[..code.floor_char_boundary(offset.min(code.len()))]
                .chars()
                .count();
            change = Some(select(n, n));
            ui.memory_mut(|m| m.request_focus(id));
        }
        if let Some(range) = change {
            if let Some(original) = old
                && original != *code
            {
                let mut undo = state.undoer();
                undo.add_undo(&(current, original));
                undo.add_undo(&(range, code.clone()));
                state.set_undoer(undo);
            }
            state.cursor.set_char_range(Some(range));
            state.store(ui.ctx(), id);
        }
        let size = ui.available_size().max(vec2(100., 40.));
        let (outer, _) = ui.allocate_exact_size(size, Sense::hover());
        ui.painter()
            .rect_filled(outer, 5, ui.visuals().extreme_bg_color);
        let mut viewport = outer;
        viewport.min.x += if code.len() > 9999 { 62. } else { 48. };
        let mut body = ui.new_child(
            UiBuilder::new()
                .max_rect(viewport)
                .layout(Layout::top_down(Align::Min)),
        );
        body.set_clip_rect(viewport.intersect(ui.clip_rect()));
        let area = ScrollArea::both()
            .auto_shrink([false, false])
            .id_salt(("code", doc))
            .show(&mut body, |ui| {
                let mut layouter = |ui: &Ui, s: &str, _: f32| {
                    let job = self.syntax.layout(s, ui.visuals().dark_mode);
                    ui.fonts(|fonts| fonts.layout_job(job))
                };
                let out = TextEdit::multiline(code)
                    .id(id)
                    .code_editor()
                    .cursor_at_end(false)
                    .frame(false)
                    .margin(6)
                    .min_size(viewport.size() - vec2(12., 12.))
                    .desired_width(viewport.width() - 12.)
                    .desired_rows(1)
                    .layouter(&mut layouter)
                    .show(ui);
                if let Some(range) = change {
                    let rect = out
                        .galley
                        .pos_from_ccursor(range.primary)
                        .translate(out.galley_pos.to_vec2());
                    ui.scroll_to_rect(rect.expand(6.), None);
                }
                out
            });
        self.position = gutter::paint(ui, outer, area.inner_rect, &area.inner, &self.syntax);
    }
}
