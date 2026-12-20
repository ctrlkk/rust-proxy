use super::*;
use std::io::Write;
pub(super) fn path() -> Result<PathBuf> {
    let home = std::env::var_os("CODEX_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|v| PathBuf::from(v).join(".codex")))
        .context("无法定位 Codex 目录")?;
    ensure!(home.is_absolute(), "CODEX_HOME 必须是绝对路径");
    Ok(home.join(".env"))
}
fn source(path: &Path) -> Result<String> {
    if !path.try_exists()? {
        return Ok(String::new());
    }
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.is_file() && meta.len() <= 2 * 1024 * 1024,
        "Codex .env 不是普通文件或过大"
    );
    fs::read_to_string(path).context("无法读取 Codex .env，请确认 UTF-8 编码")
}
// Preserve unrelated lines verbatim. Refuse ambiguous input instead of
// rewriting a quoted multiline value or choosing one of several definitions.
fn edit(text: &str, new: Option<&Values>) -> Result<(Values, String)> {
    let mut out = String::new();
    let mut values = Values::default();
    let eol = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let body = if let Some(s) = text.strip_prefix('\u{feff}') {
        out.push('\u{feff}');
        s
    } else {
        text
    };
    for line in body.split_inclusive('\n') {
        let raw = line.trim();
        if raw.is_empty() || raw.starts_with('#') {
            out.push_str(line);
            continue;
        }
        let Some((name, val)) = raw.split_once('=') else {
            out.push_str(line);
            continue;
        };
        let key = name
            .trim()
            .strip_prefix("export ")
            .unwrap_or(name.trim())
            .trim();
        let val = val.trim();
        let (value, comment) = if let Some(quote @ ('"' | '\'')) = val.chars().next() {
            let (value, rest) = val[1..]
                .split_once(quote)
                .context("Codex .env 有多行引号，已停止修改")?;
            ensure!(
                rest.trim().is_empty() || rest.trim_start().starts_with('#'),
                "Codex .env 有复杂引号，已停止修改"
            );
            (value, rest.trim_start())
        } else if let Some(at) = val.find('#') {
            (val[..at].trim_end(), &val[at..])
        } else {
            (val, "")
        };
        let Some(&i) = Target::Codex
            .keys()
            .iter()
            .find(|&&i| NAMES[i].eq_ignore_ascii_case(key))
        else {
            out.push_str(line);
            continue;
        };
        ensure!(
            values.vars[i].is_none(),
            "Codex .env 中 {} 重复，已停止修改",
            NAMES[i]
        );
        values.vars[i] = Some(value.to_string());
        if !comment.is_empty() {
            out.push_str(comment);
            out.push_str(eol);
        }
    }
    if let Some(new) = new {
        for &i in Target::Codex.keys() {
            if let Some(v) = &new.vars[i] {
                if !out.is_empty() && !out.ends_with(['\n', '\u{feff}']) {
                    out.push_str(eol);
                }
                out.push_str(&format!("{}=\"{v}\"{eol}", NAMES[i]));
            }
        }
    }
    Ok((values, out))
}
pub(super) fn read(path: &Path) -> Result<Values> {
    Ok(edit(&source(path)?, None)?.0)
}
pub(super) fn write(path: &Path, old: &Values, new: &Values) -> Result<()> {
    let text = source(path)?;
    let (before, after) = edit(&text, Some(new))?;
    ensure!(
        *old == before && edit(&after, None)?.0 == *new,
        "Codex 配置变化或校验失败，请刷新"
    );
    let dir = path.parent().context("Codex 目录无效")?;
    fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(after.as_bytes())?;
    f.as_file().sync_all()?;
    ensure!(source(path)? == text, "Codex .env 已在外部变更");
    f.persist(path)?;
    Ok(())
}
