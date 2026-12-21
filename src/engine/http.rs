//! Local controller HTTP client defaults and subscription downloads.
use crate::subscriptions::{Download, Plan};
use anyhow::{Result, bail, ensure};
use std::{io::Read, time::Duration};

pub(super) fn agent(seconds: u64) -> ureq::Agent {
    ureq::AgentBuilder::new()
        .try_proxy_from_env(false)
        .redirects(0)
        .timeout(Duration::from_secs(seconds))
        .build()
}
pub(super) fn download(input: &str) -> Result<Download> {
    let url = url::Url::parse(input)?;
    ensure!(
        url.scheme() == "https"
            || (url.scheme() == "http"
                && matches!(url.host_str(), Some("127.0.0.1" | "localhost" | "[::1]"))),
        "请使用 HTTPS 订阅"
    );
    // Some subscription services only recognize the Clash family name.
    let data = fetch_profile(input, "Clash.Meta/1.19.35")?;
    if is_profile(&data.body) {
        return Ok(data);
    }
    if let Ok(other) = fetch_profile(input, "mihomo/1.19.35")
        && is_profile(&other.body)
    {
        return Ok(other);
    }
    let text = data.body.trim();
    if text.starts_with('<') {
        bail!("订阅返回网页，请使用 Clash / Mihomo 订阅直链")
    }
    if text.is_empty() {
        bail!("订阅返回空内容，请检查链接是否已过期")
    }
    if text.starts_with('{') && !is_profile(text) {
        bail!("订阅返回 JSON，未找到 Clash 节点，请检查授权和订阅格式")
    }
    if text.contains("://")
        || text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"+/=-_ \r\n".contains(&b))
    {
        bail!("可能是通用节点链接或 Base64 订阅，请选择 Clash / Mihomo 格式")
    }
    Ok(data)
}
fn is_profile(s: &str) -> bool {
    serde_yaml::from_str::<serde_yaml::Value>(s).is_ok_and(|v| {
        v.get("proxies").is_some() || v.get("proxy-providers").is_some() || v.get("<<").is_some()
    })
}
fn fetch_profile(input: &str, ua: &str) -> Result<Download> {
    let response = agent(30)
        .get(input)
        .set("User-Agent", ua)
        .call()
        .map_err(|e| match e {
            ureq::Error::Status(n @ (401 | 403), _) => {
                anyhow::anyhow!("订阅未获授权（HTTP {n}），请重新获取订阅地址")
            }
            ureq::Error::Status(n, _) => anyhow::anyhow!("订阅返回 HTTP {n}"),
            _ => anyhow::anyhow!("下载失败，请检查网络与证书"),
        })?;
    ensure!(
        response.status() == 200,
        "订阅需要直接下载地址，HTTP {}",
        response.status()
    );
    let plan = Plan::from_headers(
        response.header("Subscription-Userinfo"),
        response.header("Profile-Update-Interval"),
    );
    let mut data = String::new();
    response
        .into_reader()
        .take(8_388_609)
        .read_to_string(&mut data)?;
    ensure!(data.len() <= 8_388_608, "订阅超过 8 MiB");
    Ok(Download { body: data, plan })
}
