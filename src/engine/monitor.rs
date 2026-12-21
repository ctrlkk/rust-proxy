//! Daily totals and live deltas. Persisted rankings are queried on demand.
mod storage;
use super::Api;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::File,
    io::{Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
pub use storage::RankCache;

pub type Bytes = [u64; 2]; // download, upload
fn add_bytes(total: &mut Bytes, delta: Bytes) {
    for i in 0..2 {
        total[i] = total[i].saturating_add(delta[i]);
    }
}
#[test]
fn app_daily_deltas_include_direct_and_survive_restart() -> Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("traffic.json");
    std::fs::write(&file, r#"{"global":{"2026-12-19":[1,2]},"feeds":{}}"#)?;
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    let now = Instant::now();
    meter.record(
        now,
        "2026-12-20".into(),
        [17, 9],
        &[
            json!(["1", "DIRECT", "", 10, 3, r"C:\private\Browser.EXE"]),
            json!(["2", "HK", "", 5, 4, "browser.exe"]),
            json!(["3", "HK", "", 2, 2, null]),
        ],
    );
    meter.record(
        now + Duration::from_secs(1),
        "2026-12-21".into(),
        [20, 10],
        &[json!(["1", "DIRECT", "", 13, 4, "Browser.exe"])],
    );
    meter.save();
    assert!(!std::fs::read_to_string(file)?.contains("private"));
    let other = Shared::default();
    let _meter = Meter::load(dir.path(), other.clone());
    let v = other.lock().unwrap();
    assert_eq!(v.global.days["2026-12-19"], [1, 2]);
    let apps = |day: &str| v.ranking(&Scope::default(), day, Ranking::Apps);
    assert_eq!(apps("2026-12-20")["browser.exe"], [15, 7]);
    assert_eq!(apps("2026-12-21")["browser.exe"], [3, 1]);
    assert_eq!(apps("2026-12-20")["未识别"], [2, 2]);
    Ok(())
}
#[test]
fn totals_survive_reset_rollover_and_restart() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    let now = Instant::now();
    meter.record(now, "2026-12-20".into(), [10, 20], &[]);
    meter.record(
        now + Duration::from_secs(2),
        "2026-12-20".into(),
        [18, 40],
        &[],
    );
    assert_eq!(view.lock().unwrap().global.speed, [4, 10]);
    meter.record(
        now + Duration::from_secs(3),
        "2026-12-21".into(),
        [3, 45],
        &[],
    );
    assert_eq!(view.lock().unwrap().global.session, [21, 45]);
    meter.save();
    let other = Shared::default();
    let _meter = Meter::load(dir.path(), other.clone());
    let v = &other.lock().unwrap().global;
    assert_eq!(v.days["2026-12-20"], [18, 40]);
    assert_eq!(v.days["2026-12-21"], [3, 5]);
    assert_eq!(v.session, [0, 0]);
    Ok(())
}
type Days = BTreeMap<String, Bytes>;
type Domains = Arc<BTreeMap<String, BTreeMap<String, Days>>>;

#[test]
fn desktop_snapshot_merges_sqlite_and_live_deltas() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    meter.set_domains(Some(true))?;
    let now = Instant::now();
    let day = "2026-12-21";
    for (i, n) in [10, 16].into_iter().enumerate() {
        meter.record(
            now + Duration::from_secs(i as u64),
            day.into(),
            [n, 0],
            &[serde_json::json!([
                "1",
                "DIRECT",
                "",
                n,
                0,
                "App.exe",
                "a.example.org"
            ])],
        );
        if i == 0 {
            meter.save();
        }
    }
    let scope = Scope {
        outbound: Outbound::Direct,
        ..Scope::default()
    };
    let snapshot: Display = serde_json::from_slice(&serde_json::to_vec(&*view.lock().unwrap())?)?;
    assert_eq!(snapshot.global.session, [16, 0]);
    assert_eq!(snapshot.global.speed, [6, 0]);
    assert_eq!(snapshot.summary(&scope).session, [16, 0]);
    assert_eq!(
        snapshot.ranking(&scope, day, Ranking::Apps)["app.exe"],
        [16, 0]
    );
    assert_eq!(
        snapshot.ranking(&scope, day, Ranking::Domains(Some("app.exe")))["example.org"],
        [16, 0]
    );
    Ok(())
}

fn site(host: &str) -> String {
    let unknown = "未识别域名";
    if host.len() > 254 || host.contains(['/', '\\', '@', ':', '?', '#', '%']) {
        return unknown.into();
    }
    let Ok(url::Host::Domain(name)) = url::Host::parse(host.trim_end_matches('.')) else {
        return unknown.into();
    };
    if !name.contains('.')
        || name
            .split('.')
            .any(|part| part.is_empty() || part.len() > 63)
    {
        return unknown.into();
    }
    psl::domain_str(&name).unwrap_or(unknown).to_owned()
}
#[test]
fn domains_are_opt_in_and_clear_independently() -> Result<()> {
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("traffic.json");
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    let now = Instant::now();
    let row = |n| json!(["1", "DIRECT", "", n, 1, "Chrome.exe", "api.Example.CO.UK."]);
    let day = "2026-12-20";
    meter.record(now, day.into(), [10, 1], &[row(10)]);
    meter.save();
    assert!(!file.exists());
    assert!(!view.lock().unwrap().has_domains());
    meter.set_domains(Some(true))?;
    meter.record(
        now,
        day.into(),
        [25, 10],
        &[
            row(14),
            json!(["2", "HK", "", 3, 2, "chrome.exe", "www.example.co.uk"]),
            json!(["3", "HK", "", 6, 4, "edge.exe", "example.co.uk"]),
            json!(["4", "HK", "", 2, 3, "chrome.exe", "192.0.2.1"]),
        ],
    );
    meter.save();
    let other = Shared::default();
    let restored = Meter::load(dir.path(), other.clone());
    {
        let v = other.lock().unwrap();
        assert!(v.record_domains);
        let domains = |app| v.ranking(&Scope::default(), day, Ranking::Domains(app));
        assert_eq!(domains(Some("chrome.exe"))["example.co.uk"], [7, 2]);
        assert_eq!(domains(Some("edge.exe"))["example.co.uk"], [6, 4]);
        assert_eq!(domains(Some("chrome.exe"))["未识别域名"], [2, 3]);
        assert_eq!(domains(None)["example.co.uk"], [13, 6]);
    }
    drop(restored);
    meter.set_domains(Some(false))?;
    meter.record(now, day.into(), [30, 10], &[row(19)]);
    assert_eq!(
        view.lock()
            .unwrap()
            .ranking(&Scope::default(), day, Ranking::Domains(Some("chrome.exe")))["example.co.uk"],
        [7, 2]
    );
    meter.set_domains(None)?;
    assert!(!view.lock().unwrap().has_domains());
    assert!(
        view.lock()
            .unwrap()
            .ranking(&Scope::default(), day, Ranking::Domains(None))
            .is_empty()
    );
    assert_eq!(
        view.lock()
            .unwrap()
            .ranking(&Scope::default(), day, Ranking::Apps)["chrome.exe"],
        [24, 6]
    );
    meter.set_domains(Some(true))?;
    meter.record(now, day.into(), [31, 10], &[row(20)]);
    assert_eq!(
        view.lock()
            .unwrap()
            .ranking(&Scope::default(), day, Ranking::Domains(Some("chrome.exe")))["example.co.uk"],
        [1, 0]
    );
    Ok(())
}
#[test]
fn separate_feeds_and_preserve_live_connections() -> Result<()> {
    use crate::{profile::Profile, subscriptions::Change};
    use serde_json::json;
    let dir = tempfile::tempdir()?;
    let file = dir.path().join("traffic.json");
    std::fs::write(&file, r#"{"2026-12-19":[1,2]}"#)?;
    let mut p = Profile::default();
    for name in ["A", "B"] {
        p.change(Change::Edit(None, name.into(), format!("https://example.org/{name}")),
            |_| Ok(crate::subscriptions::Download{body:"proxies: [{name: HK, type: http}, {name: local, type: direct}]\nproxy-providers: {pool: {type: http}}".into(),plan:Default::default()}), |_| Ok(()))?;
    }
    p.change(Change::Toggle(1), |_| unreachable!(), |_| unreachable!())?;
    let a = p.subscriptions[0].traffic_id();
    let b = p.subscriptions[1].traffic_id();
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    meter.configure(&p);
    meter.set_domains(Some(true))?;
    let scope = |feed: &str, outbound| Scope {
        feed: feed.into(),
        outbound,
    };
    let proxy = |feed: &str| scope(feed, Outbound::Proxy);
    let direct = |feed: &str| scope(feed, Outbound::Direct);
    let now = Instant::now();
    meter.record(
        now,
        "2026-12-20".into(),
        [100, 100],
        &[
            json!(["1", "HK", "", 10, 2, "browser.exe", "www.example.com"]),
            json!(["2", "[B] HK", "", 8, 3, "browser.exe", "api.example.com"]),
            json!(["3", "other", "[B] pool", 3, 1]),
            json!(["4", "DIRECT", "", 20, 20, "browser.exe", "example.com"]),
            json!(["5", "local", "", 10, 10, "other.exe", "example.com"]),
            json!(["6", "unknown", "", 4, 5]),
        ],
    );
    p.change(
        Change::Primary(1, true),
        |_| unreachable!(),
        |_| unreachable!(),
    )?;
    meter.configure(&p);
    meter.record(
        now + Duration::from_secs(1),
        "2026-12-21".into(),
        [110, 105],
        &[
            json!(["1", "HK", "", 13, 3, "browser.exe", "example.com"]),
            json!(["7", "HK", "", 7, 4]),
            json!(["4", "DIRECT", "", 21, 21, "browser.exe", "example.com"]),
            json!(["8", "DIRECT", "", 2, 1, "other.exe", "example.com"]),
        ],
    );
    assert_eq!(view.lock().unwrap().summary(&proxy(&a)).speed, [3, 1]);
    assert_eq!(view.lock().unwrap().proxy_speed, Some([10, 5]));
    assert_eq!(
        view.lock()
            .unwrap()
            .summary(&scope(&a, Outbound::All))
            .speed,
        [4, 2]
    );
    meter.save();
    assert!(!std::fs::read_to_string(file)?.contains("example.org"));
    let other = Shared::default();
    let _meter = Meter::load(dir.path(), other.clone());
    let v = other.lock().unwrap();
    assert_eq!(v.global.days["2026-12-19"], [1, 2]);
    assert_eq!(v.summary(&proxy(&a)).days["2026-12-20"], [10, 2]);
    assert_eq!(v.summary(&proxy(&b)).days["2026-12-20"], [11, 4]);
    assert_eq!(v.summary(&proxy(&a)).days["2026-12-21"], [3, 1]);
    assert_eq!(v.summary(&proxy(&b)).days["2026-12-21"], [7, 4]);
    assert_eq!(v.summary(&direct(&a)).days["2026-12-20"], [30, 30]);
    assert_eq!(v.summary(&direct(&a)).days["2026-12-21"], [1, 1]);
    assert_eq!(v.summary(&direct(&b)).days["2026-12-21"], [2, 1]);
    assert_eq!(
        v.ranking(&proxy(&b), "", Ranking::Apps)["browser.exe"],
        [8, 3]
    );
    assert_eq!(
        v.ranking(&direct(""), "2026-12", Ranking::Domains(None))["example.com"],
        [33, 32]
    );
    assert_eq!(
        v.ranking(
            &scope(&a, Outbound::All),
            "",
            Ranking::Domains(Some("browser.exe"))
        )["example.com"],
        [34, 24]
    );
    assert_eq!(
        v.ranking(&proxy(""), "2026-12-20", Ranking::Domains(None))["example.com"],
        [18, 5]
    );
    Ok(())
}
pub type Shared = Arc<Mutex<Display>>;
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Usage {
    pub days: Days,
    #[serde(skip)]
    pending: Days,
    #[serde(default)]
    pub session: Bytes,
    #[serde(default)]
    pub speed: Bytes,
    #[serde(default)]
    pub history: VecDeque<Bytes>,
}
#[derive(
    Clone,
    Copy,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum Outbound {
    #[default]
    All,
    Direct,
    Proxy,
}
#[derive(
    Clone,
    Debug,
    Default,
    Eq,
    PartialEq,
    Ord,
    PartialOrd,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub struct Scope {
    pub feed: String,
    pub outbound: Outbound,
}
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
struct Bucket {
    usage: Usage,
    apps: Arc<BTreeMap<String, Days>>,
    domains: Domains,
}
impl Scope {
    fn matches(&self, route: &Self) -> bool {
        (self.feed.is_empty() || self.feed == route.feed)
            && (self.outbound == Outbound::All || self.outbound == route.outbound)
    }
}
#[derive(Clone, Copy)]
pub enum Ranking<'a> {
    Apps,
    Domains(Option<&'a str>),
}
#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Display {
    pub global: Usage,
    pub proxy_speed: Option<Bytes>,
    #[serde(with = "scope_list")]
    buckets: BTreeMap<Scope, Bucket>,
    pub record_domains: bool,
    pub retention: u32,
    database: Option<PathBuf>,
    revision: i64,
    stored_domains: bool,
    sample: u64,
    pub missing_hosts: bool,
    pub legacy_service: bool,
    pub usage_error: bool,
    pub count: usize,
    pub rows: Arc<Value>,
    pub logs: Arc<String>,
    pub sample_error: String,
    pub disk_error: String,
    #[serde(skip)]
    pub details_until: Option<Instant>,
}
// JSON object keys cannot represent a (subscription, outbound) pair.
mod scope_list {
    use super::*;
    use serde::{Deserialize, Deserializer, Serializer};
    pub fn serialize<S: Serializer>(
        map: &BTreeMap<Scope, Bucket>,
        s: S,
    ) -> Result<S::Ok, S::Error> {
        s.collect_seq(map.iter())
    }
    pub fn deserialize<'de, D: Deserializer<'de>>(
        d: D,
    ) -> Result<BTreeMap<Scope, Bucket>, D::Error> {
        Ok(Vec::<(Scope, Bucket)>::deserialize(d)?
            .into_iter()
            .collect())
    }
}
impl Display {
    fn clear_speeds(&mut self) {
        self.global.speed = [0; 2];
        self.proxy_speed = None;
        for bucket in self.buckets.values_mut() {
            bucket.usage.speed = [0; 2];
        }
    }
    pub fn has_domains(&self) -> bool {
        self.stored_domains || self.buckets.values().any(|b| !b.domains.is_empty())
    }
    pub fn summary(&self, scope: &Scope) -> Usage {
        if scope == &Scope::default() {
            return self.global.clone();
        }
        let mut result = Usage::default();
        for (route, bucket) in &self.buckets {
            if !scope.matches(route) {
                continue;
            }
            let u = &bucket.usage;
            for (day, bytes) in &u.days {
                add_bytes(result.days.entry(day.clone()).or_default(), *bytes);
            }
            add_bytes(&mut result.session, u.session);
            add_bytes(&mut result.speed, u.speed);
            // Routes can first appear at different samples. Align the newest points.
            while result.history.len() < u.history.len() {
                result.history.push_front([0; 2]);
            }
            for (dst, src) in result.history.iter_mut().rev().zip(u.history.iter().rev()) {
                add_bytes(dst, *src);
            }
        }
        result
    }
    fn add_pending(
        &self,
        scope: &Scope,
        prefix: &str,
        kind: Ranking<'_>,
        result: &mut BTreeMap<String, Bytes>,
    ) {
        for (route, bucket) in &self.buckets {
            if !scope.matches(route) {
                continue;
            }
            let mut collect = |items: &BTreeMap<String, Days>| {
                for (name, days) in items {
                    for (day, bytes) in days {
                        if day.starts_with(prefix) {
                            add_bytes(result.entry(name.clone()).or_default(), *bytes);
                        }
                    }
                }
            };
            match kind {
                Ranking::Apps => collect(&bucket.apps),
                Ranking::Domains(Some(app)) => {
                    if let Some(domains) = bucket.domains.get(app) {
                        collect(domains);
                    }
                }
                Ranking::Domains(None) => {
                    for domains in bucket.domains.values() {
                        collect(domains);
                    }
                }
            }
        }
    }
    #[cfg(test)]
    pub fn ranking(
        &self,
        scope: &Scope,
        prefix: &str,
        kind: Ranking<'_>,
    ) -> BTreeMap<String, Bytes> {
        let mut result =
            storage::query(self.database.as_deref(), self.revision, scope, prefix, kind).unwrap();
        self.add_pending(scope, prefix, kind, &mut result);
        result
    }
}
pub fn today() -> String {
    unsafe {
        let mut t = std::mem::zeroed();
        windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t);
        format!("{:04}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
    }
}
pub(super) fn capture(
    mut input: std::process::ChildStdout,
    mut file: File,
) -> Result<std::thread::JoinHandle<()>> {
    Ok(std::thread::Builder::new()
        .name("core-log".into())
        .spawn(move || {
            let mut buf = [0; 16384];
            let mut size = 0;
            while let Ok(n) = input.read(&mut buf) {
                if n == 0 {
                    break;
                }
                if size + n > 2 * 1024 * 1024 {
                    let _ = file.rewind();
                    let _ = file.set_len(0);
                    size = 0;
                }
                // Always drain the pipe even when logging fails (e.g. disk full).
                let _ = file.write_all(&buf[..n]);
                size += n;
            }
        })?)
}
pub(super) fn tail(dir: &Path) -> Result<String> {
    let mut file = File::open(dir.join("core.log"))?;
    let start = file.metadata()?.len().saturating_sub(65536);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = Vec::new();
    file.take(65536).read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let text = if start > 0 {
        text.split_once('\n').map_or(text.as_ref(), |(_, s)| s)
    } else {
        &text
    };
    Ok(text.to_owned())
}
pub(super) struct Meter {
    owners: HashMap<(bool, String), String>,
    primary: String,
    direct_nodes: std::collections::HashSet<String>,
    active: HashMap<String, (Scope, Bytes)>,
    dir: PathBuf,
    view: Shared,
    last: Option<(Instant, Bytes)>,
    attempt: Option<Instant>,
    saved: Instant,
    db: Option<storage::Store>,
    dirty: bool,
}
#[derive(Default, serde::Serialize, serde::Deserialize)]
struct Ledger {
    global: Days,
    #[serde(default)]
    buckets: Vec<(Scope, Bucket)>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    feeds: BTreeMap<String, Days>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    apps: BTreeMap<String, Days>,
    #[serde(default)]
    record_domains: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    domains: Domains,
}
impl Meter {
    pub fn configure(&mut self, profile: &crate::profile::Profile) {
        self.owners = profile.traffic_owners();
        self.primary = profile
            .subscriptions
            .first()
            .map(|f| f.traffic_id())
            .unwrap_or_default();
        self.direct_nodes.clear();
        if let Ok(config) = serde_yaml::from_str::<serde_yaml::Value>(&profile.source) {
            for node in config["proxies"].as_sequence().into_iter().flatten() {
                if node["type"] == "direct"
                    && let Some(name) = node["name"].as_str()
                {
                    self.direct_nodes.insert(name.to_owned());
                }
            }
        }
    }
    pub fn load(dir: &Path, view: Shared) -> Self {
        let db = match storage::Store::open(dir) {
            Ok((db, display)) => {
                *view.lock().unwrap() = display;
                Some(db)
            }
            Err(e) => {
                view.lock().unwrap().disk_error =
                    format!("流量数据库打开失败，仅在内存统计：{e:#}");
                None
            }
        };
        if let Ok(log) = tail(dir) {
            view.lock().unwrap().logs = Arc::new(log);
        }
        Self {
            owners: Default::default(),
            primary: Default::default(),
            direct_nodes: Default::default(),
            active: Default::default(),
            dir: dir.into(),
            view,
            last: None,
            attempt: None,
            saved: Instant::now(),
            db,
            dirty: false,
        }
    }
    // None clears history without changing the recording preference.
    pub fn set_domains(&mut self, enabled: Option<bool>) -> Result<()> {
        self.commit(match enabled {
            Some(on) => storage::Change::Record(on),
            None => storage::Change::Clear,
        })
    }
    pub fn set_retention(&mut self, days: u32) -> Result<()> {
        self.commit(storage::Change::Retention(days))
    }
    fn commit(&mut self, change: storage::Change) -> Result<()> {
        let db = self.db.as_mut().context("流量数据库不可用")?;
        let snapshot = self.view.lock().unwrap().clone();
        let result = db.write(&snapshot, change);
        self.saved = Instant::now();
        let mut v = self.view.lock().unwrap();
        match result {
            Ok((record, keep, has)) => {
                v.global.pending.clear();
                for b in v.buckets.values_mut() {
                    b.usage.pending.clear();
                    b.apps = Arc::default();
                    b.domains = Arc::default();
                }
                v.revision += 1;
                v.record_domains = record;
                v.retention = keep;
                v.stored_domains = has;
                v.disk_error.clear();
                self.dirty = false;
                Ok(())
            }
            Err(e) => {
                v.disk_error = format!("流量数据库写入失败：{e:#}");
                Err(e)
            }
        }
    }
    fn save(&mut self) {
        if self.db.is_some() && (self.dirty || self.db.as_ref().is_some_and(|db| db.cleanup_due()))
        {
            let _ = self.commit(storage::Change::Flush);
        }
    }
    pub fn stop(&mut self) {
        if self.attempt.take().is_none() {
            return;
        }
        self.save();
        self.last = None;
        self.active.clear();
        let mut v = self.view.lock().unwrap();
        v.clear_speeds();
        v.count = 0;
        v.rows = Arc::default();
        v.sample_error.clear();
    }
    fn record(&mut self, now: Instant, day: String, total: Bytes, rows: &[Value]) {
        let mut active = HashMap::with_capacity(rows.len());
        #[derive(Default)]
        struct Sample {
            bytes: Bytes,
            apps: HashMap<String, Bytes>,
            domains: HashMap<(String, String), Bytes>,
        }
        let mut deltas = BTreeMap::<Scope, Sample>::new();
        let recording = self.view.lock().unwrap().record_domains;
        let mut missing_hosts = false;
        let mut legacy = false;
        for row in rows {
            let (Some(id), Some(down), Some(up)) =
                (row[0].as_str(), row[3].as_u64(), row[4].as_u64())
            else {
                continue;
            };
            // Existing connections retain their original owner across hot reloads.
            let (owner, old) = self.active.remove(id).unwrap_or_else(|| {
                let node = row[1].as_str().unwrap_or_default();
                let provider = row[2].as_str().unwrap_or_default();
                let owner = if node == "DIRECT"
                    || (provider.is_empty() && self.direct_nodes.contains(node))
                {
                    Scope {
                        feed: self.primary.clone(),
                        outbound: Outbound::Direct,
                    }
                } else if matches!(node, "" | "REJECT" | "REJECT-DROP" | "PASS" | "DNS") {
                    Scope::default()
                } else {
                    let key = if !provider.is_empty() {
                        (true, provider.into())
                    } else {
                        (false, node.into())
                    };
                    Scope {
                        feed: self.owners.get(&key).cloned().unwrap_or_default(),
                        outbound: Outbound::Proxy,
                    }
                };
                (owner, [0; 2])
            });
            let bytes = [down, up];
            let delta: Bytes = std::array::from_fn(|i| bytes[i].saturating_sub(old[i]));
            let sample = deltas.entry(owner.clone()).or_default();
            add_bytes(&mut sample.bytes, delta);
            if let Some(process) = row.get(5) {
                missing_hosts |= row.get(6).is_none();
                if delta != [0; 2] {
                    let name = process
                        .as_str()
                        .unwrap_or_default()
                        .rsplit(['/', '\\'])
                        .next()
                        .unwrap_or_default()
                        .trim();
                    let key = if name.is_empty() {
                        "未识别".into()
                    } else {
                        name.to_lowercase()
                    };
                    if recording && let Some(host) = row.get(6) {
                        let domain = site(host.as_str().unwrap_or_default());
                        add_bytes(
                            sample.domains.entry((key.clone(), domain)).or_default(),
                            delta,
                        );
                    }
                    add_bytes(sample.apps.entry(key).or_default(), delta);
                }
            } else {
                legacy = true;
            }
            active.insert(id.to_owned(), (owner, bytes));
        }
        self.active = active;
        let mut v = self.view.lock().unwrap();
        v.legacy_service = legacy;
        v.sample = v.sample.wrapping_add(1);
        v.missing_hosts = missing_hosts;
        let first = self.last.is_none();
        let (time, old) = self.last.replace((now, total)).unwrap_or((now, [0; 2]));
        let seconds = now.duration_since(time).as_secs_f64();
        for key in deltas.keys() {
            v.buckets.entry(key.clone()).or_default();
        }
        let mut proxy_speed = [0; 2];
        for (route, bucket) in &mut v.buckets {
            let sample = deltas.remove(route).unwrap_or_default();
            self.dirty |= bucket.usage.record(&day, sample.bytes, seconds, first);
            if route.outbound == Outbound::Proxy {
                add_bytes(&mut proxy_speed, bucket.usage.speed);
            }
            for ((app, domain), bytes) in sample.domains {
                let days = Arc::make_mut(&mut bucket.domains)
                    .entry(app)
                    .or_default()
                    .entry(domain)
                    .or_default();
                add_bytes(days.entry(day.clone()).or_default(), bytes);
            }
            for (name, bytes) in sample.apps {
                let days = Arc::make_mut(&mut bucket.apps).entry(name).or_default();
                add_bytes(days.entry(day.clone()).or_default(), bytes);
            }
        }
        v.proxy_speed = Some(proxy_speed);
        // Mihomo can reset counters independently on reload.
        let delta = std::array::from_fn(|i| total[i].checked_sub(old[i]).unwrap_or(total[i]));
        self.dirty |= v.global.record(&day, delta, seconds, first);
    }
}
impl Usage {
    fn record(&mut self, day: &str, bytes: Bytes, seconds: f64, first: bool) -> bool {
        if bytes != [0; 2] {
            add_bytes(self.pending.entry(day.to_owned()).or_default(), bytes);
        }
        if first {
            self.session = [0; 2];
            self.history.clear();
        }
        for (i, delta) in bytes.into_iter().enumerate() {
            self.speed[i] = if seconds > 0. {
                (delta as f64 / seconds) as u64
            } else {
                0
            };
            self.session[i] = self.session[i].saturating_add(delta);
            if delta > 0 {
                let entry = self.days.entry(day.to_owned()).or_default();
                entry[i] = entry[i].saturating_add(delta);
            }
        }
        self.history.push_back(self.speed);
        if self.history.len() > 60 {
            self.history.pop_front();
        }
        bytes != [0; 2]
    }
}
impl Meter {
    pub fn tick(&mut self, api: &Api, final_sample: bool) {
        if !final_sample
            && self
                .attempt
                .is_some_and(|t| t.elapsed() < Duration::from_secs(1))
        {
            return;
        }
        let first = self.attempt.is_none();
        self.attempt = Some(Instant::now());
        let details = self
            .view
            .lock()
            .unwrap()
            .details_until
            .is_some_and(|t| t > Instant::now());
        let result = (|| -> Result<()> {
            let mut data = api.snapshot(details)?;
            let total = [
                data["down"].as_u64().context("无下载统计")?,
                data["up"].as_u64().context("无上传统计")?,
            ];
            let rows = data["usage"].as_array();
            self.record(
                Instant::now(),
                today(),
                total,
                rows.map_or(&[], Vec::as_slice),
            );
            let mut v = self.view.lock().unwrap();
            v.usage_error = rows.is_none();
            if v.usage_error {
                v.proxy_speed = None;
            }
            v.legacy_service |= v.usage_error;
            v.count = data["count"].as_u64().unwrap_or_default() as usize;
            v.rows = Arc::new(data["rows"].take());
            v.sample_error.clear();
            Ok(())
        })();
        if let Err(e) = result {
            let mut v = self.view.lock().unwrap();
            v.sample_error = format!("读取连接和流量失败：{e}");
            v.clear_speeds();
            v.rows = Arc::default();
            v.count = 0;
        }
        if details || final_sample || first {
            let logs = if let Some(s) = &api.service {
                s.call(crate::service::Request::Logs)
                    .and_then(|v| Ok(serde_json::from_value(v)?))
            } else {
                tail(&self.dir)
            };
            self.view.lock().unwrap().logs =
                Arc::new(logs.unwrap_or_else(|e| format!("日志读取失败：{e}")));
        }
        if self.saved.elapsed() >= Duration::from_secs(30) {
            self.save();
        }
    }
}
