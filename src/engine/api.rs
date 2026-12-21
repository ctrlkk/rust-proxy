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
        Ok(self.snapshot(true)?["rows"].take())
    }
    pub(super) fn snapshot(&self, details: bool) -> Result<Value> {
        if let Some(s) = &self.service {
            return s.call(Request::Monitor(details));
        }
        let data = self.get("/connections")?;
        let count = data["connections"].as_array().map_or(0, Vec::len);
        // Keep accounting independent of the connection page's 500-row limit.
        let usage: Vec<_> = data["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                json!([
                    c["id"],
                    c["chains"][0],
                    c["providerChains"][0],
                    c["download"],
                    c["upload"],
                    c["metadata"]["process"],
                    c["metadata"]["host"]
                ])
            })
            .collect();
        let mut rows = vec![];
        for c in data["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .take(if details { 500 } else { 0 })
        {
            let m = &c["metadata"];
            rows.push(
                json!({"host":m["host"],"ip":m["destinationIP"],"process":m["process"],
                "port":m["destinationPort"],"source":m["sourceIP"],"network":m["network"],"type":m["type"],
                "upload":c["upload"],"download":c["download"],"start":c["start"],
                "rule":c["rule"],"payload":c["rulePayload"],"chains":c["chains"]}),
            );
        }
        Ok(
            json!({"usage":usage,"rows":rows,"count":count,"up":data["uploadTotal"],"down":data["downloadTotal"]}),
        )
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
            return match s.call(Request::Tun(on)) {
                Ok(_) => Ok(()),
                // An older v3 service may give up after 3 seconds even though
                // the adapter is still being created. Never replay its PATCH.
                Err(e) if e.to_string().contains("/configs") => self.confirm_tun(on, true),
                Err(e) => Err(e),
            };
        }
        ensure!(
            !on || platform::admin(),
            "请停止内核并在设置中安装服务，或以管理员身份运行"
        );
        self.patch_tun(on, Duration::from_secs(15))
    }
    fn patch_tun(&self, on: bool, timeout: Duration) -> Result<()> {
        // Creating/destroying a Wintun adapter can outlive an ordinary API
        // request. Do not reuse a pooled socket across the routing change.
        let result = super::http::agent(15)
            .request("PATCH", &format!("{}/configs", self.base))
            .set("Authorization", &self.auth)
            .set("Connection", "close")
            .timeout(timeout)
            .send_json(json!({"tun":{"enable":on}}));
        let uncertain = match result {
            Ok(_) => false,
            Err(ureq::Error::Status(code, _)) => {
                bail!("内核拒绝切换 TUN（HTTP {code}），请检查日志")
            }
            Err(ureq::Error::Transport(_)) => true,
        };
        self.confirm_tun(on, uncertain)
    }
    fn confirm_tun(&self, on: bool, uncertain: bool) -> Result<()> {
        let mut observed = None;
        for wait in [0, 250, 750, 1500] {
            if wait > 0 {
                thread::sleep(Duration::from_millis(wait));
            }
            if let Ok(active) = self.tun_enabled() {
                if active == on {
                    return Ok(());
                }
                observed = Some(active);
                if !uncertain && wait >= 250 {
                    break;
                }
            }
        }
        let action = if on { "开启" } else { "关闭" };
        if observed.is_some() {
            bail!("TUN 未能{action}，请查看「日志」中的虚拟网卡错误");
        }
        bail!("无法确认 TUN 是否已{action}，将自动核对状态；持续无响应时请重启内核")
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

#[cfg(test)]
mod tun_tests {
    use super::*;
    use std::{
        io::{Read, Write},
        net::TcpListener,
    };

    // Real loopback HTTP, without touching a virtual adapter. A second PATCH
    // would hit the GET assertion and fail the test.
    fn exercise(
        delay: Duration,
        deadline: Duration,
        observations: &'static [bool],
        target: bool,
    ) -> Result<()> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let api = Api {
            base: format!("http://{}", listener.local_addr()?),
            auth: "Bearer local".into(),
            http: super::super::http::agent(3),
            service: None,
        };
        listener.set_nonblocking(true)?;
        let worker = thread::spawn(move || {
            for i in 0..=observations.len() {
                let start = std::time::Instant::now();
                let mut socket = loop {
                    if let Ok((s, _)) = listener.accept() {
                        break s;
                    }
                    assert!(
                        start.elapsed() < Duration::from_secs(6),
                        "missing controller request"
                    );
                    thread::sleep(Duration::from_millis(5));
                };
                socket.set_nonblocking(false).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                let mut headers = Vec::new();
                while !headers.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    socket.read_exact(&mut b).unwrap();
                    headers.push(b[0]);
                }
                let headers = String::from_utf8(headers).unwrap();
                if i == 0 {
                    assert!(headers.starts_with("PATCH /configs "));
                    let expected = json!({"tun":{"enable":target}}).to_string();
                    let mut body = vec![0; expected.len()];
                    socket.read_exact(&mut body).unwrap();
                    assert_eq!(body, expected.as_bytes());
                    thread::sleep(delay);
                    let _ = write!(
                        socket,
                        "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
                    );
                } else {
                    assert!(headers.starts_with("GET /configs "));
                    let body = json!({"tun":{"enable":observations[i-1]}}).to_string();
                    write!(
                        socket,
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    )
                    .unwrap();
                }
            }
        });
        let result = api.patch_tun(target, deadline);
        worker.join().unwrap();
        result
    }
    #[test]
    fn slow_adapter_and_timed_out_patch() -> Result<()> {
        exercise(
            Duration::from_millis(3200),
            Duration::from_secs(15),
            &[true],
            true,
        )?;
        exercise(
            Duration::from_millis(350),
            Duration::from_millis(150),
            &[true, false],
            false,
        )
    }
    #[test]
    fn accepted_patch_must_be_verified() {
        let e = exercise(
            Duration::ZERO,
            Duration::from_secs(15),
            &[false, false],
            true,
        )
        .unwrap_err();
        assert!(e.to_string().contains("未能开启"));
    }
}
