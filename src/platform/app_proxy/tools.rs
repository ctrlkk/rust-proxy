use super::*;
use std::{
    io::Read,
    os::windows::process::CommandExt,
    process::{Command, Stdio},
    time::{Duration, Instant},
};
use windows_sys::Win32::System::Threading::{CREATE_BREAKAWAY_FROM_JOB, CREATE_NO_WINDOW};

pub(super) fn find(name: &str) -> Result<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    let mut candidates = std::env::split_paths(&path)
        .filter(|p| p.is_absolute())
        .map(|p| p.join(name))
        .collect::<Vec<_>>();
    if name == "opencode.exe"
        && let Some(home) = std::env::var_os("USERPROFILE")
    {
        candidates.push(PathBuf::from(home).join(".opencode/bin/opencode.exe"));
    }
    candidates
        .into_iter()
        .find(|p| p.is_file())
        .with_context(|| format!("未安装（未找到 {name}，请检查 PATH）"))
}

fn check_config(target: Target, path: &Path) -> Result<()> {
    match target {
        Target::OpenCode => {
            let dir = std::env::var_os("XDG_CONFIG_HOME")
                .filter(|v| !v.is_empty())
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::var_os("USERPROFILE").map(|p| PathBuf::from(p).join(".config"))
                })
                .context("无法定位 OpenCode 设置目录")?;
            ensure!(dir.is_absolute(), "XDG_CONFIG_HOME 必须是绝对路径");
            let config = dir.join("opencode/service.json");
            ensure!(
                required_file(&config)?.is_file(),
                "OpenCode 服务配置不是普通文件"
            );
        }
        Target::Git => {
            // Let Git resolve HOME, XDG_CONFIG_HOME and GIT_CONFIG_GLOBAL.
            // --get-all alone cannot distinguish a missing file from an unset key.
            run(
                path,
                &["config", "--global", "--list", "--name-only"],
                false,
                false,
            )
            .context("未安装或无法读取 Git 全局配置，请检查配置文件")?;
        }
        _ => bail!("不支持的应用"),
    }
    Ok(())
}
// Use fixed argument vectors, never cmd.exe, and don't forward stderr or
// unrelated service configuration to the UI.
fn run(path: &Path, args: &[&str], starting: bool, missing_ok: bool) -> Result<String> {
    let mut cmd = Command::new(path);
    let discard = starting || args.contains(&"--name-only");
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(if discard {
            Stdio::null()
        } else {
            Stdio::piped()
        })
        .stderr(Stdio::null())
        .creation_flags(
            CREATE_NO_WINDOW
                | if starting {
                    CREATE_BREAKAWAY_FROM_JOB
                } else {
                    0
                },
        );
    for name in NAMES {
        cmd.env_remove(name);
    }
    if let Some(home) = std::env::var_os("USERPROFILE") {
        cmd.current_dir(home);
    }
    let mut child = cmd.spawn().context("无法启动应用配置命令")?;
    let reader = child.stdout.take().map(|out| {
        std::thread::spawn(move || {
            let mut bytes = vec![];
            out.take(65537).read_to_end(&mut bytes).map(|_| bytes)
        })
    });
    let start = Instant::now();
    let result = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > Duration::from_secs(25) {
            let _ = child.kill();
            let _ = child.wait();
            bail!("配置命令超时，请刷新核对");
        }
        std::thread::sleep(Duration::from_millis(35));
    };
    if missing_ok && result.code() == Some(1) {
        return Ok(String::new());
    }
    ensure!(result.success(), "配置命令失败（{result}）");
    let Some(reader) = reader else {
        return Ok(String::new());
    };
    let bytes = reader
        .join()
        .map_err(|_| anyhow::anyhow!("读取命令结果失败"))??;
    ensure!(bytes.len() <= 65536, "配置值过长");
    Ok(String::from_utf8(bytes)?
        .trim_end_matches(['\r', '\n'])
        .into())
}
pub(super) fn read(target: Target, path: &Path) -> Result<Values> {
    check_config(target, path)?;
    let mut values = Values::default();
    for &i in target.keys() {
        let key = target.key(i);
        let value = if target == Target::Git {
            let v = run(
                path,
                &["config", "--global", "--null", "--get-all", key],
                false,
                true,
            )?;
            if v.is_empty() {
                continue;
            }
            let raw = v.strip_suffix('\0').context("Git 返回格式异常")?;
            ensure!(!raw.contains('\0'), "{key} 存在多个值，请先在 Git 中检查");
            raw.to_string()
        } else {
            let v = run(path, &["service", "get", "env", key], false, false)?;
            if v.is_empty() {
                continue;
            }
            v
        };
        values.vars[i] = Some(value);
    }
    Ok(values)
}
fn set(target: Target, path: &Path, i: usize, values: &Values) -> Result<()> {
    let key = target.key(i);
    let args = match (target, values.vars[i].as_deref()) {
        (Target::Git, Some(v)) => vec!["config", "--global", "--replace-all", key, v],
        (Target::Git, None) => vec!["config", "--global", "--unset-all", key],
        (_, Some(v)) => vec!["service", "set", "env", key, v],
        (_, None) => vec!["service", "unset", "env", key],
    };
    run(path, &args, false, false).with_context(|| format!("写入 {key} 失败"))?;
    Ok(())
}
pub(super) fn write(target: Target, path: &Path, old: &Values, new: &Values) -> Result<()> {
    check_config(target, path)?;
    let set_key = |i, v: &Values| set(target, path, i, v);
    let result = transaction(target, old, new, set_key);
    if target == Target::OpenCode {
        let start = || run(path, &["service", "start"], true, false);
        if let Err(e) = start() {
            if result.is_ok() && transaction(target, new, old, set_key).is_ok() && start().is_ok() {
                bail!("OpenCode 服务启动失败，已恢复旧设置：{e}");
            }
            bail!("OpenCode 服务未能启动，请检查服务状态及备份：{e}");
        }
    }
    result?;
    ensure!(
        read(target, path)? == *new,
        "写入后读回不一致，请核对应用设置"
    );
    Ok(())
}
