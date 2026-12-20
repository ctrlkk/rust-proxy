use super::*;

#[test]
fn switch_changes_only_the_active_script_with_list_hidden() {
    let ctx = Context::default();
    let mut editor = Editor::new(&[Script::example(), Script::example()]);
    editor.list = false;
    editor.activate(1);
    let pos = pos2(26., 22.);
    for pressed in [None, Some(true), Some(false)] {
        let mut input = RawInput::default();
        input.events.push(Event::PointerMoved(pos));
        if let Some(pressed) = pressed {
            input.events.push(Event::PointerButton {
                pos,
                button: PointerButton::Primary,
                pressed,
                modifiers: Modifiers::NONE,
            });
        }
        let _ = ctx.run(input, |ctx| {
            CentralPanel::default().show(ctx, |ui| editor.metadata(ui));
        });
    }
    assert!(editor.docs[0].script.enabled);
    assert!(!editor.docs[1].script.enabled);
}

#[test]
fn imported_script_is_inert_and_bounded() -> anyhow::Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("自定义.js");
    std::fs::write(&path, "\u{feff}// 你好\r\nconsole.log('hello');")?;
    let s = import(&path)?;
    assert!(!s.enabled);
    assert_eq!(s.name, "自定义");
    assert_eq!(s.code, "// 你好\nconsole.log('hello');");
    std::fs::write(&path, [0xff, 0xfe])?;
    assert!(import(&path).is_err());
    std::fs::write(&path, vec![b'a'; 256 * 1024 + 1])?;
    assert!(import(&path).is_err());
    Ok(())
}

#[test]
fn tab_identity_tracks_documents_and_deletion() {
    let mut e = Editor::new(&[Script::example(), Script::example()]);
    let id = e.docs[0].id;
    e.reorder(0, 1);
    assert_eq!(e.docs[e.current.unwrap()].id, id);
    e.close(0, false);
    assert_eq!(e.docs.len(), 2);
    assert_eq!(e.docs[e.current.unwrap()].id, id);
    e.close(1, false);
    assert!(e.current.is_none() && e.list);
    e.activate(1);
    e.close(0, true);
    assert_eq!(e.docs[e.current.unwrap()].id, id);
    e.close(0, true);
    assert!(e.docs.is_empty() && e.current.is_none());
}

#[test]
fn save_includes_closed_tabs_in_execution_order() -> anyhow::Result<()> {
    let mut state = State::default();
    state.profile.source = "proxies: [{name: local, type: direct}]".into();
    state.profile.restore_feeds()?;
    let mut e = Editor::new(&[Script::example(), Script::example()]);
    e.docs[0].script.name = "未打开".into();
    e.docs[1].script.name = "停用".into();
    e.docs[1].script.enabled = false;
    e.close(0, false);
    e.reorder(1, 0);
    let ctx = Context::default();
    let mut action = None;
    let input = RawInput {
        events: vec![Event::Key {
            key: Key::S,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: Modifiers::COMMAND,
        }],
        ..Default::default()
    };
    let _ = ctx.run(input, |ctx| {
        CentralPanel::default().show(ctx, |ui| {
            action = action.take().or_else(|| e.show(ui, &state));
        });
    });
    let Some(Action::Scripts(list, false, _)) = action else {
        panic!("missing save")
    };
    assert_eq!(list.len(), 2);
    assert_eq!(list[0].name, "停用");
    assert!(!list[0].enabled);
    assert_eq!(list[1].name, "未打开");
    Ok(())
}
