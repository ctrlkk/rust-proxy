//! Per-group probe scheduling and automatic node selection.
use super::{Api, Event, State};
use crate::strategy::{self, SMART, TARGET};
use anyhow::Result;
use serde_json::Value;
use std::{
    collections::HashMap,
    sync::mpsc::Sender,
    thread,
    time::{Duration, Instant},
};

type Probe = thread::JoinHandle<Result<HashMap<String, u32>>>;
#[derive(Default)]
pub(super) struct Smart {
    ranking: strategy::Ranking,
    pub(super) job: Option<Probe>,
    next: Option<Instant>,
}
impl Smart {
    pub(super) fn start(&mut self, api: Api, group: String, timeout: u32) {
        self.job = Some(thread::spawn(move || api.probe(&group, TARGET, timeout)));
    }
    pub(super) fn tick(&mut self, api: &Api, state: &mut State, tx: &Sender<Event>) -> Result<()> {
        let nodes = api.get("/proxies")?["proxies"].take();
        if nodes != state.nodes {
            state.nodes = nodes;
            let _ = tx.send(Event::Nodes(state.nodes.clone()));
        }
        self.tick_group(SMART, api, state, tx)
    }
    pub(super) fn tick_group(
        &mut self,
        group: &str,
        api: &Api,
        state: &mut State,
        tx: &Sender<Event>,
    ) -> Result<()> {
        let nodes = &mut state.nodes;
        let options = &state.profile.strategy;
        let active = nodes[group]["all"].is_array()
            && state.profile.mode != 2
            && (nodes
                .as_object()
                .is_some_and(|map| map.values().any(|g| g["now"] == group))
                || state.profile.routes.active.uses(group)
                || state.profile.source.contains(group));
        if self.job.as_ref().is_some_and(|h| h.is_finished()) {
            self.next = Some(Instant::now() + Duration::from_secs(options.interval.into()));
            let measured = self
                .job
                .take()
                .unwrap()
                .join()
                .map_err(|_| anyhow::anyhow!("测试线程退出"))??;
            let results: HashMap<_, _> = nodes[group]["all"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(|name| {
                    (
                        name.to_owned(),
                        measured.get(name).copied().unwrap_or_default(),
                    )
                })
                .collect();
            for (name, ms) in &results {
                let _ = tx.send(Event::Delay(name.clone(), u64::from(*ms)));
            }
            let old = nodes[group]["now"].as_str().unwrap_or("");
            let winner = self.ranking.choose(options, old, &results);
            if winner.is_none() && results.get(old) == Some(&0) && results.values().any(|v| *v > 0)
            {
                self.next = Some(Instant::now() + Duration::from_secs(5));
            }
            let message = if results.values().all(|&ms| ms == 0) {
                "智能优选：没有可用结果，保留原选择".to_owned()
            } else if let Some(name) = winner {
                api.select(group, &name)?;
                *nodes = api.get("/proxies")?["proxies"].take();
                let _ = tx.send(Event::Nodes(nodes.clone()));
                format!("智能优选已切换至 {name}")
            } else {
                format!("智能优选：保留 {old}")
            };
            let _ = tx.send(Event::Strategy(format!("{group} · {message}")));
        }
        if !active {
            self.next = None;
        }
        if active && self.job.is_none() && self.next.is_none_or(|when| Instant::now() >= when) {
            self.start(api.clone(), group.into(), options.timeout);
            let _ = tx.send(Event::Strategy("智能优选正在测试候选节点…".into()));
        }
        Ok(())
    }
}
