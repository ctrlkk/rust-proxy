use super::*;
const PROXY: &str = "http://127.0.0.1:7890";
#[test]
fn endpoint_and_scope() -> Result<()> {
    assert_eq!(
        endpoint(" https://localhost:7897/ ")?,
        "https://localhost:7897"
    );
    for raw in [
        "https://u:p@host",
        "http://host:0",
        "file:///x",
        "http://host/path",
        "http://host?q",
        "ftp://host",
        "http://host#fragment",
    ] {
        assert!(endpoint(raw).is_err());
    }
    let mut old = Values::default();
    old.vars[3] = Some("example.com, localhost,EXAMPLE.com".into());
    for target in ALL_TARGETS {
        let new = old.configured(target, PROXY, "")?;
        assert_eq!(new.vars[0].as_deref(), Some(PROXY));
        assert_eq!(new.vars[2].is_some(), target == Target::User);
        if target != Target::Git {
            assert_eq!(new.label(3), "example.com,localhost,127.0.0.1,::1");
        }
    }
    Ok(())
}
const ALL_TARGETS: [Target; 4] = [Target::Git, Target::Codex, Target::OpenCode, Target::User];
#[test]
fn rollback_after_partial_failure() {
    let old = Values::default();
    let new = old.configured(Target::OpenCode, PROXY, "").unwrap();
    let mut state = old.clone();
    let mut calls = vec![];
    let res = transaction(Target::OpenCode, &old, &new, |i, values| {
        calls.push(i);
        ensure!(i != 3, "test failure");
        state.vars[i] = values.vars[i].clone();
        Ok(())
    });
    assert!(res.is_err());
    assert_eq!(calls, [0, 1, 3, 1, 0]);
    assert_eq!(state, old);
}
#[test]
fn isolated_environment() -> Result<()> {
    let name = format!("Software\\RustProxyEnvTest-{}", rand::random::<u64>());
    let root = RegKey::predef(HKEY_CURRENT_USER);
    let (k, _) = root.create_subkey(&name)?;
    k.set_value("PATH", &"unchanged")?;
    k.set_value("no_proxy", &"corp.example,localhost")?;
    k.set_value("HTTP_PROXY", &"")?;
    let mut expanded = k.get_raw_value("HTTP_PROXY")?;
    expanded.vtype = REG_EXPAND_SZ;
    k.set_raw_value("HTTP_PROXY", &expanded)?;
    let old = registry(&k)?;
    let desired = old.configured(Target::User, PROXY, "internal")?;
    write_registry(&k, &old, &desired)?;
    assert_eq!(registry(&k)?, desired);
    assert_eq!(
        desired.label(3),
        "corp.example,localhost,internal,127.0.0.1,::1"
    );
    write_registry(&k, &desired, &old)?;
    assert_eq!(registry(&k)?, old);
    assert_eq!(k.get_raw_value("HTTP_PROXY")?, expanded);
    assert_eq!(k.get_value::<String, _>("PATH")?, "unchanged");
    drop(k);
    root.delete_subkey(&name)?;
    Ok(())
}
#[test]
fn protected_proxy_never_written_to_backup() -> Result<()> {
    let mut values = Values::default();
    values.vars[0] = Some("http://sample:password@localhost:1234".into());
    assert!(values.validate().is_err());
    assert!(!values.label(0).contains("password"));
    Ok(())
}
#[test]
fn codex_preserves_unrelated_data() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join(".env");
    let untouched = "\u{feff}# 测试\r\nOTHER=\"keep # this\"\r\n";
    fs::write(
        &path,
        format!("{untouched}export http_proxy='http://localhost:7897' # note\r\n"),
    )?;
    let before = codex::read(&path)?;
    assert_eq!(before.label(0), "http://localhost:7897");
    let after = before.configured(Target::Codex, PROXY, "")?;
    codex::write(&path, &before, &after)?;
    assert_eq!(codex::read(&path)?, after);
    assert!(codex::write(&path, &before, &after).is_err());
    codex::write(&path, &after, &Values::default())?;
    assert_eq!(fs::read_to_string(&path)?, format!("{untouched}# note\r\n"));
    fs::write(&path, "HTTP_PROXY=x\nhttp_proxy=y")?;
    assert!(codex::read(&path).is_err());
    Ok(())
}
#[test]
fn isolated_app_roundtrip() -> Result<()> {
    // Use a subprocess so no other test or application inherits our test paths.
    if std::env::var_os("RP_APP_TEST_CHILD").is_none() {
        let root = tempfile::tempdir()?;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--exact",
                "platform::app_proxy::tests::isolated_app_roundtrip",
                "--nocapture",
            ])
            .env("RP_APP_TEST_CHILD", root.path())
            .env("GIT_CONFIG_GLOBAL", root.path().join("gitconfig"))
            .env("CODEX_HOME", root.path().join("codex"))
            .status()?;
        assert!(status.success());
        return Ok(());
    }
    let root = PathBuf::from(std::env::var_os("RP_APP_TEST_CHILD").unwrap());
    assert_eq!(
        std::env::var_os("GIT_CONFIG_GLOBAL").unwrap(),
        root.join("gitconfig").as_os_str()
    );
    assert_eq!(codex::path()?, root.join("codex/.env"));
    fs::write(
        root.join("gitconfig"),
        "[http]\nproxy = http://127.0.0.1:7897\n[core]\neditor = example\n",
    )?;
    for t in [Target::Git, Target::Codex] {
        let initial = t.status(&root)?;
        let desired = initial.values.configured(t, PROXY, "")?;
        t.change(&root, &initial, Change::Apply, &desired)?;
        let now = t.status(&root)?;
        assert_eq!(now.values, desired);
        assert!(
            t.change(&root, &initial, Change::Clear, &Values::default())
                .is_err()
        );
        t.change(&root, &now, Change::Clear, &Values::default())?;
        let cleared = t.status(&root)?;
        assert_eq!(cleared.values, Values::default());
        t.change(&root, &cleared, Change::Restore, &initial.values)?;
        assert_eq!(t.status(&root)?.values, initial.values);
        assert!(!t.backup(&root).exists());
    }
    assert!(fs::read_to_string(root.join("gitconfig"))?.contains("editor = example"));
    Ok(())
}
