//! Subscription library, migration, and composition of the active node pool.
use crate::profile::{Profile, save};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Y;
use std::{
    path::Path,
    time::{SystemTime, UNIX_EPOCH},
};

// The first feed owns rules and groups. All other feeds are opt-in node sources.
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Feed {
    pub name: String,
    pub url: String,
    pub body: String,
    pub enabled: bool,
    pub updated: u64,
    pub nodes: usize,
    pub providers: usize,
}

pub enum Change {
    Edit(Option<usize>, String, String),
    Refresh(Option<usize>),
    Primary(usize, bool),
    Toggle(usize),
    Remove(usize),
}

fn parse(body: &str) -> Result<Y> {
    let mut y: Y = serde_yaml::from_str(body).context("订阅格式错误")?;
    y.apply_merge()?;
    ensure!(y.is_mapping(), "订阅不是 Clash 配置");
    Ok(y)
}

impl Feed {
    pub fn traffic_id(&self) -> String {
        use sha2::{Digest, Sha256};
        format!("{:x}", Sha256::digest(self.url.as_bytes()))
    }

    fn new(name: String, url: String, body: String) -> Result<Self> {
        let y = parse(&body)?;
        let nodes = y["proxies"].as_sequence().map_or(0, Vec::len);
        let providers = y["proxy-providers"].as_mapping().map_or(0, |m| m.len());
        ensure!(nodes + providers > 0, "订阅没有节点或提供器");
        Ok(Self {
            name,
            url,
            body,
            nodes,
            providers,
            enabled: false,
            updated: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs(),
        })
    }
    fn append(&self, main: &mut Y) -> Result<()> {
        let y = parse(&self.body)?;
        let prefix = format!("[{}] ", self.name);
        let mut added = 0;
        for node in y["proxies"].as_sequence().into_iter().flatten() {
            if !node["dialer-proxy"].is_null()
                || matches!(
                    node["type"].as_str(),
                    Some("direct" | "reject" | "reject-drop" | "pass" | "dns")
                )
            {
                continue;
            }
            let name = node["name"].as_str().context("节点缺少名称")?;
            let mut copy = node.clone();
            copy["name"] = format!("{prefix}{name}").into();
            if main["proxies"].is_null() {
                main["proxies"] = Y::Sequence(vec![]);
            }
            main["proxies"]
                .as_sequence_mut()
                .context("主订阅节点列表无效")?
                .push(copy);
            added += 1;
        }
        if let Some(map) = y["proxy-providers"].as_mapping() {
            for (key, provider) in map {
                let name = format!("{prefix}{}", key.as_str().context("提供器名称无效")?);
                ensure!(
                    provider.is_mapping()
                        && (provider["override"].is_null() || provider["override"].is_mapping()),
                    "提供器配置无效"
                );
                ensure!(
                    provider["proxy"].is_null() || provider["proxy"] == "DIRECT",
                    "附加提供器依赖专属下载代理，请单独使用"
                );
                ensure!(
                    main["proxy-providers"].is_null() || main["proxy-providers"].is_mapping(),
                    "主订阅提供器无效"
                );
                ensure!(
                    main["proxy-providers"][&name].is_null(),
                    "提供器重名，请更改订阅名"
                );
                let mut copy = provider.clone();
                let old = provider["override"]["additional-prefix"]
                    .as_str()
                    .unwrap_or("");
                copy["override"]["additional-prefix"] = format!("{prefix}{old}").into();
                main["proxy-providers"][&name] = copy;
                added += 1;
            }
        }
        ensure!(added > 0, "{} 没有可合并的普通节点或提供器", self.name);
        Ok(())
    }
}

impl Profile {
    pub fn traffic_owners(&self) -> std::collections::HashMap<(bool, String), String> {
        let mut owners = std::collections::HashMap::new();
        for (i, f) in self.subscriptions.iter().enumerate() {
            if i != 0 && !f.enabled {
                continue;
            }
            let Ok(y) = parse(&f.body) else { continue };
            let prefix = if i == 0 {
                String::new()
            } else {
                format!("[{}] ", f.name)
            };
            let id = f.traffic_id();
            for node in y["proxies"].as_sequence().into_iter().flatten() {
                if matches!(
                    node["type"].as_str(),
                    Some("direct" | "reject" | "reject-drop" | "pass" | "dns")
                ) || (i != 0 && !node["dialer-proxy"].is_null())
                {
                    continue;
                }
                if let Some(name) = node["name"].as_str() {
                    owners.insert((false, format!("{prefix}{name}")), id.clone());
                }
            }
            if let Some(providers) = y["proxy-providers"].as_mapping() {
                for name in providers.keys().filter_map(Y::as_str) {
                    owners.insert((true, format!("{prefix}{name}")), id.clone());
                }
            }
        }
        owners
    }

    pub fn restore_feeds(&mut self) -> Result<()> {
        // Reopen the last validated result without executing JS during GUI startup.
        if !self.subscriptions.is_empty()
            && !self.source.is_empty()
            && self.scripts.iter().any(|s| s.enabled)
        {
            return Ok(());
        }
        if self.subscriptions.is_empty() && !self.source.is_empty() {
            let mut first = Feed::new(
                "原有订阅".into(),
                std::mem::take(&mut self.url),
                std::mem::take(&mut self.source),
            )?;
            first.updated = 0;
            first.enabled = true;
            self.subscriptions.push(first);
        }
        self.compose().map(|_| ())
    }
    // Keep the last validated script result alongside the original feeds.
    pub fn persist(&self, path: &Path) -> Result<()> {
        let mut disk = self.clone();
        if !disk.subscriptions.is_empty() && !disk.scripts.iter().any(|s| s.enabled) {
            disk.source.clear();
        }
        save(path, &disk)
    }
    pub fn compose(&mut self) -> Result<String> {
        let Some(first) = self.subscriptions.first() else {
            self.source.clear();
            return Ok(String::new());
        };
        let extra = self.subscriptions.iter().skip(1).filter(|s| s.enabled);
        self.source = if extra.clone().next().is_none() {
            first.body.clone()
        } else {
            let mut y = parse(&first.body)?;
            for feed in extra {
                feed.append(&mut y)?;
            }
            serde_yaml::to_string(&y)?
        };
        ensure!(
            self.source.len() <= 8 * 1024 * 1024,
            "合并配置超过 8 MiB，请减少参与的订阅"
        );
        crate::scripts::apply(&self.scripts, &first.name, &mut self.source)
    }
    pub fn change(
        &mut self,
        op: Change,
        mut fetch: impl FnMut(&str) -> Result<String>,
        mut check: impl FnMut(&str) -> Result<()>,
    ) -> Result<()> {
        let feeds = &mut self.subscriptions;
        let valid = |i: usize| ensure_index(i, feeds.len());
        match op {
            Change::Edit(index, name, url) => {
                if let Some(i) = index {
                    valid(i)?;
                }
                ensure!(!url.is_empty(), "请输入订阅地址");
                let name = if name.is_empty() {
                    url::Url::parse(&url)?
                        .host_str()
                        .context("无效地址")?
                        .to_string()
                } else {
                    name
                };
                ensure!(
                    name.chars().count() <= 48
                        && !name.contains([',', '[', ']'])
                        && !name.chars().any(char::is_control),
                    "名称最多 48 字，不可含英文逗号或方括号"
                );
                for (i, f) in feeds.iter().enumerate() {
                    if Some(i) != index {
                        ensure!(f.url != url, "该地址已保存，请直接更新");
                        ensure!(f.name != name, "订阅重名，请填写不同名称");
                    }
                }
                if let Some(i) = index
                    && feeds[i].url == url
                {
                    feeds[i].name = name;
                } else {
                    let body = fetch(&url)?;
                    check(&body)?;
                    let mut feed = Feed::new(name, url, body)?;
                    if let Some(i) = index {
                        feed.enabled = feeds[i].enabled;
                        feeds[i] = feed;
                    } else {
                        feeds.push(feed);
                    }
                }
            }
            Change::Refresh(index) => {
                if let Some(i) = index {
                    valid(i)?;
                }
                for (i, f) in feeds.iter_mut().enumerate() {
                    if index.is_some_and(|j| j != i) || f.url.is_empty() {
                        continue;
                    }
                    let body = fetch(&f.url).with_context(|| format!("{} 下载失败", f.name))?;
                    check(&body).with_context(|| format!("{} 校验失败", f.name))?;
                    let mut new = Feed::new(f.name.clone(), f.url.clone(), body)?;
                    new.enabled = f.enabled;
                    *f = new;
                }
            }
            Change::Primary(i, solo) => {
                valid(i)?;
                feeds.swap(0, i);
                if solo {
                    for f in feeds.iter_mut() {
                        f.enabled = false;
                    }
                } else if i != 0 {
                    feeds[i].enabled = true;
                }
            }
            Change::Toggle(i) => {
                valid(i)?;
                ensure!(i != 0, "主订阅始终启用");
                feeds[i].enabled = !feeds[i].enabled;
            }
            Change::Remove(i) => {
                valid(i)?;
                ensure!(i != 0 || feeds.len() == 1, "请先选择其他主订阅");
                feeds.remove(i);
            }
        }
        if let Some(first) = feeds.first_mut() {
            first.enabled = true;
        }
        self.compose().map(|_| ())
    }
}
fn ensure_index(i: usize, len: usize) -> Result<()> {
    ensure!(i < len, "订阅不存在");
    Ok(())
}
