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
const ALL_TARGETS: [Target; 5] = [
    Target::Git,
    Target::Codex,
    Target::ClaudeCode,
    Target::OpenCode,
    Target::User,
];
#[test]
fn claude_requires_existing_settings() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let home = dir.path().join(".claude");
    let path = home.join("settings.json");
    let empty = Values::default();
    let proxy = empty.configured(Target::ClaudeCode, PROXY, "")?;
    assert!(
        claude::read(&path)
            .unwrap_err()
            .to_string()
            .contains("未安装")
    );
    assert!(claude::write(&path, &empty, &proxy).is_err());
    assert!(!home.exists());
    fs::create_dir(&home)?;
    fs::write(&path, "{}")?;
    let seen = claude::read(&path)?;
    fs::remove_file(&path)?;
    assert!(claude::write(&path, &seen, &proxy).is_err());
    assert!(!path.exists());
    Ok(())
}
#[test]
fn claude_preserves_settings_and_rejects_ambiguous_edits() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("settings.json");
    fs::write(&path, "{}")?;
    let empty = claude::read(&path)?;
    let proxy = empty.configured(Target::ClaudeCode, PROXY, "")?;
    claude::write(&path, &empty, &proxy)?;
    assert_eq!(claude::read(&path)?, proxy);
    assert!(claude::write(&path, &empty, &proxy).is_err());
    claude::write(&path, &proxy, &empty)?;
    assert_eq!(fs::read_to_string(&path)?.trim(), "{}");
    for invalid in [
        r#"{"env":false}"#,
        r#"{"env":{"HTTP_PROXY":null}}"#,
        r#"{"env":{"http_proxy":"a","HTTP_PROXY":"b"}}"#,
        r#"{"env":{},"env":{}}"#,
        r#"{"env":{"NO_PROXY":"a","NO_PROXY":"b"}}"#,
        "{",
    ] {
        fs::write(&path, invalid)?;
        assert!(claude::write(&path, &empty, &proxy).is_err());
        assert_eq!(fs::read_to_string(&path)?, invalid);
    }
    Ok(())
}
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
            .env("XDG_CONFIG_HOME", root.path().join("config"))
            .env("CLAUDE_CONFIG_DIR", root.path().join("claude"))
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
    for target in [Target::Codex, Target::Git, Target::OpenCode] {
        let err = target
            .status(&root)
            .err()
            .context("缺少配置时不应允许配置代理")?;
        assert!(err.to_string().contains("未安装"), "{err:#}");
        assert!(!target.backup(&root).exists());
    }
    assert!(!root.join("gitconfig").exists());
    assert!(!root.join("config/opencode/service.json").exists());
    assert!(!root.join("codex").exists());
    fs::create_dir(root.join("codex"))?;
    fs::write(codex::path()?, "")?;
    let claude_path = root.join("claude/settings.json");
    assert_eq!(claude::path()?, claude_path);
    fs::create_dir(root.join("claude"))?;
    fs::write(
        &claude_path,
        r#"{"permissions":{"allow":["Read"]},"env":{"OTHER":"unchanged","https_proxy":"http://localhost:8888","NO_PROXY":"corp.example localhost"}}"#,
    )?;
    fs::write(
        root.join("gitconfig"),
        "[http]\nproxy = http://127.0.0.1:7897\n[core]\neditor = example\n",
    )?;
    for t in [Target::Git, Target::Codex, Target::ClaudeCode] {
        let initial = t.status(&root)?;
        let desired = initial.values.configured(t, PROXY, "")?;
        t.change(&root, &initial, Change::Apply, &desired)?;
        if t == Target::ClaudeCode {
            assert_eq!(desired.label(3), "corp.example,localhost,127.0.0.1,::1");
            assert!(!fs::read_to_string(t.backup(&root))?.contains("unchanged"));
            let doc: serde_json::Value = serde_json::from_slice(&fs::read(&claude_path)?)?;
            assert_eq!(doc["env"]["https_proxy"], PROXY);
        }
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
        if matches!(t, Target::Codex | Target::Git) {
            let config = if t == Target::Git {
                root.join("gitconfig")
            } else {
                codex::path()?
            };
            let contents = fs::read(&config)?;
            fs::remove_file(&config)?;
            assert!(t.change(&root, &initial, Change::Apply, &desired).is_err());
            assert!(!config.exists());
            assert!(!t.backup(&root).exists());
            fs::write(config, contents)?;
        }
    }
    assert!(fs::read_to_string(root.join("gitconfig"))?.contains("editor = example"));
    let doc: serde_json::Value = serde_json::from_slice(&fs::read(claude_path)?)?;
    assert_eq!(doc["env"]["OTHER"], "unchanged");
    assert_eq!(doc["env"]["https_proxy"], "http://localhost:8888");
    assert_eq!(doc["permissions"]["allow"][0], "Read");
    Ok(())
}
