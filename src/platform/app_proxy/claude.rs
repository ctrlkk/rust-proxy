use super::*;
use serde::de::{MapAccess, Visitor};
use serde_json::value::{RawValue, to_raw_value};
use std::{collections::BTreeMap, io::Write};

pub(super) fn path() -> Result<PathBuf> {
    let home = std::env::var_os("CLAUDE_CONFIG_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("USERPROFILE").map(|v| PathBuf::from(v).join(".claude")))
        .context("无法定位 Claude Code 配置目录")?;
    ensure!(home.is_absolute(), "CLAUDE_CONFIG_DIR 必须是绝对路径");
    Ok(home.join("settings.json"))
}

const LIMIT: u64 = 2 * 1024 * 1024;
fn source(path: &Path) -> Result<String> {
    let meta = required_file(path)?;
    ensure!(
        meta.is_file() && meta.len() <= LIMIT,
        "Claude Code 设置不是普通文件或过大"
    );
    fs::read_to_string(path).context("无法读取 Claude Code 设置，请确认 UTF-8 编码")
}

// Keep unrelated JSON subtrees intact, including large numbers. Reject duplicate
// keys in both objects we edit instead of silently discarding one definition.
type Fields = BTreeMap<String, Box<RawValue>>;
struct Object;
impl<'de> Visitor<'de> for Object {
    type Value = Fields;
    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a JSON object")
    }
    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Fields, A::Error> {
        let mut fields = Fields::new();
        while let Some((k, v)) = map.next_entry()? {
            if fields.insert(k, v).is_some() {
                return Err(serde::de::Error::custom("duplicate key"));
            }
        }
        Ok(fields)
    }
}
fn object(text: &str) -> Result<Fields> {
    use serde::Deserializer;
    let mut de = serde_json::Deserializer::from_str(text);
    let fields = de.deserialize_map(Object).map_err(|_| {
        anyhow::anyhow!("Claude Code 设置或 env 不是有效的 JSON 对象，或存在重复字段")
    })?;
    de.end().context("Claude Code 设置包含多余内容")?;
    Ok(fields)
}

fn edit(text: &str, new: Option<&Values>) -> Result<(Values, String)> {
    let mut root = object(text.strip_prefix('\u{feff}').unwrap_or(text))?;
    let mut env = root
        .remove("env")
        .map(|raw| object(raw.get()))
        .transpose()?
        .unwrap_or_default();
    let mut before = Values::default();
    for &i in Target::ClaudeCode.keys() {
        let mut matches = env.keys().filter(|key| key.eq_ignore_ascii_case(NAMES[i]));
        let key = matches.next().cloned().unwrap_or_else(|| NAMES[i].into());
        ensure!(
            matches.next().is_none(),
            "Claude Code 中 {} 存在大小写重复项",
            NAMES[i]
        );
        if let Some(raw) = env.remove(&key) {
            if key != NAMES[i] {
                before.claude_names.get_or_insert_default()[i] = Some(key);
            }
            before.vars[i] = Some(
                serde_json::from_str(raw.get())
                    .map_err(|_| anyhow::anyhow!("Claude Code 中 {} 必须是字符串", NAMES[i]))?,
            );
        }
        if let Some(new) = new
            && let Some(value) = &new.vars[i]
        {
            let name = new
                .claude_names
                .as_ref()
                .and_then(|keys| keys[i].as_deref())
                .unwrap_or(NAMES[i]);
            ensure!(
                name.eq_ignore_ascii_case(NAMES[i]),
                "Claude Code 代理变量名无效"
            );
            env.insert(name.into(), to_raw_value(value)?);
        }
    }
    if new.is_none() {
        return Ok((before, String::new()));
    }
    if !env.is_empty() {
        root.insert("env".into(), to_raw_value(&env)?);
    }
    let mut output = serde_json::to_string_pretty(&root)?;
    output.push('\n');
    Ok((before, output))
}

pub(super) fn read(path: &Path) -> Result<Values> {
    Ok(edit(&source(path)?, None)?.0)
}

pub(super) fn write(path: &Path, old: &Values, new: &Values) -> Result<()> {
    let text = source(path)?;
    let (before, after) = edit(&text, Some(new))?;
    ensure!(
        before == *old && edit(&after, None)?.0 == *new,
        "Claude Code 配置变化或校验失败，请刷新"
    );
    ensure!(after.len() as u64 <= LIMIT, "Claude Code 设置过大");
    let dir = path.parent().context("Claude Code 配置目录无效")?;
    let mut tmp = tempfile::NamedTempFile::new_in(dir)?;
    tmp.write_all(after.as_bytes())?;
    tmp.as_file().sync_all()?;
    ensure!(
        source(path)? == text,
        "Claude Code 设置已在外部变更，请刷新"
    );
    tmp.persist(path)?;
    Ok(())
}
