use tree_sitter::Tree;

#[derive(Debug)]
pub(crate) struct Problem {
    pub row: usize,
    pub column: usize,
    pub byte: usize,
    pub message: String,
}

pub(super) fn collect(tree: &Tree, source: &str) -> Vec<Problem> {
    let mut problems = Vec::new();
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        if node.is_missing() || node.is_error() {
            let pos = node.start_position();
            let byte = node.start_byte();
            let message = if node.is_missing() {
                format!("缺少 {}", node.kind())
            } else {
                let near: String = source[node.byte_range()]
                    .chars()
                    .take_while(|&c| c != '\n')
                    .take(42)
                    .collect();
                format!("无法解析「{near}」")
            };
            problems.push(Problem {
                row: pos.row,
                column: source[byte - pos.column..byte].chars().count(),
                byte,
                message,
            });
            if problems.len() == 100 {
                break;
            }
        }
        if node.has_error() && cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return problems;
            }
        }
    }
    problems
}
