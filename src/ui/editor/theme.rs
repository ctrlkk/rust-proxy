use crate::ui::design::pair;
use eframe::egui::Color32;

pub(super) fn color(name: &str, dark: bool) -> Color32 {
    let (day, night) = match name {
        "keyword" => (0x8638ac, 0xce96ff),
        "operator" | "punctuation.special" => (0x914068, 0xef93b6),
        "function" | "function.builtin" | "function.method" => (0x175bb5, 0x83bcff),
        "constant" | "constant.builtin" | "number" => (0xa34c09, 0xffb375),
        "constructor" | "variable.builtin" => (0x9b3825, 0xff9585),
        "string" | "string.special" => (0x057552, 0x86d9b2),
        "comment" => (0x687985, 0x8ba1b1),
        "property" => (0x026a8b, 0x77d4e7),
        _ => (0x243545, 0xe2eaf2),
    };
    pair(dark, day, night)
}
