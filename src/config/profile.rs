//! Persisted profile and generation of the restricted Mihomo configuration.
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Y;
use std::{fs, io::Write, path::Path};

#[derive(Default, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Profile {
    pub network: Network,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub scripts: Vec<crate::scripts::Script>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub subscriptions: Vec<crate::subscriptions::Feed>,
    pub routes: crate::routing::Book,
    pub strategy: crate::strategy::Options,
    pub url: String,
    pub source: String,
    pub extra: String,
    pub mode: usize,
}
#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Network {
    pub port: u16,
    pub lan: bool,
}
impl Default for Network {
    fn default() -> Self {
        Self {
            port: 7890,
            lan: false,
        }
    }
}
impl Network {
    pub fn check(self) -> Result<()> {
        ensure!(self.port != 0, "代理端口范围为 1–65535");
        let address = if self.lan { "0.0.0.0" } else { "127.0.0.1" };
        let _tcp = std::net::TcpListener::bind((address, self.port))
            .with_context(|| format!("TCP 端口 {} 已占用或不可用", self.port))?;
        let _udp = std::net::UdpSocket::bind((address, self.port))
            .with_context(|| format!("UDP 端口 {} 已占用或不可用", self.port))?;
        Ok(())
    }
}

pub const MODES: [&str; 3] = ["rule", "global", "direct"];

pub fn save(path: &Path, data: &impl Serialize) -> Result<()> {
    let mut f = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    f.write_all(&serde_json::to_vec(data)?)?;
    f.as_file().sync_all()?;
    f.persist(path)?;
    Ok(())
}

pub fn load(path: &Path) -> Result<Profile> {
    if !path.try_exists()? {
        return Ok(Profile::default());
    }
    let mut p: Profile = serde_json::from_slice(&fs::read(path)?)?;
    ensure!(p.mode < 3, "模式设置无效");
    p.restore_feeds()?;
    if !p.extra.is_empty() {
        p.routes.active.text = std::mem::take(&mut p.extra);
    }
    Ok(p)
}

impl Profile {
    /// Launch and reload transfer only the data needed to rebuild the active configuration.
    pub fn for_service(&self) -> Self {
        Self {
            network: self.network,
            source: self.source.clone(),
            mode: self.mode,
            extra: self.extra.clone(),
            strategy: self.strategy.clone(),
            routes: crate::routing::Book {
                active: self.routes.active.clone(),
                others: Vec::new(),
            },
            ..Self::default()
        }
    }

    pub fn config(&self, tun: bool, controller: u16, secret: &str, port: u16) -> Result<Y> {
        let mut input: Y = serde_yaml::from_str(&self.source).context("订阅不是有效的 YAML")?;
        input.apply_merge()?;
        let mut cfg: Y = serde_yaml::from_str(
            "
allow-lan: false
bind-address: '127.0.0.1'
profile: {store-selected: true}
log-level: info
dns:
  enable: true
  enhanced-mode: fake-ip
  nameserver: [https://1.1.1.1/dns-query, https://dns.alidns.com/dns-query]
tun:
  stack: mixed
  auto-route: true
  auto-detect-interface: true
  dns-hijack: ['any:53']
",
        )?;
        ensure!(port != 0, "无效的混合端口");
        cfg["mixed-port"] = port.into();
        if self.network.lan {
            cfg["allow-lan"] = true.into();
            cfg["bind-address"] = "0.0.0.0".into();
            cfg["lan-allowed-ips"] = serde_yaml::to_value([
                "127.0.0.0/8",
                "10.0.0.0/8",
                "172.16.0.0/12",
                "192.168.0.0/16",
                "::1/128",
            ])?;
        }
        cfg["external-controller"] = format!("127.0.0.1:{controller}").into();
        cfg["secret"] = secret.into();
        cfg["tun"]["enable"] = tun.into();
        cfg["mode"] = MODES[self.mode].into();
        cfg["find-process-mode"] = "always".into();
        // Subscription data cannot set the controller, listeners, UI or TUN.
        for key in [
            "proxies",
            "proxy-groups",
            "rules",
            "sub-rules",
            "rule-providers",
            "proxy-providers",
        ] {
            if !input[key].is_null() {
                cfg[key] = std::mem::take(&mut input[key]);
            }
        }
        ensure!(
            cfg["proxies"].as_sequence().is_some_and(|v| !v.is_empty())
                || cfg["proxy-providers"]
                    .as_mapping()
                    .is_some_and(|v| !v.is_empty()),
            "订阅缺少节点或节点提供器"
        );
        for key in ["proxy-providers", "rule-providers"] {
            if let Some(map) = cfg[key].as_mapping_mut() {
                for (_, provider) in map.iter_mut() {
                    ensure!(
                        matches!(provider["type"].as_str(), Some("http" | "inline")),
                        "仅支持 HTTP 或内联提供器"
                    );
                    provider.as_mapping_mut().unwrap().remove("path");
                }
            }
        }
        self.strategy.inject(&mut cfg)?;
        self.routes
            .active
            .apply(&mut cfg, &self.extra, &self.strategy)?;
        Ok(cfg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn service_receives_only_the_active_configuration() -> Result<()> {
        let mut profile = Profile {
            source: "proxies: [{name: local, type: direct}]".into(),
            url: "https://example.org/private".into(),
            mode: 1,
            ..Default::default()
        };
        profile.restore_feeds()?;
        profile.scripts.push(crate::scripts::Script::example());
        profile.routes.others.push(crate::routing::Plan::preset(1));
        profile.compose()?;
        let sent = profile.for_service();
        assert!(sent.url.is_empty() && sent.subscriptions.is_empty());
        assert!(sent.scripts.is_empty() && sent.routes.others.is_empty());
        assert_eq!(
            sent.config(false, 1, "", 7890)?,
            profile.config(false, 1, "", 7890)?
        );
        Ok(())
    }
    #[test]
    fn migrate_existing_rules() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("profile.json");
        fs::write(
            &path,
            r#"{"source":"proxies: [{name: local, type: direct}]\nrules: ['MATCH,local']","extra":"DOMAIN,test.local,DIRECT"}"#,
        )?;
        let p = load(&path)?;
        assert_eq!(p.routes.active.text, "DOMAIN,test.local,DIRECT");
        save(&path, &p)?;
        let y = load(&path)?.config(false, 1, "", 7890)?;
        assert_eq!(y["rules"].as_sequence().unwrap().len(), 2);
        assert_eq!(y["rules"][1], "MATCH,local");
        Ok(())
    }
    #[test]
    fn override_and_isolation() {
        let p=Profile{source:"proxies: [{name: A, type: direct}]\nallow-lan: true\nlisteners: [bad]\nsecret: bad\ntun: {enable: true}\nrules: ['MATCH,A']".into(),extra:"DOMAIN,example.com,DIRECT".into(),..Default::default()};
        let y = p.config(false, 9999, "token", 7890).unwrap();
        assert_eq!(y["rules"][0], p.extra);
        assert_eq!(y["rules"][1], "MATCH,A");
        assert_eq!(y["secret"], "token");
        assert!(y["listeners"].is_null());
        assert_eq!(y["tun"]["enable"], false);
        assert_eq!(y["allow-lan"], false);
    }
    #[test]
    fn invalid_subscription() {
        for source in [
            "",
            "<html>",
            "proxy-providers: {a: {type: file, path: secret}}",
        ] {
            assert!(
                Profile {
                    source: source.into(),
                    ..Default::default()
                }
                .config(false, 1, "", 2)
                .is_err()
            );
        }
    }
}
