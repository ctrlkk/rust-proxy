//! The privileged process builds its own configuration. Neither paths,
//! controller credentials nor arbitrary HTTP commands cross the pipe.
use super::Core;
use crate::{
    service::{self, Request},
    strategy::{SMART, TARGET},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn dispatch(req: Request, core: &mut Option<Core>, dir: &Path, exe: &Path) -> Result<Value> {
    match req {
        Request::Launch(p, tun) => {
            ensure!(core.is_none(), "服务内核已在运行");
            service::validate(&p)?;
            p.network.check()?;
            ensure!(tun || cfg!(test), "服务仅支持 TUN");
            *core = Some(Core::launch(dir, exe, &p, tun, false, p.network.port)?);
            Ok(Value::Null)
        }
        Request::Stop => {
            *core = None;
            Ok(Value::Null)
        }
        Request::Alive => Ok(Value::Bool(core.as_mut().is_some_and(Core::alive))),
        other => {
            let api = &core.as_ref().context("服务内核未运行")?.api;
            match other {
                Request::Reload(p) => {
                    service::validate(&p)?;
                    api.reload(&p)?;
                    Ok(Value::Null)
                }
                Request::Providers => api.get("/providers/rules"),
                Request::UpdateProvider(name) => {
                    api.update_provider(&name)?;
                    Ok(Value::Null)
                }
                Request::Connections => api.connections(),
                Request::Monitor(rows) => api.snapshot(rows),
                Request::Logs => Ok(Value::String(super::monitor::tail(dir)?)),
                Request::Lookup(name, host) => {
                    ensure!(host.len() <= 512 && name.len() < 100, "查询长度超限");
                    Ok(serde_json::to_value(crate::routing::lookup(
                        dir, exe, &name, &host,
                    )?)?)
                }
                Request::Configs => Ok(json!({"tun":{"enable":api.tun_enabled()?}})),
                Request::Nodes => api.get("/proxies"),
                Request::Mode(i) => api.set_mode(i).map(|_| Value::Null),
                Request::Select(group, name) => {
                    service::node_name(&group)?;
                    service::node_name(&name)?;
                    api.select(&group, &name).map(|_| Value::Null)
                }
                Request::Delay(name) => {
                    service::node_name(&name)?;
                    Ok(api.delay(&name, TARGET)?.into())
                }
                Request::Batch(names) => Ok(serde_json::to_value(api.batch(&names)?)?),
                Request::Probe(group, timeout) => {
                    ensure!(
                        group == SMART
                            || crate::routing::REGIONS
                                .iter()
                                .any(|(label, _)| group == crate::routing::region_name(label)),
                        "无效优选组"
                    );
                    Ok(serde_json::to_value(api.probe(
                        &group,
                        TARGET,
                        timeout.clamp(1000, 15000),
                    )?)?)
                }
                _ => unreachable!(),
            }
        }
    }
}
pub fn serve(file: &fs::File, dir: &Path, exe: &Path) {
    let mut core = None;
    while let Ok(req) = service::receive(file) {
        let stop = matches!(req, Request::Stop);
        if service::reply(file, dispatch(req, &mut core, dir, exe)).is_err() || stop {
            break;
        }
    }
    // Closing the pipe on GUI exit (including a crash) drops the child.
}
