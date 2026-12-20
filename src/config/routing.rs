//! Routing plans, rule generation and offline prediction.
use crate::strategy::{self, GROUPS, SMART};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Y;
use std::collections::{BTreeMap, HashMap};

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plans_keep_order_and_do_not_leak_subscription() -> Result<()> {
        let mut p=crate::profile::Profile{source:"proxies: [{name: JP, type: socks5, server: 127.0.0.1, port: 1}]\nrules: ['MATCH,JP']".into(),url:"secret".into(),..Default::default()};
        p.routes.active = Plan::preset(3);
        p.routes.active.text = "# OFF DOMAIN,demo,REJECT\nDOMAIN-SUFFIX,example.org,DIRECT".into();
        let cfg = p.config(false, 1, "", p.network.port)?;
        let rows = cfg["rules"].as_sequence().unwrap();
        assert_eq!(rows[0], "DOMAIN-SUFFIX,example.org,DIRECT");
        assert_eq!(rows.last().unwrap().as_str(), Some("MATCH,RP · 智能优选"));
        assert!(
            cfg["rule-providers"]["RP-geosite-youtube"]["url"]
                .as_str()
                .unwrap()
                .ends_with("youtube.mrs")
        );
        assert!(!serde_json::to_string(&p.routes.active)?.contains("secret"));
        Ok(())
    }
    #[test]
    fn match_and_classify() -> Result<()> {
        let lines = [
            "PROCESS-NAME,steam.exe,DIRECT",
            "DOMAIN-SUFFIX,example.com,REJECT",
            "IP-CIDR,10.0.0.0/8,DIRECT,no-resolve",
            "RULE-SET,other,REJECT",
            "MATCH,GLOBAL",
        ]
        .map(String::from);
        assert_eq!(preview(&lines, "a.example.com", "", "", "TCP")?.1, "REJECT");
        assert_eq!(
            preview(&lines, "a.example.com", "Steam.exe", "", "TCP")?.1,
            "DIRECT"
        );
        assert_eq!(preview(&lines, "10.1.1.1", "", "", "TCP")?.1, "DIRECT");
        assert!(preview(&lines, "fakeexample.com", "", "", "TCP")?.2);
        assert_eq!(region_of("🇯🇵 03"), "日本");
        assert_eq!(region_of("HK01"), "香港");
        assert_eq!(region_of("default"), "其他");
        Ok(())
    }
}

pub const PRESETS: [&str; 5] = ["跟随订阅", "国内直连", "国外代理", "精细化分流", "自定义"];
// More specific services must precede their parent domain sets.
pub const CATEGORIES: [(&str, &str); 19] = [
    ("局域网域名", "private"),
    ("局域网 IP", "ip:private"),
    ("广告", "category-ads-all"),
    ("AI 服务", "category-ai-!cn"),
    ("YouTube", "youtube"),
    ("Google", "google"),
    ("Telegram", "telegram"),
    ("Telegram IP", "ip:telegram"),
    ("GitHub", "github"),
    ("Microsoft", "microsoft"),
    ("Apple", "apple"),
    ("Steam", "steam"),
    ("Netflix", "netflix"),
    ("Spotify", "spotify"),
    ("TikTok", "tiktok"),
    ("Discord", "discord"),
    ("国内域名", "cn"),
    ("国内 IP", "ip:cn"),
    ("境外域名", "geolocation-!cn"),
];
pub const REGIONS: [(&str, &str); 9] = [
    ("香港", r"香港|港区|🇭🇰|Hong[ -]?Kong|\bHK\b|^HK\d"),
    ("台湾", r"台湾|臺灣|台北|🇹🇼|Taiwan|\bTW\b|^TW\d"),
    ("日本", r"日本|东京|大阪|🇯🇵|Japan|Tokyo|\bJP\b|^JP\d"),
    ("新加坡", r"新加坡|狮城|🇸🇬|Singapore|\bSG\b|^SG\d"),
    (
        "美国",
        r"美国|美國|洛杉矶|西雅图|🇺🇸|United States|\bUSA?\b|^US\d",
    ),
    ("韩国", r"韩国|韓國|首尔|🇰🇷|Korea|\bKR\b|^KR\d"),
    (
        "欧洲",
        r"欧洲|英国|德国|法国|荷兰|意大利|西班牙|瑞士|瑞典|🇬🇧|🇩🇪|🇫🇷|🇳🇱|🇮🇹|🇪🇸|🇨🇭|🇸🇪|\b(UK|GB|DE|FR|NL|IT|ES|CH|SE|EU)\b",
    ),
    ("加拿大", r"加拿大|🇨🇦|Canada|\bCA\b|^CA\d"),
    ("其他", ""),
];
pub fn region_name(label: &str) -> String {
    format!("RP · {label}节点")
}
pub fn region_of(name: &str) -> &'static str {
    static RE: std::sync::OnceLock<Vec<regex::Regex>> = std::sync::OnceLock::new();
    let patterns = RE.get_or_init(|| {
        REGIONS
            .iter()
            .map(|(_, p)| regex::Regex::new(&format!("(?i){p}")).unwrap())
            .collect()
    });
    REGIONS[patterns
        .iter()
        .position(|r| r.is_match(name))
        .unwrap_or(REGIONS.len() - 1)]
    .0
}
#[derive(Default, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Book {
    pub active: Plan,
    pub others: Vec<Plan>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Plan {
    pub name: String,
    pub follow: bool,
    pub text: String,
    pub fallback: String,
    pub categories: BTreeMap<String, String>,
    pub providers: Vec<Provider>,
    pub regions: BTreeMap<String, usize>,
    pub overrides: BTreeMap<String, String>,
}
#[derive(Clone, Serialize, Deserialize, PartialEq)]
pub struct Provider {
    pub name: String,
    pub url: String,
    pub behavior: String,
    pub format: String,
    pub interval: u32,
    pub target: String,
}
impl Default for Provider {
    fn default() -> Self {
        Self {
            name: String::new(),
            url: String::new(),
            behavior: "domain".into(),
            format: "mrs".into(),
            interval: 86400,
            target: "DIRECT".into(),
        }
    }
}
impl Default for Plan {
    fn default() -> Self {
        Self::preset(0)
    }
}
impl Plan {
    pub fn preset(i: usize) -> Self {
        let mut p = Self {
            name: PRESETS[i].into(),
            follow: i == 0,
            text: String::new(),
            fallback: match i {
                1 | 3 => SMART,
                2 => "DIRECT",
                _ => "GLOBAL",
            }
            .into(),
            categories: BTreeMap::new(),
            providers: vec![],
            regions: BTreeMap::new(),
            overrides: BTreeMap::new(),
        };
        if (1..=3).contains(&i) {
            for (_, key) in CATEGORIES {
                let target = match key {
                    "private" | "ip:private" => "DIRECT",
                    "category-ads-all" if i == 3 => "REJECT",
                    "cn" | "ip:cn" if i != 2 => "DIRECT",
                    "geolocation-!cn" if i == 2 => SMART,
                    "category-ads-all" | "geolocation-!cn" => continue,
                    _ if i == 3 => SMART,
                    _ => continue,
                };
                p.categories.insert(key.into(), target.into());
            }
        }
        p
    }
    pub fn smart_groups(&self) -> Vec<String> {
        let mut groups = vec![SMART.into()];
        groups.extend(
            self.regions
                .iter()
                .filter(|(_, v)| **v == 6)
                .map(|(k, _)| region_name(k)),
        );
        groups
    }
    pub fn uses(&self, name: &str) -> bool {
        self.text
            .lines()
            .any(|l| !l.trim_start().starts_with('#') && l.contains(name))
            || self.categories.values().any(|t| t == name)
            || self.providers.iter().any(|p| p.target == name)
            || (!self.follow && self.fallback == name)
    }
    fn add_regions(&self, cfg: &mut Y, opts: &strategy::Options) -> Result<()> {
        if self.regions.is_empty() {
            return Ok(());
        }
        let groups = cfg["proxy-groups"]
            .as_sequence_mut()
            .context("没有可以分区的代理节点")?;
        for (label, &kind) in &self.regions {
            let idx = REGIONS
                .iter()
                .position(|(r, _)| *r == label)
                .context("无效地区")?;
            let template = *GROUPS.get(kind).context("无效地区策略")?;
            let mut group = groups
                .iter()
                .find(|g| g["name"] == template)
                .context("缺少地区策略所需的普通节点")?
                .clone();
            let name = region_name(label);
            ensure!(
                !groups.iter().any(|g| g["name"] == name),
                "策略组重名：{name}"
            );
            group["name"] = name.clone().into();
            let list = group["proxies"].as_sequence_mut().context("缺少候选列表")?;
            list.retain(|v| {
                let n = v.as_str().unwrap_or_default();
                self.overrides
                    .get(n)
                    .map(String::as_str)
                    .unwrap_or_else(|| region_of(n))
                    == label
            });
            let has_static = !list.is_empty();
            if !has_static && group["use"].is_null() {
                group["proxies"] = Y::Sequence(vec!["REJECT".into()]);
            }
            let mut region = if label == "其他" {
                format!(
                    "^(?!.*(?:{})).*$",
                    REGIONS[..idx]
                        .iter()
                        .map(|(_, re)| *re)
                        .collect::<Vec<_>>()
                        .join("|")
                )
            } else {
                format!(".*(?:{}).*", REGIONS[idx].1)
            };
            let fixed = |yes: bool| {
                self.overrides
                    .iter()
                    .filter(|(_, r)| (*r == label) == yes)
                    .map(|(n, _)| regex::escape(n))
                    .collect::<Vec<_>>()
                    .join("|")
            };
            let include = fixed(true);
            let exclude = fixed(false);
            ensure!(
                !include.contains('`') && !exclude.contains('`'),
                "修正名称不能包含反引号"
            );
            if !include.is_empty() {
                region = format!("(?:{region}|(?:{include})$)");
            }
            let not = if exclude.is_empty() {
                String::new()
            } else {
                format!("(?!(?:{exclude})$)")
            };
            let global = if kind != 0 && !opts.include.trim().is_empty() {
                format!("(?=.*{})", strategy::pattern(&opts.include))
            } else {
                String::new()
            };
            group["filter"] = format!("(?i)^{not}{global}{region}").into();
            for g in groups.iter_mut() {
                if g["type"] == "select"
                    && let Some(items) = g["proxies"].as_sequence_mut()
                    && items.iter().any(|v| *v == SMART)
                {
                    items.push(name.clone().into());
                }
            }
            groups.push(group);
        }
        Ok(())
    }
    pub fn apply(&self, cfg: &mut Y, legacy: &str, opts: &strategy::Options) -> Result<()> {
        ensure!(
            !self.name.trim().is_empty()
                && self.text.len() <= 1024 * 1024
                && self.providers.len() <= 100,
            "方案名称为空或规则数量超限"
        );
        self.add_regions(cfg, opts)?;
        let mut rules = vec![];
        for (i, line) in legacy.lines().chain(self.text.lines()).enumerate() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            ensure!(
                line.contains(',') && !line.ends_with(','),
                "自定义规则第 {} 行不完整",
                i + 1
            );
            rules.push(Y::from(line));
        }
        if !self.follow {
            cfg["rules"] = Y::Sequence(vec![]);
            cfg["rule-providers"] = Y::Mapping(Default::default());
            cfg.as_mapping_mut().unwrap().remove("sub-rules");
        }
        for provider in &self.providers {
            provider.add(cfg, &mut rules)?;
        }
        for (_, key) in CATEGORIES {
            let Some(target) = self.categories.get(key) else {
                continue;
            };
            let (dir, id, behavior) = if let Some(code) = key.strip_prefix("ip:") {
                ("geoip", code, "ipcidr")
            } else {
                ("geosite", key, "domain")
            };
            let name = format!("RP-{dir}-{id}");
            Provider{
                name:name.clone(),
                url:format!("https://raw.githubusercontent.com/MetaCubeX/meta-rules-dat/meta/geo/{dir}/{id}.mrs"),
                behavior:behavior.into(),target:target.clone(),..Provider::default()
            }.add(cfg,&mut rules)?;
            cfg["rule-providers"][&name]["path"] = format!("./rules/{name}.mrs").into();
        }
        if !cfg["rules"].is_null() {
            rules.extend(
                cfg["rules"]
                    .as_sequence()
                    .context("rules 必须是列表")?
                    .iter()
                    .cloned(),
            );
        }
        if !rules.iter().any(|v| {
            v.as_str()
                .is_some_and(|s| s.starts_with("MATCH,") || s.starts_with("FINAL,"))
        }) {
            rules.push(format!("MATCH,{}", self.fallback).into());
        }
        cfg["rules"] = Y::Sequence(rules);
        Ok(())
    }
}
impl Provider {
    fn add(&self, cfg: &mut Y, rules: &mut Vec<Y>) -> Result<()> {
        let name = self.name.trim();
        ensure!(
            !name.is_empty()
                && !name.contains([',', '/', '\\', '\n'])
                && !matches!(name, "." | ".."),
            "规则集名称无效"
        );
        ensure!(
            url::Url::parse(&self.url)?.scheme() == "https",
            "规则集需要 HTTPS 直链"
        );
        ensure!(
            matches!(self.behavior.as_str(), "domain" | "ipcidr" | "classical")
                && matches!(self.format.as_str(), "mrs" | "text" | "yaml")
                && !(self.format == "mrs" && self.behavior == "classical")
                && self.interval >= 300,
            "规则集 {name} 格式或周期无效"
        );
        if cfg["rule-providers"].is_null() {
            cfg["rule-providers"] = Y::Mapping(Default::default());
        }
        ensure!(
            cfg["rule-providers"].is_mapping() && cfg["rule-providers"][name].is_null(),
            "规则集重名：{name}"
        );
        cfg["rule-providers"][name] = serde_yaml::to_value(
            serde_json::json!({"type":"http","behavior":self.behavior,"format":self.format,"url":self.url,"interval":self.interval}),
        )?;
        if !self.target.is_empty() {
            rules.push(
                format!(
                    "RULE-SET,{name},{}{}",
                    self.target,
                    if self.behavior == "ipcidr" {
                        ",no-resolve"
                    } else {
                        ""
                    }
                )
                .into(),
            );
        }
        Ok(())
    }
}
pub fn warnings(text: &str) -> Vec<String> {
    let mut seen = HashMap::new();
    let mut out = vec![];
    for (i, l) in text.lines().enumerate() {
        let line = l.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut fields = line.split(',');
        let kind = fields.next().unwrap_or("");
        if matches!(kind, "MATCH" | "FINAL") {
            out.push(format!("第 {} 行将覆盖之后的规则", i + 1));
            continue;
        }
        if let Some(value) = fields.next()
            && let Some(first) = seen.insert((kind, value), i + 1)
        {
            out.push(format!("第 {first}、{} 行条件重复，前者优先", i + 1));
        }
    }
    out
}

// Only built-in catalog names map to disk. No request field becomes a path or command.
pub fn lookup(
    dir: &std::path::Path,
    exe: &std::path::Path,
    name: &str,
    host: &str,
) -> Result<Option<bool>> {
    use std::{
        io::{BufRead, BufReader},
        process::{Command, Stdio},
    };
    let ip = host.parse::<std::net::IpAddr>().ok();
    for (_, key) in CATEGORIES {
        let (group, id, kind) = if let Some(code) = key.strip_prefix("ip:") {
            ("geoip", code, "ipcidr")
        } else {
            ("geosite", key, "domain")
        };
        let safe = format!("RP-{group}-{id}");
        if safe != name {
            continue;
        }
        if (kind == "ipcidr") != ip.is_some() {
            return Ok(Some(false));
        }
        let file = dir.join("rules").join(format!("{safe}.mrs"));
        if !file.is_file() {
            return Ok(None);
        }
        let dump = tempfile::NamedTempFile::new_in(dir)?;
        let mut cmd = Command::new(exe);
        cmd.args(["convert-ruleset", kind, "mrs"])
            .arg(file)
            .arg(dump.path())
            .current_dir(dir)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .stdout(Stdio::null());
        if !crate::platform::spawn(&mut cmd)?.wait()?.success() {
            return Ok(None);
        }
        for line in BufReader::new(dump.as_file()).lines() {
            let value = line?;
            if let Some(addr) = ip {
                if value
                    .parse::<ipnet::IpNet>()
                    .is_ok_and(|n| n.contains(&addr))
                {
                    return Ok(Some(true));
                }
            } else if let Some(suffix) = value.strip_prefix("+.") {
                if host == suffix
                    || host
                        .strip_suffix(suffix)
                        .is_some_and(|rest| rest.ends_with('.'))
                {
                    return Ok(Some(true));
                }
            } else if value == host {
                return Ok(Some(true));
            }
        }
        return Ok(Some(false));
    }
    Ok(None)
}
#[cfg(test)]
fn preview(
    rules: &[String],
    host: &str,
    process: &str,
    port: &str,
    network: &str,
) -> Result<(String, String, bool)> {
    predict(rules, host, process, port, network, |_, _| None)
}
pub fn predict(
    rules: &[String],
    host: &str,
    process: &str,
    port: &str,
    network: &str,
    mut check: impl FnMut(&str, &str) -> Option<bool>,
) -> Result<(String, String, bool)> {
    let host = host.trim().trim_end_matches('.').to_lowercase();
    ensure!(
        !host.is_empty() || !process.is_empty() || !port.is_empty(),
        "请输入域名、IP、进程或端口"
    );
    let ip = host.parse::<std::net::IpAddr>().ok();
    let mut uncertain = false;
    for (index, line) in rules.iter().enumerate() {
        let f: Vec<_> = line.split(',').map(str::trim).collect();
        if f.len() < 2 {
            continue;
        }
        let v = f[1];
        let matches=match f[0]{
            "RULE-SET"=>match check(v,&host){Some(hit)=>hit,None=>{uncertain=true;false}},
            "DOMAIN"=>host==v.to_lowercase(),
            "DOMAIN-SUFFIX"=>host==v.to_lowercase()||host.ends_with(&format!(".{}",v.to_lowercase())),
            "DOMAIN-KEYWORD"=>host.contains(&v.to_lowercase()),
            "DOMAIN-REGEX"=>regex::Regex::new(v)?.is_match(&host),
            "PROCESS-NAME"=>process.rsplit(['\\','/']).next().is_some_and(|n|n.eq_ignore_ascii_case(v)),
            "PROCESS-PATH"=>process.eq_ignore_ascii_case(v),
            "NETWORK"=>network.eq_ignore_ascii_case(v),
            "DST-PORT"=>v.split('/').any(|part|match part.split_once('-'){
                Some((a,b))=>matches!((a.parse::<u16>(),b.parse::<u16>(),port.parse::<u16>()),(Ok(a),Ok(b),Ok(n)) if (a..=b).contains(&n)),
                None=>part==port,
            }),
            "IP-CIDR"|"IP-CIDR6"=>{if ip.is_none()&&!f.contains(&"no-resolve"){uncertain=true}
                ip.is_some_and(|addr|v.parse::<ipnet::IpNet>().is_ok_and(|net|net.contains(&addr)))},
            "MATCH"|"FINAL"=>true,
            _=>{uncertain=true;false}
        };
        if matches {
            let target = if matches!(f[0], "MATCH" | "FINAL") {
                v
            } else {
                f.get(2).context("缺少出口")?
            };
            return Ok((
                format!("第 {} 条：{line}", index + 1),
                target.into(),
                uncertain,
            ));
        }
    }
    bail!("没有可在本地判断的匹配项")
}
