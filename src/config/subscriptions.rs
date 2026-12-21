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
    #[serde(default)]
    pub plan: Option<Plan>,
}

pub struct Download {
    pub body: String,
    pub plan: Plan,
}

#[derive(Clone, Default, Debug, PartialEq, Serialize, Deserialize)]
pub struct Plan {
    pub upload: Option<u64>,
    pub download: Option<u64>,
    pub total: Option<u64>,
    pub expire: Option<i64>,
    pub interval_hours: Option<u32>,
    pub remaining_label: Option<String>,
    pub expiry_label: Option<String>,
}

impl Plan {
    pub fn from_headers(info: Option<&str>, interval: Option<&str>) -> Self {
        let mut plan = Self {
            interval_hours: interval
                .and_then(|s| s.trim().parse().ok())
                .filter(|&h| h > 0),
            ..Default::default()
        };
        for field in info.unwrap_or_default().split([';', ',']) {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            let Ok(n) = value.trim().parse::<u64>() else {
                continue;
            };
            match key.trim().to_ascii_lowercase().as_str() {
                "upload" => plan.upload = Some(n),
                "download" => plan.download = Some(n),
                "total" if n > 0 => plan.total = Some(n),
                "expire" if (1..=253_402_300_799).contains(&n) => plan.expire = Some(n as i64),
                _ => (),
            }
        }
        plan
    }
    pub fn used(&self) -> Option<u64> {
        self.upload?.checked_add(self.download?)
    }
    pub fn remaining(&self) -> Option<u64> {
        Some(self.total?.saturating_sub(self.used()?))
    }
    fn fill_from_nodes(&mut self, y: &Y) {
        use regex::Regex;
        use std::sync::LazyLock;
        static LEFT: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^(?:剩余流量|流量剩余|剩餘流量|remaining traffic)\s*[:：]?\s*",
                r"(\d{1,16}(?:\.\d{1,6})?\s*(?:[kmgtpe]i?)?b|不限量|无限流量|无限|不限)(?:\s|$|/)"
            ))
            .unwrap()
        });
        static EXPIRY: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(concat!(
                r"(?i)^(?:套餐到期(?:时间)?|到期时间|过期时间|有效期至|到期|expires?)\s*[:：]?\s*",
                r"(\d{4}[-/]\d{1,2}[-/]\d{1,2}|永久有效|长期有效|永不过期|永久)(?:\s|$)"
            ))
            .unwrap()
        });
        for node in y["proxies"].as_sequence().into_iter().flatten() {
            if (self.remaining().is_some() || self.remaining_label.is_some())
                && (self.expire.is_some() || self.expiry_label.is_some())
            {
                break;
            }
            let Some(name) = node["name"].as_str() else {
                continue;
            };
            let name = name.trim_start_matches(|c: char| !c.is_alphanumeric());
            if self.remaining().is_none()
                && self.remaining_label.is_none()
                && let Some(c) = LEFT.captures(name)
            {
                self.remaining_label = Some(c[1].to_owned());
            }
            if self.expire.is_none()
                && self.expiry_label.is_none()
                && let Some(c) = EXPIRY.captures(name)
            {
                let text = c[1].replace('/', "-");
                if !text.starts_with(|c: char| c.is_ascii_digit())
                    || chrono::NaiveDate::parse_from_str(&text, "%Y-%m-%d").is_ok()
                {
                    self.expiry_label = Some(text);
                }
            }
        }
    }
}

#[derive(Serialize, Deserialize)]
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

    fn new(name: String, url: String, data: Download) -> Result<Self> {
        let Download { body, mut plan } = data;
        let y = parse(&body)?;
        let nodes = y["proxies"].as_sequence().map_or(0, Vec::len);
        let providers = y["proxy-providers"].as_mapping().map_or(0, |m| m.len());
        ensure!(nodes + providers > 0, "订阅没有节点或提供器");
        plan.fill_from_nodes(&y);
        Ok(Self {
            plan: Some(plan),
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
        // Older profiles kept the YAML but not the response headers.
        for feed in &mut self.subscriptions {
            if feed.plan.is_none()
                && let Ok(y) = parse(&feed.body)
            {
                let mut plan = Plan::default();
                plan.fill_from_nodes(&y);
                if plan != Plan::default() {
                    feed.plan = Some(plan);
                }
            }
        }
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
                Download {
                    body: std::mem::take(&mut self.source),
                    plan: Plan::default(),
                },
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
        mut fetch: impl FnMut(&str) -> Result<Download>,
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
                    let data = fetch(&url)?;
                    check(&data.body)?;
                    let mut feed = Feed::new(name, url, data)?;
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
                    let data = fetch(&f.url).with_context(|| format!("{} 下载失败", f.name))?;
                    check(&data.body).with_context(|| format!("{} 校验失败", f.name))?;
                    let mut new = Feed::new(f.name.clone(), f.url.clone(), data)?;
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

#[test]
fn plan_metadata_roundtrip_and_refresh() -> Result<()> {
    let mut profile = Profile::default();
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("profile.json");
    let body = "proxies: [{name: '剩余流量：2.5 GB', type: direct}, {name: '套餐到期：2027-02-03', type: direct}]";
    let data = |header| Download {
        body: body.into(),
        plan: Plan::from_headers(header, None),
    };
    let url = "https://example.org/sub";
    profile.change(
        Change::Edit(None, "Test".into(), url.into()),
        |_| {
            Ok(data(Some(
                "Upload = 20; DOWNLOAD=100; total=110; expire=1893456000",
            )))
        },
        |_| Ok(()),
    )?;
    profile.persist(&path)?;
    let mut restored = crate::profile::load(&path)?;
    let plan = restored.subscriptions[0].plan.as_ref().unwrap();
    assert_eq!(plan.remaining(), Some(0));
    assert_eq!(plan.remaining_label, None);
    assert_eq!(plan.expiry_label, None);
    restored.change(
        Change::Refresh(None),
        |_| Ok(data(Some("download=bad; total=0; expire=0"))),
        |_| Ok(()),
    )?;
    let plan = restored.subscriptions[0].plan.as_ref().unwrap();
    assert_eq!(plan.remaining(), None);
    assert_eq!(plan.remaining_label.as_deref(), Some("2.5 GB"));
    assert_eq!(plan.expiry_label.as_deref(), Some("2027-02-03"));
    let mut legacy = serde_json::to_value(&restored.subscriptions[0])?;
    legacy.as_object_mut().unwrap().remove("plan");
    assert!(serde_json::from_value::<Feed>(legacy)?.plan.is_none());
    Ok(())
}
