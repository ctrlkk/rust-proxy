//! Synchronous QuickJS transforms for the merged subscription.
use anyhow::{Context, Result, ensure};
use rquickjs::{CatchResultExt, Runtime};
use serde::{Deserialize, Serialize};
use serde_yaml::Value as Y;
use std::time::{Duration, Instant};

#[cfg(test)]
#[path = "script_tests.rs"]
mod tests;

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct Script {
    pub enabled: bool,
    pub(crate) name: String,
    pub(crate) code: String,
}
impl Script {
    pub(crate) fn example() -> Self {
        Self {
            enabled: true,
            name: "Bing 直连 · Dola 自动选组".into(),
            code: include_str!("../../assets/scripts/bing-dola.js").into(),
        }
    }
}

fn execute(code: &str, input: &str, name: &str, deadline: Instant) -> Result<(String, String)> {
    let rt = Runtime::new()?;
    rt.set_memory_limit(64 * 1024 * 1024);
    rt.set_max_stack_size(256 * 1024);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() >= deadline)));
    let context = rquickjs::Context::full(&rt)?;
    let out=context.with(|ctx|{
        let run=||->rquickjs::Result<(String,String)>{
            ctx.globals().set("__input",ctx.json_parse(input)?)?;
            ctx.globals().set("__profile",name)?;
            ctx.eval::<(),_>(r#"
                let __log = '';
                const __print = (...args) => {
                    if (__log.length < 4096) __log += args.map(a => typeof a === 'object' ? JSON.stringify(a) : String(a)).join(' ').slice(0,1024) + '\n';
                };
                globalThis.console = {log:__print,info:__print,warn:__print,error:__print,debug:__print};
            "#)?;
            ctx.eval::<(),_>(code)?;
            let data:String=ctx.eval(r#"
                if(typeof main !== 'function') throw new Error('缺少 main(config, profileName)');
                const __result = main(__input,__profile);
                if(!__result || typeof __result !== 'object' || Array.isArray(__result) || typeof __result.then === 'function')
                    throw new Error('main 必须同步返回配置对象');
                JSON.stringify(__result)
            "#)?;
            Ok((data,ctx.eval("__log.slice(0,4096)")?))
        };
        run().catch(&ctx).map_err(|e|anyhow::anyhow!("{}",e.to_string().chars().take(512).collect::<String>()))
    });
    ensure!(Instant::now() < deadline, "脚本执行超时");
    out
}

pub fn apply(list: &[Script], name: &str, source: &mut String) -> Result<String> {
    ensure!(
        list.len() <= 32
            && list
                .iter()
                .all(|s| s.code.len() <= 256 * 1024 && s.name.len() <= 256),
        "最多 32 个脚本，每个脚本不超过 256 KiB，名称不超过 256 字节"
    );
    if !list.iter().any(|s| s.enabled) {
        return Ok(String::new());
    }
    let mut cfg: Y = serde_yaml::from_str(source)?;
    cfg.apply_merge()?;
    let mut data = serde_json::to_string(&cfg)?;
    let mut logs = String::new();
    let deadline = Instant::now() + Duration::from_secs(2);
    for script in list.iter().filter(|s| s.enabled) {
        let (out, log) = execute(&script.code, &data, name, deadline)
            .with_context(|| format!("脚本「{}」", script.name))?;
        ensure!(out.len() <= 8 * 1024 * 1024, "脚本输出超过 8 MiB");
        let parsed: serde_json::Value = serde_json::from_str(&out)?;
        ensure!(parsed.is_object(), "脚本返回值必须是对象");
        logs.push_str(&format!("{}：完成\n{}", script.name, log));
        data = out;
    }
    *source = data;
    Ok(logs)
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Report {
    pub elapsed: Duration,
    pub log: String,
    pub rules: String,
}
impl Report {
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

pub fn report(cfg: &Y, logs: &str, hosts: &str) -> Result<Report> {
    let rules: Vec<String> = serde_yaml::from_value(cfg["rules"].clone())?;
    let mut text = format!(
        "{logs}生成配置：{} 条规则，{} 个静态节点，{} 个策略组\n",
        rules.len(),
        cfg["proxies"].as_sequence().map_or(0, Vec::len),
        cfg["proxy-groups"].as_sequence().map_or(0, Vec::len)
    );
    for host in hosts
        .split([',', '，', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty() && s.len() <= 255)
        .take(8)
    {
        if let Ok((_, target, uncertain)) =
            crate::routing::predict(&rules, host, "", "443", "TCP", |_, _| None)
        {
            let note = if uncertain {
                "（有未判断的前置规则）"
            } else {
                ""
            };
            text.push_str(&format!("规则预测 {host} → {target}{note}\n"));
        } else {
            text.push_str(&format!("规则预测 {host} → 无法判断\n"));
        }
    }
    let mut preview = String::new();
    for (i, line) in rules.iter().enumerate().take(30) {
        preview.push_str(&format!(
            "{}. {}\n",
            i + 1,
            line.chars().take(300).collect::<String>()
        ));
    }
    Ok(Report {
        elapsed: Duration::ZERO,
        log: text,
        rules: preview,
    })
}
