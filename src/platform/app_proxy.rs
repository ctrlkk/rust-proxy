//! Per-tool settings are deliberately separate from HKCU and WinINet.
mod claude;
mod codex;
#[cfg(test)]
mod tests;
mod tools;
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};
use winreg::{
    RegKey,
    enums::*,
    types::{FromRegValue, ToRegValue},
};

pub const NAMES: [&str; 4] = ["HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "NO_PROXY"];
pub const LOCAL: &str = "localhost,127.0.0.1,::1";
fn required_file(path: &Path) -> Result<fs::Metadata> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            bail!("未安装（未找到 {}）", path.display())
        }
        result => Ok(result?),
    }
}
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Target {
    OpenCode,
    Codex,
    ClaudeCode,
    Git,
    User,
}
#[derive(Clone, Default, PartialEq, Eq, Serialize, Deserialize, Debug)]
pub struct Values {
    pub vars: [Option<String>; 4],
    expanded: [bool; 4],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    claude_names: Option<[Option<String>; 4]>,
}
#[derive(Clone)]
pub struct Status {
    pub values: Values,
    pub original: Option<Values>,
    pub machine: Option<Values>,
    pub location: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Backup {
    original: Values,
    applied: Values,
    location: String,
}
#[derive(Clone, Copy, PartialEq)]
pub enum Change {
    Apply,
    Clear,
    Restore,
}
impl Target {
    pub fn title(self) -> &'static str {
        match self {
            Self::OpenCode => "OpenCode",
            Self::Codex => "Codex",
            Self::ClaudeCode => "Claude Code",
            Self::Git => "Git",
            Self::User => "用户环境变量",
        }
    }
    pub fn keys(self) -> &'static [usize] {
        match self {
            Self::Git => &[0, 1],
            Self::User => &[0, 1, 2, 3],
            _ => &[0, 1, 3],
        }
    }
    pub fn key(self, i: usize) -> &'static str {
        if self == Self::Git {
            ["http.proxy", "https.proxy"][i]
        } else {
            NAMES[i]
        }
    }
    fn backup(self, dir: &Path) -> PathBuf {
        dir.join(format!("proxy-{self:?}.json"))
    }
    fn location(self) -> Result<PathBuf> {
        match self {
            Self::User => Ok(PathBuf::from(r"HKCU\Environment")),
            Self::Codex => codex::path(),
            Self::ClaudeCode => claude::path(),
            Self::OpenCode => tools::find("opencode.exe"),
            Self::Git => tools::find("git.exe"),
        }
    }
    fn read(self, path: &Path) -> Result<Values> {
        match self {
            Self::User => registry(&RegKey::predef(HKEY_CURRENT_USER).open_subkey("Environment")?),
            Self::Codex => codex::read(path),
            Self::ClaudeCode => claude::read(path),
            _ => tools::read(self, path),
        }
    }
    pub fn status(self, dir: &Path) -> Result<Status> {
        let path = self.location()?;
        let location = path.display().to_string();
        let values = self.read(&path)?;
        let original = backup(&self.backup(dir))?.map(|b| b.original);
        let machine = if self == Self::User {
            Some(registry(&RegKey::predef(HKEY_LOCAL_MACHINE).open_subkey(
                r"SYSTEM\CurrentControlSet\Control\Session Manager\Environment",
            )?)?)
        } else {
            None
        };
        Ok(Status {
            location,
            values,
            original,
            machine,
        })
    }
    pub fn change(self, dir: &Path, seen: &Status, change: Change, desired: &Values) -> Result<()> {
        let path = self.location()?;
        let location = path.display().to_string();
        let current = self.read(&path)?;
        ensure!(
            location == seen.location && current == seen.values,
            "配置已在外部更改，请刷新后重试"
        );
        let file = self.backup(dir);
        let previous = backup(&file)?;
        if let Some(b) = &previous {
            ensure!(
                b.location == location,
                "配置位置已经改变，请先检查备份 {}",
                file.display()
            );
            ensure!(
                b.applied == current || b.original == current,
                "配置已被其他程序修改，已停止覆盖。请核对并移走 {}",
                file.display()
            );
        }
        let original = previous.as_ref().map_or(&current, |b| &b.original);
        match change {
            Change::Restore => ensure!(
                previous.is_some() && original == desired,
                "备份发生变化，请刷新"
            ),
            Change::Clear => ensure!(desired == &Values::default(), "清理参数无效"),
            Change::Apply => {}
        }
        current.validate()?;
        desired.validate()?;
        if current != *desired {
            let record = Backup {
                original: original.clone(),
                applied: desired.clone(),
                location,
            };
            crate::profile::save(&file, &record)?;
            let result = match self {
                Self::Codex => codex::write(&path, &current, desired),
                Self::ClaudeCode => claude::write(&path, &current, desired),
                Self::User => write_user(&current, desired),
                _ => tools::write(self, &path, &current, desired),
            };
            if let Err(err) = result {
                if self.read(&path).is_ok_and(|s| s == current) {
                    if let Some(prev) = previous {
                        crate::profile::save(&file, &prev)?;
                    } else {
                        fs::remove_file(&file)?;
                    }
                }
                return Err(err);
            }
        }
        if change == Change::Restore {
            fs::remove_file(file)?;
        }
        Ok(())
    }
}
fn backup(path: &Path) -> Result<Option<Backup>> {
    if !path.try_exists()? {
        return Ok(None);
    }
    let b: Backup = serde_json::from_slice(&fs::read(path)?).context("无法读取原代理备份")?;
    Ok(Some(b))
}
pub fn endpoint(raw: &str) -> Result<String> {
    let raw = raw.trim();
    let valid = || "请输入 HTTP/HTTPS 代理地址，不含凭据、路径、参数或片段";
    let url = url::Url::parse(raw).with_context(valid)?;
    ensure!(
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.port() != Some(0)
            && url.username().is_empty()
            && url.password().is_none()
            && url.path() == "/"
            && url.query().is_none()
            && url.fragment().is_none()
            && !raw.contains(['@', '\\'])
            && !raw.contains(char::is_whitespace)
            && raw
                .split_once("://")
                .is_some_and(|(_, s)| !s.trim_end_matches('/').contains('/')),
        "{}",
        valid()
    );
    Ok(url.as_str().trim_end_matches('/').to_owned())
}
impl Values {
    fn validate(&self) -> Result<()> {
        for (i, value) in self.vars.iter().enumerate() {
            let Some(v) = value else { continue };
            if v.is_empty() {
                continue;
            }
            if i == 3 {
                ensure!(
                    v.len() <= 8192
                        && !v.starts_with('-')
                        && !v.contains(['\n', '\r', '\0', '"', '\'', '$', '\\', '#', '@']),
                    "NO_PROXY 含不支持的表达式，已保留原值"
                );
            } else {
                ensure!(
                    endpoint(v).is_ok(),
                    "已有代理含凭据或使用不支持的格式，已保护原配置"
                );
            }
        }
        Ok(())
    }
    pub fn configured(&self, target: Target, address: &str, extra: &str) -> Result<Self> {
        let address = endpoint(address)?;
        let mut data = Self::default();
        if target == Target::ClaudeCode {
            data.claude_names.clone_from(&self.claude_names);
        }
        for &i in target.keys() {
            if i == 3 {
                let mut items = vec![];
                for entry in self.vars[3]
                    .as_deref()
                    .unwrap_or("")
                    .split(|c: char| {
                        c == ',' || (target == Target::ClaudeCode && c.is_ascii_whitespace())
                    })
                    .chain(extra.split(','))
                    .chain(LOCAL.split(','))
                {
                    let entry = entry.trim();
                    if !entry.is_empty()
                        && !items.iter().any(|v: &&str| v.eq_ignore_ascii_case(entry))
                    {
                        items.push(entry);
                    }
                }
                data.vars[i] = Some(items.join(","));
            } else {
                data.vars[i] = Some(address.clone());
            }
        }
        data.validate()?;
        Ok(data)
    }
    pub fn label(&self, i: usize) -> &str {
        match self.vars[i].as_deref() {
            None => "未设置",
            Some("") => "空值",
            Some(s) if (i == 3 && !s.contains('@')) || endpoint(s).is_ok() => s,
            _ => "已设置（隐藏敏感或特殊值）",
        }
    }
}
fn registry(k: &RegKey) -> Result<Values> {
    let mut values = Values::default();
    for (i, key) in NAMES.iter().enumerate() {
        if let Some(raw) = super::optional(k.get_raw_value(key))? {
            ensure!(
                matches!(raw.vtype, REG_SZ | REG_EXPAND_SZ),
                "变量 {key} 类型不支持"
            );
            values.expanded[i] = raw.vtype == REG_EXPAND_SZ;
            values.vars[i] = Some(String::from_reg_value(&raw)?);
        }
    }
    Ok(values)
}
fn write_user(old: &Values, new: &Values) -> Result<()> {
    use windows_sys::Win32::UI::WindowsAndMessaging::*;
    let k = RegKey::predef(HKEY_CURRENT_USER)
        .open_subkey_with_flags("Environment", KEY_QUERY_VALUE | KEY_SET_VALUE)?;
    write_registry(&k, old, new)?;
    unsafe {
        SendMessageTimeoutW(
            HWND_BROADCAST,
            WM_SETTINGCHANGE,
            0,
            windows_sys::w!("Environment") as isize,
            SMTO_ABORTIFHUNG,
            500,
            std::ptr::null_mut(),
        );
    }
    Ok(())
}
fn write_registry(k: &RegKey, old: &Values, new: &Values) -> Result<()> {
    ensure!(registry(k)? == *old, "变量已变更，请刷新");
    transaction(Target::User, old, new, |i, values| {
        if let Some(value) = &values.vars[i] {
            let mut raw = value.to_reg_value();
            if values.expanded[i] {
                raw.vtype = REG_EXPAND_SZ;
            }
            k.set_raw_value(NAMES[i], &raw)?;
        } else {
            super::optional(k.delete_value(NAMES[i]))?;
        }
        Ok(())
    })
}
fn transaction(
    target: Target,
    old: &Values,
    new: &Values,
    mut write: impl FnMut(usize, &Values) -> Result<()>,
) -> Result<()> {
    let mut changed = vec![];
    for &i in target.keys() {
        if old.vars[i] == new.vars[i] && old.expanded[i] == new.expanded[i] {
            continue;
        }
        if let Err(e) = write(i, new) {
            let mut failed = false;
            for &index in changed.iter().rev() {
                failed |= write(index, old).is_err();
            }
            if failed {
                bail!("写入失败且回滚不完整，请检查配置和备份：{e}");
            }
            return Err(e);
        }
        changed.push(i);
    }
    Ok(())
}
