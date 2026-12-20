//! Node group generation and smart selection scoring.
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Y;
use std::collections::{HashMap, VecDeque};

pub const SMART: &str = "RP · 智能优选";
pub const MANUAL: &str = "RP · 手动选择";
pub const GROUPS: [&str; 7] = [
    MANUAL,
    "RP · 延迟优选",
    "RP · 故障转移",
    "RP · 轮询",
    "RP · 一致性哈希",
    "RP · 会话保持",
    SMART,
];
pub const TARGET: &str = "https://www.gstatic.com/generate_204";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct Options {
    pub interval: u32,
    pub timeout: u32,
    pub tolerance: u32,
    pub failures: u32,
    pub include: String,
    pub exclude: String,
}
impl Default for Options {
    fn default() -> Self {
        Self {
            interval: 300,
            timeout: 5000,
            tolerance: 30,
            failures: 2,
            include: String::new(),
            exclude: String::new(),
        }
    }
}
fn tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split([',', '，'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
}
// Provider names are resolved by Mihomo. Escape keywords before passing them to regexp2.
pub fn pattern(text: &str) -> String {
    let words = tokens(text)
        .map(|word| {
            let mut result = String::new();
            for c in word.chars() {
                if r"\.^$|?*+()[]{}".contains(c) {
                    result.push('\\')
                }
                result.push(c);
            }
            result
        })
        .collect::<Vec<_>>();
    if words.is_empty() {
        String::new()
    } else {
        format!("(?i)({})", words.join("|"))
    }
}
impl Options {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            (30..=3600).contains(&self.interval)
                && (1000..=15000).contains(&self.timeout)
                && self.tolerance <= 1000
                && (1..=10).contains(&self.failures),
            "策略参数超出范围"
        );
        for s in [&self.include, &self.exclude] {
            ensure!(
                s.len() <= 2048 && !s.contains('`'),
                "筛选条件过长或包含反引号"
            );
        }
        Ok(())
    }
    fn accepts(&self, name: &str) -> bool {
        let lower = name.to_lowercase();
        let matches = |s: &str| tokens(s).any(|t| lower.contains(&t.to_lowercase()));
        (tokens(&self.include).next().is_none() || matches(&self.include))
            && !matches(&self.exclude)
    }
    pub fn inject(&self, cfg: &mut Y) -> Result<()> {
        self.validate()?;
        let mut names = vec![];
        for node in cfg["proxies"].as_sequence().into_iter().flatten() {
            if let Some(n) = node["name"].as_str() {
                ensure!(!GROUPS.contains(&n), "订阅节点与内置策略重名：{n}");
                if !matches!(
                    node["type"].as_str(),
                    Some("direct" | "reject" | "reject-drop" | "pass" | "dns")
                ) && node["dialer-proxy"].is_null()
                {
                    names.push(n.to_owned());
                }
            }
        }
        let providers: Vec<_> = cfg["proxy-providers"]
            .as_mapping()
            .into_iter()
            .flat_map(|map| map.keys())
            .filter_map(Y::as_str)
            .map(str::to_owned)
            .collect();
        if names.is_empty() && providers.is_empty() {
            return Ok(());
        }
        let candidates: Vec<_> = names.iter().filter(|n| self.accepts(n)).collect();
        ensure!(
            !candidates.is_empty() || !providers.is_empty(),
            "筛选后没有候选节点，请调整策略中的地区或排除名单"
        );
        if cfg["proxy-groups"].is_null() {
            cfg["proxy-groups"] = Y::Sequence(vec![]);
        }
        let Some(groups) = cfg["proxy-groups"].as_sequence_mut() else {
            anyhow::bail!("proxy-groups 必须是列表")
        };
        for g in groups.iter_mut() {
            if let Some(name) = g["name"].as_str() {
                ensure!(!GROUPS.contains(&name), "订阅与内置策略重名：{name}");
            }
            // Do not put a static member ahead of a provider-only group's default.
            if g["type"] == "select"
                && let Some(items) = g["proxies"].as_sequence_mut()
                && !items.is_empty()
            {
                items.extend(GROUPS.map(Y::from));
            }
        }
        for (i, name) in GROUPS.iter().enumerate() {
            let mut group = Y::Mapping(Default::default());
            group["name"] = Y::from(*name);
            group["type"] = Y::from(match i {
                1 => "url-test",
                2 => "fallback",
                3..=5 => "load-balance",
                _ => "select",
            });
            group["empty-fallback"] = "REJECT".into();
            group["exclude-type"] = "Direct|Reject|Pass|Dns".into();
            if i == 0 {
                group["proxies"] = serde_yaml::to_value(&names)?;
            } else {
                group["proxies"] = serde_yaml::to_value(&candidates)?;
                group["filter"] = pattern(&self.include).into();
                group["exclude-filter"] = pattern(&self.exclude).into();
            }
            if !providers.is_empty() {
                group["use"] = serde_yaml::to_value(&providers)?;
            }
            if (1..=5).contains(&i) {
                group["url"] = TARGET.into();
                group["interval"] = self.interval.into();
                group["timeout"] = self.timeout.into();
                group["lazy"] = true.into();
                group["max-failed-times"] = self.failures.into();
            }
            if i == 1 {
                group["tolerance"] = self.tolerance.into();
            }
            if (3..=5).contains(&i) {
                group["strategy"] =
                    Y::from(["round-robin", "consistent-hashing", "sticky-sessions"][i - 3]);
            }
            groups.push(group);
        }
        Ok(())
    }
}

#[derive(Default)]
struct History {
    recent: VecDeque<u32>,
    total: u64,
    success: u64,
    misses: u32,
}
impl History {
    fn record(&mut self, ms: u32) {
        self.total += 1;
        if ms > 0 {
            self.success += 1;
            self.misses = 0
        } else {
            self.misses += 1
        }
        self.recent.push_back(ms);
        if self.recent.len() > 20 {
            self.recent.pop_front();
        }
    }
    fn mean(&self) -> f64 {
        self.recent.iter().map(|&v| v as f64).sum::<f64>()
            / self.recent.iter().filter(|&&v| v > 0).count().max(1) as f64
    }
    fn score(&self) -> f64 {
        let mean = self.mean();
        let ok = self.recent.iter().filter(|&&v| v > 0).count() as f64;
        let jitter = (self
            .recent
            .iter()
            .filter(|&&v| v > 0)
            .map(|&v| (v as f64 - mean).powi(2))
            .sum::<f64>()
            / ok.max(1.))
        .sqrt();
        40. * ok / self.recent.len() as f64
            + 30. / (1. + mean / 150.)
            + 20. / (1. + jitter / 50.)
            + 10. * self.success as f64 / self.total as f64
    }
}
#[derive(Default)]
pub struct Ranking(HashMap<String, History>);
impl Ranking {
    pub fn choose(
        &mut self,
        options: &Options,
        current: &str,
        results: &HashMap<String, u32>,
    ) -> Option<String> {
        self.0.retain(|k, _| results.contains_key(k));
        for (name, &ms) in results {
            self.0.entry(name.clone()).or_default().record(ms);
        }
        let (best, top) = self
            .0
            .iter()
            .filter(|(_, h)| h.misses == 0)
            .max_by(|(a, x), (b, y)| x.score().total_cmp(&y.score()).then_with(|| b.cmp(a)))?;
        if let Some(old) = self.0.get(current) {
            if old.misses > 0 && old.misses < options.failures {
                return None;
            }
            if old.misses == 0
                && (top.score() <= old.score()
                    || ((old.mean() - top.mean()) < options.tolerance as f64
                        && top.score() - old.score() < 5.))
            {
                return None;
            }
        }
        (best != current).then(|| best.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn failover_and_hysteresis() {
        let mut rank = Ranking::default();
        let opts = Options::default();
        let round = |a, b| HashMap::from([("A".to_owned(), a), ("B".to_owned(), b)]);
        assert_eq!(rank.choose(&opts, "A", &round(50, 40)), None);
        assert_eq!(rank.choose(&opts, "A", &round(0, 40)), None);
        assert_eq!(rank.choose(&opts, "A", &round(0, 40)), Some("B".into()));
        assert_eq!(rank.choose(&opts, "B", &round(0, 0)), None);
        assert_eq!(
            Ranking::default().choose(&opts, "A", &round(300, 50)),
            Some("B".into())
        );
    }
    #[test]
    fn filters_and_original_order() -> Result<()> {
        let mut cfg: Y = serde_yaml::from_str(
            "proxies: [{name: HK.1}, {name: HK.2}, {name: JP}]\nproxy-groups: [{name: original, type: select, proxies: [JP, HK.1]}]",
        )?;
        let opts = Options {
            include: "hk.".into(),
            exclude: ".2".into(),
            ..Default::default()
        };
        opts.inject(&mut cfg)?;
        assert_eq!(cfg["proxy-groups"][0]["proxies"][0], "JP");
        assert_eq!(
            cfg["proxy-groups"][1]["proxies"]
                .as_sequence()
                .unwrap()
                .len(),
            3
        );
        assert_eq!(
            cfg["proxy-groups"][2]["proxies"]
                .as_sequence()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(cfg["proxy-groups"][2]["filter"], r"(?i)(hk\.)");
        Ok(())
    }
}
