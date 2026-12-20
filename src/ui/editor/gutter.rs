use super::{byte, highlight::Syntax};
use crate::ui::design::{accent, pair};
use eframe::egui::{self, text::CCursor, text_edit::TextEditOutput, *};

pub(super) fn paint(
    ui: &Ui,
    outer: Rect,
    code: Rect,
    out: &TextEditOutput,
    syntax: &Syntax,
) -> (usize, usize) {
    let g = &out.galley;
    let origin = out.galley_pos;
    let selection = out.state.cursor.char_range().unwrap_or_default();
    let cursor = g.from_ccursor(selection.primary);
    let row = cursor.rcursor.row;
    let d = ui.visuals().dark_mode;
    let paint = ui.painter_at(outer);
    let layer = ui.painter_at(code);
    let muted = pair(d, 0x748593, 0x899faa);
    let gutter = Rect::from_min_max(outer.min, pos2(code.left(), outer.bottom()));
    paint.rect_filled(gutter, 0, ui.visuals().faint_bg_color);
    let top = outer.top() - origin.y;
    let first = g.rows.partition_point(|r| r.rect.bottom() < top);
    for (i, line) in g.rows.iter().enumerate().skip(first) {
        let y = origin.y + line.rect.center().y;
        if y > outer.bottom() + line.height() {
            break;
        }
        if i == row {
            let rect = Rect::from_center_size(
                pos2(outer.center().x, y),
                vec2(outer.width(), line.height()),
            );
            paint.rect_filled(rect, 0, accent(d).gamma_multiply(0.09));
        }
        paint.text(
            pos2(gutter.right() - 9., y),
            Align2::RIGHT_CENTER,
            (i + 1).to_string(),
            FontId::monospace(12.),
            if row == i { accent(d) } else { muted },
        );
    }
    let text = g.text();
    let caret = byte(text, selection.primary.index);
    let pos = |idx: usize| {
        g.pos_from_ccursor(CCursor::new(text[..idx].chars().count()))
            .translate(origin.to_vec2())
    };
    if let Some((a, b)) = [Some(caret), caret.checked_sub(1)]
        .into_iter()
        .flatten()
        .find_map(|k| syntax.pairs.get(&k).map(|v| (k, *v)))
    {
        for idx in [a, b] {
            let rect = pos(idx).union(pos(idx + 1));
            layer.rect_stroke(rect, 2, Stroke::new(1., accent(d)), StrokeKind::Inside);
        }
    }
    if !out.response.has_focus() {
        let [from, to] = selection.sorted();
        if from.index < to.index {
            let start = g.pos_from_ccursor(from).min + origin.to_vec2();
            let end = g.pos_from_ccursor(to).max + origin.to_vec2();
            if start.y < end.y && end.y - start.y < 30. {
                layer.rect_filled(
                    Rect::from_min_max(start, end),
                    2,
                    Color32::from_rgba_unmultiplied(245, 170, 38, 85),
                );
            }
        }
    }
    let error = ui.visuals().error_fg_color;
    for problem in &syntax.problems {
        if let Some(line) = g.rows.get(problem.row) {
            let y = origin.y + line.rect.center().y;
            if y < outer.top() || y > outer.bottom() {
                continue;
            }
            paint.circle_filled(pos2(gutter.left() + 6., y), 3., error);
            let x =
                origin.x + line.x_offset(problem.column.min(line.char_count_excluding_newline()));
            layer.line_segment(
                [pos2(x, y + 8.), pos2(x + 9., y + 8.)],
                egui::Stroke::new(2., error),
            );
        }
    }
    (row + 1, cursor.rcursor.column + 1)
}
