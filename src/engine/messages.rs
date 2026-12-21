//! Messages exchanged by the desktop shell and the worker thread.
use crate::{
    profile::{Profile, save},
    service, strategy,
};
use anyhow::{Context, Result};
use serde_json::Value;
use std::{fs, path::Path};

#[cfg(test)]
pub const PORT: u16 = 7890;
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Action {
    Network(crate::profile::Network),
    Scripts(Vec<crate::scripts::Script>, bool, String),
    Predict(String, String, String, String),
    Maintain(service::Maintenance),
    Strategy(strategy::Options),
    Evaluate,
    Subscription(crate::subscriptions::Change),
    Routing(Box<crate::routing::Book>),
    Providers(Option<String>),
    Connections,
    RecordDomains(bool),
    DomainRetention(u32),
    ClearDomains,
    Kernel(bool),
    Tun(bool),
    System(bool),
    Mode(usize),
    Select(String, String),
    Test(Vec<String>),
    Refresh,
    Quit,
}
#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Switches {
    pub kernel: bool,
    pub tun: bool,
    pub system: bool,
}
impl Switches {
    pub fn load(dir: &Path) -> Result<Self> {
        let file = dir.join("switches.json");
        if !file.try_exists()? {
            return Ok(Self::default());
        }
        Ok(serde_json::from_slice(&fs::read(file)?)?)
    }
    pub(super) fn save(self, dir: &Path) -> Result<()> {
        save(&dir.join("switches.json"), &self).context("保存开关状态失败")
    }
}
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct State {
    #[serde(skip)]
    pub monitor: super::monitor::Shared,
    pub script_report: crate::scripts::Report,
    pub via_service: bool,
    pub profile: Profile,
    pub switches: Switches,
    pub running: bool,
    pub unresponsive: bool,
    pub tun: bool,
    pub system: bool,
    pub nodes: Value,
    pub providers: Value,
    pub connections: Value,
    pub prediction: Option<(String, String, bool)>,
}
#[derive(serde::Serialize, serde::Deserialize)]
pub enum Event {
    Nodes(Value),
    Strategy(String),
    Done(State, String),
    Delay(String, u64),
    Failure(State, String),
    Health {
        confirmed: Option<bool>,
        unresponsive: bool,
        tun: bool,
        system: bool,
    },
}
