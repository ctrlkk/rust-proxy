use super::*;

fn key(key: Key, modifiers: Modifiers) -> Event {
    Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers,
    }
}

#[test]
fn native_edit_undo_redo_and_search() {
    let ctx = Context::default();
    let mut editor = CodeEditor::default();
    let mut text = "中文".to_owned();
    let id = Id::new(("javascript", 31u64));
    let mut frame = |events: Vec<Event>| {
        let _ = ctx.run(
            RawInput {
                events,
                ..Default::default()
            },
            |ctx| {
                CentralPanel::default().show(ctx, |ui| {
                    editor.show(ui, 31, &mut text);
                });
            },
        );
        text.clone()
    };
    frame(vec![]);
    ctx.memory_mut(|m| m.request_focus(id));
    let mut state = TextEditState::load(&ctx, id).unwrap();
    state.cursor.set_char_range(Some(select(2, 2)));
    state.store(&ctx, id);
    assert_eq!(frame(vec![Event::Text("(".into())]), "中文()");
    assert_eq!(frame(vec![key(Key::Z, Modifiers::COMMAND)]), "中文");
    assert_eq!(frame(vec![key(Key::Y, Modifiers::COMMAND)]), "中文()");
    assert_eq!(
        frame(vec![key(Key::Enter, Modifiers::NONE)]),
        "中文(\n  \n)"
    );
    assert_eq!(
        frame(vec![key(Key::Slash, Modifiers::COMMAND)]),
        "中文(\n  // \n)"
    );
    frame(vec![key(Key::F, Modifiers::COMMAND)]);
    frame(vec![Event::Text("中文".into())]);
    let selection = TextEditState::load(&ctx, id)
        .unwrap()
        .cursor
        .char_range()
        .unwrap();
    assert_eq!(selection.sorted().map(|c| c.index), [0, 2]);
}
