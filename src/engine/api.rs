//! One controller interface for local and service-managed cores.
use crate::{
    platform,
    profile::{MODES, Profile},
    service::{self, Request},
    strategy::TARGET,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{collections::HashMap, thread, time::Duration};

#[derive(Clone)]
pub(super) struct Api {
    pub(super) service: Option<service::Client>,
    pub(super) base: String,
    pub(super) auth: String,
    pub(super) http: ureq::Agent,
}
impl Api {
    pub(super) fn reload(&self, p: &Profile) -> Result<()> {
        if let Some(client) = &self.service {
            client.call(Request::Reload(p.for_service()))?;
            return Ok(());
        }
        let conf = self.get("/configs")?;
        let ctl = self
            .base
            .rsplit_once(':')
            .context("控制地址无效")?
            .1
            .parse()?;
        let port = conf["mixed-port"].as_u64().context("混合端口无效")? as u16;
        let tun = conf["tun"]["enable"] == true;
        let cfg = p.config(tun, ctl, self.auth.trim_start_matches("Bearer "), port)?;
        let payload = serde_yaml::to_string(&cfg)?;
        self.request("PUT", "/configs?force=false")
            .timeout(Duration::from_secs(90))
            .send_json(json!({"payload":payload}))
            .context("内核重载失败，请检查规则格式和出口名称")?;
        ensure!(self.tun_enabled()? == tun, "重载后 TUN 状态不一致");
        Ok(())
    }
    pub(super) fn update_provider(&self, name: &str) -> Result<()> {
        service::node_name(name)?;
        ensure!(!name.contains(['/', '\\']), "规则集名称不支持路径分隔符");
        if let Some(s) = &self.service {
            s.call(Request::UpdateProvider(name.into()))?;
        } else {
            self.request("PUT", &format!("/providers/rules/{}", segment(name)))
                .timeout(Duration::from_secs(45))
                .call()?;
        }
        Ok(())
    }
    pub(super) fn connections(&self) -> Result<Value> {
        if let Some(s) = &self.service {
            return s.call(Request::Connections);
        }
        let data = self.get("/connections")?;
        let mut rows = vec![];
        for c in data["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .take(500)
        {
            let m = &c["metadata"];
            rows.push(
                json!({"host":m["host"],"ip":m["destinationIP"],"process":m["process"],
                "rule":c["rule"],"payload":c["rulePayload"],"chains":c["chains"]}),
            );
        }
        Ok(rows.into())
    }
    pub(super) fn batch(&self, names: &[String]) -> Result<Vec<u64>> {
        ensure!(names.len() <= 6, "每轮最多测试六个节点");
        if let Some(s) = &self.service {
            return Ok(serde_json::from_value(
                s.call(Request::Batch(names.to_vec()))?,
            )?);
        }
        for name in names {
            service::node_name(name)?;
        }
        Ok(thread::scope(|scope| {
            let jobs: Vec<_> = names
                .iter()
                .map(|name| scope.spawn(move || self.delay(name, TARGET).unwrap_or(0)))
                .collect();
            jobs.into_iter()
                .map(|job| job.join().unwrap_or(0))
                .collect()
        }))
    }
    pub(super) fn set_mode(&self, i: usize) -> Result<()> {
        let mode = MODES.get(i).context("无效的模式")?;
        if let Some(s) = &self.service {
            s.call(Request::Mode(i))?;
        } else {
            self.request("PATCH", "/configs")
                .send_json(json!({"mode":mode}))?;
        }
        Ok(())
    }
    pub(super) fn select(&self, group: &str, name: &str) -> Result<()> {
        if let Some(s) = &self.service {
            s.call(Request::Select(group.into(), name.into()))?;
            return Ok(());
        }
        self.request("PUT", &format!("/proxies/{}", segment(group)))
            .send_json(json!({"name":name}))?;
        Ok(())
    }
    pub(super) fn probe(
        &self,
        group: &str,
        target: &str,
        timeout: u32,
    ) -> Result<HashMap<String, u32>> {
        if let Some(s) = &self.service {
            return Ok(serde_json::from_value(
                s.call(Request::Probe(group.into(), timeout))?,
            )?);
        }
        let response = self
            .request("GET", &format!("/group/{}/delay", segment(group)))
            .query("url", target)
            .query("timeout", &timeout.to_string())
            .timeout(Duration::from_millis(u64::from(timeout) + 3000))
            .call();
        match response {
            Ok(r) => Ok(r.into_json()?),
            Err(ureq::Error::Status(504, _)) => Ok(HashMap::new()),
            Err(e) => Err(e.into()),
        }
    }
    pub(super) fn tun_enabled(&self) -> Result<bool> {
        self.get("/configs")?["tun"]["enable"]
            .as_bool()
            .context("无法读取 TUN 状态")
    }
    pub(super) fn set_tun(&self, on: bool) -> Result<()> {
        if let Some(s) = &self.service {
            s.call(Request::Tun(on))?;
            return Ok(());
        }
        ensure!(
            !on || platform::admin(),
            "请停止内核并在设置中安装服务，或以管理员身份运行"
        );
        self.request("PATCH", "/configs")
            .send_json(json!({"tun":{"enable":on}}))?;
        ensure!(self.tun_enabled()? == on, "TUN 切换未生效，请检查 core.log");
        Ok(())
    }
    pub(super) fn request(&self, method: &str, path: &str) -> ureq::Request {
        self.http
            .request(method, &format!("{}{path}", self.base))
            .set("Authorization", &self.auth)
    }
    pub(super) fn get(&self, path: &str) -> Result<Value> {
        if let Some(s) = &self.service {
            return s.call(match path {
                "/configs" => Request::Configs,
                "/proxies" => Request::Nodes,
                "/providers/rules" => Request::Providers,
                _ => bail!("不支持的请求"),
            });
        }
        Ok(self.request("GET", path).call()?.into_json()?)
    }
    pub(super) fn delay(&self, name: &str, target: &str) -> Result<u64> {
        if let Some(s) = &self.service {
            return s
                .call(Request::Delay(name.into()))?
                .as_u64()
                .context("无延迟数据");
        }
        self.request("GET", &format!("/proxies/{}/delay", segment(name)))
            .query("timeout", "5000")
            .query("url", target)
            .timeout(Duration::from_secs(7))
            .call()?
            .into_json::<Value>()?["delay"]
            .as_u64()
            .context("无延迟数据")
    }
}
pub(super) fn segment(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
