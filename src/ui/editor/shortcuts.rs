use super::{byte, select};
use eframe::egui::{Event, Key, Ui, text::CCursorRange};

#[derive(Clone, Copy, PartialEq)]
enum Command {
    Indent,
    Outdent,
    Comment,
    Enter,
    Pair(char),
    Backspace,
}

fn command(event: &Event) -> Option<Command> {
    match event {
        Event::Key {
            key,
            pressed: true,
            modifiers: m,
            ..
        } => match key {
            Key::Slash if m.command => Some(Command::Comment),
            Key::Tab if !m.command && !m.alt => Some(if m.shift {
                Command::Outdent
            } else {
                Command::Indent
            }),
            Key::Enter if !m.command && !m.alt => Some(Command::Enter),
            Key::Backspace if m.is_none() => Some(Command::Backspace),
            _ => None,
        },
        Event::Text(t) if t.len() == 1 && "()[]{}'\"`".contains(t) => {
            Some(Command::Pair(t.chars().next()?))
        }
        _ => None,
    }
}
fn mate(c: char) -> Option<char> {
    Some(match c {
        '(' => ')',
        '[' => ']',
        '{' => '}',
        '\'' | '"' | '`' => c,
        _ => return None,
    })
}

pub(super) fn handle(ui: &Ui, code: &mut String, selection: CCursorRange) -> Option<CCursorRange> {
    let (idx, cmd) = ui.input(|i| {
        // Never reorder an edit before earlier text or IME commits from this frame.
        for (idx, event) in i.events.iter().enumerate() {
            if let Some(cmd) = command(event) {
                return Some((idx, cmd));
            }
            if matches!(
                event,
                Event::Text(_)
                    | Event::Paste(_)
                    | Event::Cut
                    | Event::Ime(_)
                    | Event::Key {
                        pressed: true,
                        key: Key::ArrowLeft
                            | Key::ArrowRight
                            | Key::ArrowUp
                            | Key::ArrowDown
                            | Key::Delete
                            | Key::Home
                            | Key::End,
                        ..
                    }
            ) {
                return None;
            }
        }
        None
    })?;
    let result = edit(code, selection, cmd)?;
    ui.input_mut(|i| {
        i.events.remove(idx);
    });
    Some(result)
}

fn edit(code: &mut String, selection: CCursorRange, cmd: Command) -> Option<CCursorRange> {
    let [a, b] = selection.sorted();
    let (start, end) = (byte(code, a.index), byte(code, b.index));
    let before = &code[..start];
    let line = before.rsplit('\n').next().unwrap_or("");
    let prev = before.chars().next_back();
    let next = code[end..].chars().next();
    let mut range = start..end;
    let (replacement, lo, hi) = match cmd {
        Command::Enter => {
            let indent = &line[..line.len() - line.trim_start_matches([' ', '\t']).len()];
            let open = prev.is_some_and(|c| "({[".contains(c));
            let mut insert = format!("\n{indent}{}", if open { "  " } else { "" });
            let pos = a.index + insert.chars().count();
            if open && prev.and_then(mate) == next {
                insert.push('\n');
                insert.push_str(indent);
            }
            (insert, pos, pos)
        }
        Command::Pair(c) => {
            if start == end && next == Some(c) && ")]}'\"`".contains(c) {
                return Some(select(a.index + 1, a.index + 1));
            }
            let close = mate(c)?;
            if start == end
                && (next.is_some_and(|ch| ch.is_alphanumeric() || ch == '_')
                    || (close == c && prev.is_some_and(|ch| ch.is_alphanumeric() || ch == '\\')))
            {
                return None;
            }
            (
                format!("{c}{}{close}", &code[range.clone()]),
                a.index + 1,
                b.index + 1,
            )
        }
        Command::Backspace => {
            if start != end || prev.and_then(mate)? != next? {
                return None;
            }
            range = start - 1..end + 1;
            (String::new(), a.index - 1, a.index - 1)
        }
        Command::Indent if start == end => {
            let count = 2 - line.chars().count() % 2;
            (" ".repeat(count), a.index + count, a.index + count)
        }
        Command::Indent | Command::Outdent | Command::Comment => {
            let first = start - line.len();
            let last = if end > start && code[..end].ends_with('\n') {
                end - 1
            } else {
                end
            };
            let limit = code[last..].find('\n').map_or(code.len(), |i| last + i);
            range = first..limit;
            let block = &code[range.clone()];
            let uncomment = block
                .split('\n')
                .all(|s| s.trim_start_matches([' ', '\t']).starts_with("//"));
            let changed = block
                .split('\n')
                .map(|s| {
                    let rest = s.trim_start_matches([' ', '\t']);
                    let indent = &s[..s.len() - rest.len()];
                    match cmd {
                        Command::Indent => format!("  {s}"),
                        Command::Outdent => s
                            .strip_prefix("  ")
                            .or_else(|| s.strip_prefix([' ', '\t']))
                            .unwrap_or(s)
                            .to_owned(),
                        _ if uncomment => format!(
                            "{indent}{}",
                            rest[2..].strip_prefix(' ').unwrap_or(&rest[2..])
                        ),
                        _ => format!("{indent}// {rest}"),
                    }
                })
                .collect::<Vec<_>>()
                .join("\n");
            let base = code[..first].chars().count();
            if start == end {
                let pos = a
                    .index
                    .saturating_add_signed(changed.len() as isize - block.len() as isize)
                    .max(base);
                (changed, pos, pos)
            } else {
                let pos = base + changed.chars().count();
                (changed, base, pos)
            }
        }
    };
    code.replace_range(range, &replacement);
    Some(select(lo, hi))
}

#[test]
fn multiline_edits() {
    let mut text = "中文\n  三\n尾".to_owned();
    let sel = edit(&mut text, select(0, 7), Command::Comment).unwrap();
    assert_eq!(text, "// 中文\n  // 三\n尾");
    let sel = edit(&mut text, sel, Command::Comment).unwrap();
    let sel = edit(&mut text, sel, Command::Indent).unwrap();
    edit(&mut text, sel, Command::Outdent).unwrap();
    assert_eq!(text, "中文\n  三\n尾");
    let mut text = "  中".to_owned();
    let sel = edit(&mut text, select(3, 3), Command::Pair('{')).unwrap();
    edit(&mut text, sel, Command::Enter).unwrap();
    assert_eq!(text, "  中{\n    \n  }");
}
