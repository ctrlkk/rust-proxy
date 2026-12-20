use super::{
    diagnostics::{self, Problem},
    theme,
};
use eframe::egui::{FontId, TextFormat, text::LayoutJob};
use std::{collections::HashMap, ops::Range};
use tree_sitter::{InputEdit, Parser, Point, Query, QueryCursor, StreamingIterator, Tree};

pub(super) struct Syntax {
    parser: Parser,
    query: Query,
    tree: Option<Tree>,
    source: String,
    spans: Vec<(Range<usize>, u32)>,
    pub pairs: HashMap<usize, usize>,
    pub problems: Vec<Problem>,
}
impl Default for Syntax {
    fn default() -> Self {
        let lang = tree_sitter_javascript::LANGUAGE.into();
        let mut parser = Parser::new();
        parser
            .set_language(&lang)
            .expect("embedded JavaScript grammar");
        Self {
            parser,
            query: Query::new(&lang, tree_sitter_javascript::HIGHLIGHT_QUERY)
                .expect("bundled JS query"),
            tree: None,
            source: String::new(),
            spans: Vec::new(),
            pairs: HashMap::new(),
            problems: Vec::new(),
        }
    }
}

fn point(prefix: &str) -> Point {
    Point::new(
        prefix.bytes().filter(|&b| b == b'\n').count(),
        prefix.rsplit('\n').next().unwrap_or("").len(),
    )
}

// Tree-sitter columns are bytes, egui caret offsets are Unicode scalar values.
fn change(old: &str, new: &str) -> InputEdit {
    let start = old
        .chars()
        .zip(new.chars())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let suffix = old[start..]
        .chars()
        .rev()
        .zip(new[start..].chars().rev())
        .take_while(|(a, b)| a == b)
        .map(|(a, _)| a.len_utf8())
        .sum::<usize>();
    let a = old.len() - suffix;
    let b = new.len() - suffix;
    InputEdit {
        start_byte: start,
        old_end_byte: a,
        new_end_byte: b,
        start_position: point(&old[..start]),
        old_end_position: point(&old[..a]),
        new_end_position: point(&new[..b]),
    }
}

impl Syntax {
    pub fn update(&mut self, source: &str) {
        if self.tree.is_some() && self.source == source {
            return;
        }
        self.spans.clear();
        self.pairs.clear();
        self.problems.clear();
        if source.len() > 256 * 1024 {
            self.tree = None;
            self.source.clear();
            self.problems.push(Problem {
                row: 0,
                column: 0,
                byte: 0,
                message: "脚本超过 256 KiB，已暂停解析".into(),
            });
            return;
        }
        if let Some(old) = &mut self.tree {
            old.edit(&change(&self.source, source));
        }
        self.tree = self.parser.parse(source, self.tree.as_ref());
        self.source = source.to_owned();
        let Some(tree) = &self.tree else {
            return;
        };
        self.problems = diagnostics::collect(tree, source);
        let mut cursor = QueryCursor::new();
        let mut matches = cursor.captures(&self.query, tree.root_node(), source.as_bytes());
        let mut stack = Vec::new();
        let names = self.query.capture_names();
        while let Some((m, i)) = matches.next() {
            let cap = m.captures[*i];
            let range = cap.node.byte_range();
            if range.is_empty() {
                continue;
            }
            let name = names[cap.index as usize];
            if matches!(name, "punctuation.bracket" | "punctuation.special") {
                let pos = range.end - 1;
                match source.as_bytes()[pos] {
                    b'(' => stack.push((pos, b')')),
                    b'{' => stack.push((pos, b'}')),
                    b'[' => stack.push((pos, b']')),
                    close => {
                        if let Some(&(open, expected)) = stack.last()
                            && close == expected
                        {
                            stack.pop();
                            self.pairs.insert(open, pos);
                            self.pairs.insert(pos, open);
                        }
                    }
                }
            }
            if name == "embedded" {
                continue;
            }
            if let Some((last, kind)) = self.spans.last_mut()
                && *last == range
            {
                *kind = cap.index;
            } else {
                self.spans.push((range, cap.index));
            }
        }
    }

    pub fn layout(&mut self, source: &str, dark: bool) -> LayoutJob {
        self.update(source);
        let mut job = LayoutJob::default();
        let names = self.query.capture_names();
        let mut pos = 0;
        let mut append = |text: &str, name: &str| {
            job.append(
                text,
                0.,
                TextFormat {
                    font_id: FontId::monospace(14.),
                    line_height: Some(21.),
                    color: theme::color(name, dark),
                    ..Default::default()
                },
            );
        };
        // Captures are ordered by start byte. Keep an enclosing string intact
        // when its query also emits nested template substitutions.
        for (range, kind) in &self.spans {
            if range.start < pos {
                continue;
            }
            if pos < range.start {
                append(&source[pos..range.start], "");
            }
            append(&source[range.clone()], names[*kind as usize]);
            pos = range.end;
        }
        if pos < source.len() || source.is_empty() {
            append(&source[pos..], "");
        }
        job
    }
}

#[test]
fn incremental_unicode_and_errors() {
    let mut syntax = Syntax::default();
    for s in [
        "function main(a) {return '中文😃';}",
        "function main(a) {\nreturn '中文🌏';}",
        "function main(a) {",
        "const a = '[('; // }\nfoo([])",
    ] {
        let job = syntax.layout(s, false);
        assert_eq!(job.text, s);
        assert!(job.sections.len() > 1);
        assert_eq!(
            syntax.tree.as_ref().unwrap().root_node().to_sexp(),
            syntax.parser.parse(s, None).unwrap().root_node().to_sexp()
        );
        assert_eq!(syntax.problems.is_empty(), !s.ends_with('{'));
    }
    assert_eq!(syntax.pairs.len(), 4);
}
