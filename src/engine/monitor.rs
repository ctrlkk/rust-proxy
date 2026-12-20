//! Only daily byte totals go into traffic.json. The renderer reads the latest
//! snapshot rather than queueing samples while the window is in the tray.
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

pub type Bytes = [u64; 2]; // download, upload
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
            |_| Ok("proxies: [{name: HK, type: http}, {name: local, type: direct}]\nproxy-providers: {pool: {type: http}}".into()), |_| Ok(()))?;
    }
    p.change(Change::Toggle(1), |_| unreachable!(), |_| unreachable!())?;
    let a = p.subscriptions[0].traffic_id();
    let b = p.subscriptions[1].traffic_id();
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    meter.configure(&p);
    let now = Instant::now();
    meter.record(
        now,
        "2026-12-20".into(),
        [100, 100],
        &[
            json!(["1", "HK", "", 10, 2]),
            json!(["2", "[B] HK", "", 8, 3]),
            json!(["3", "other", "[B] pool", 3, 1]),
            json!(["4", "DIRECT", "", 20, 20]),
            json!(["5", "local", "", 10, 10]),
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
        &[json!(["1", "HK", "", 13, 3]), json!(["7", "HK", "", 7, 4])],
    );
    assert_eq!(view.lock().unwrap().feeds[&a].speed, [3, 1]);
    meter.save();
    assert!(!std::fs::read_to_string(file)?.contains("example.org"));
    let other = Shared::default();
    let _meter = Meter::load(dir.path(), other.clone());
    let v = other.lock().unwrap();
    assert_eq!(v.global.days["2026-12-19"], [1, 2]);
    assert_eq!(v.feeds[&a].days["2026-12-20"], [10, 2]);
    assert_eq!(v.feeds[&b].days["2026-12-20"], [11, 4]);
    assert_eq!(v.feeds[&a].days["2026-12-21"], [3, 1]);
    assert_eq!(v.feeds[&b].days["2026-12-21"], [7, 4]);
    Ok(())
}
pub type Shared = Arc<Mutex<Display>>;
#[derive(Default, Clone)]
pub struct Usage {
    pub days: Days,
    pub session: Bytes,
    pub speed: Bytes,
    pub history: VecDeque<Bytes>,
}
#[derive(Default, Clone)]
pub struct Display {
    pub global: Usage,
    pub feeds: BTreeMap<String, Usage>,
    pub usage_error: bool,
    pub count: usize,
    pub rows: Arc<Value>,
    pub logs: Arc<String>,
    pub sample_error: String,
    pub disk_error: String,
    pub details_until: Option<Instant>,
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
    active: HashMap<String, (Option<String>, Bytes)>,
    dir: PathBuf,
    view: Shared,
    last: Option<(Instant, Bytes)>,
    attempt: Option<Instant>,
    saved: Instant,
    writable: bool,
    dirty: bool,
}
#[derive(serde::Serialize, serde::Deserialize)]
struct Ledger {
    global: Days,
    feeds: BTreeMap<String, Days>,
}
impl Meter {
    pub fn configure(&mut self, profile: &crate::profile::Profile) {
        self.owners = profile.traffic_owners();
    }
    pub fn load(dir: &Path, view: Shared) -> Self {
        let mut writable = true;
        let file = dir.join("traffic.json");
        let days = match std::fs::read(file) {
            Ok(data) => serde_json::from_slice::<Ledger>(&data)
                .or_else(|_| {
                    serde_json::from_slice::<Days>(&data).map(|global| Ledger {
                        global,
                        feeds: Default::default(),
                    })
                })
                .ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Ledger {
                global: Default::default(),
                feeds: Default::default(),
            }),
            _ => None,
        };
        if let Some(days) = days {
            let mut v = view.lock().unwrap();
            v.global.days = days.global;
            for (id, days) in days.feeds {
                v.feeds.entry(id).or_default().days = days;
            }
        } else {
            writable = false;
            view.lock().unwrap().disk_error =
                "无法读取 traffic.json，仅在内存统计，原文件已保留".into();
        }
        if let Ok(log) = tail(dir) {
            view.lock().unwrap().logs = Arc::new(log);
        }
        Self {
            owners: Default::default(),
            active: Default::default(),
            dir: dir.into(),
            view,
            last: None,
            attempt: None,
            saved: Instant::now(),
            writable,
            dirty: false,
        }
    }
    fn save(&mut self) {
        if !self.writable || !self.dirty {
            return;
        }
        let days = {
            let v = self.view.lock().unwrap();
            Ledger {
                global: v.global.days.clone(),
                feeds: v
                    .feeds
                    .iter()
                    .map(|(id, u)| (id.clone(), u.days.clone()))
                    .collect(),
            }
        };
        let result = crate::profile::save(&self.dir.join("traffic.json"), &days);
        self.saved = Instant::now();
        self.dirty = result.is_err();
        self.view.lock().unwrap().disk_error = result
            .err()
            .map_or_else(String::new, |e| format!("流量统计保存失败：{e}"));
    }
    pub fn stop(&mut self) {
        if self.attempt.take().is_none() {
            return;
        }
        self.save();
        self.last = None;
        self.active.clear();
        let mut v = self.view.lock().unwrap();
        v.global.speed = [0; 2];
        for u in v.feeds.values_mut() {
            u.speed = [0; 2];
        }
        v.count = 0;
        v.rows = Arc::default();
        v.sample_error.clear();
    }
    fn record(&mut self, now: Instant, day: String, total: Bytes, rows: &[Value]) {
        let mut active = HashMap::with_capacity(rows.len());
        let mut deltas = HashMap::<String, Bytes>::new();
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
                let owner = if matches!(
                    node,
                    "" | "DIRECT" | "REJECT" | "REJECT-DROP" | "PASS" | "DNS"
                ) {
                    None
                } else if !provider.is_empty() {
                    self.owners.get(&(true, provider.into()))
                } else {
                    self.owners.get(&(false, node.into()))
                };
                (owner.cloned(), [0; 2])
            });
            let bytes = [down, up];
            if let Some(key) = &owner {
                let delta = deltas.entry(key.clone()).or_default();
                for i in 0..2 {
                    delta[i] = delta[i].saturating_add(bytes[i].saturating_sub(old[i]));
                }
            }
            active.insert(id.to_owned(), (owner, bytes));
        }
        self.active = active;
        let mut v = self.view.lock().unwrap();
        let first = self.last.is_none();
        let (time, old) = self.last.replace((now, total)).unwrap_or((now, [0; 2]));
        let seconds = now.duration_since(time).as_secs_f64();
        for key in deltas.keys() {
            v.feeds.entry(key.clone()).or_default();
        }
        for (id, usage) in &mut v.feeds {
            self.dirty |= usage.record(&day, deltas.remove(id).unwrap_or_default(), seconds, first);
        }
        // Mihomo can reset counters independently on reload.
        let delta = std::array::from_fn(|i| total[i].checked_sub(old[i]).unwrap_or(total[i]));
        self.dirty |= v.global.record(&day, delta, seconds, first);
    }
}
impl Usage {
    fn record(&mut self, day: &str, bytes: Bytes, seconds: f64, first: bool) -> bool {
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
            v.count = data["count"].as_u64().unwrap_or_default() as usize;
            v.rows = Arc::new(data["rows"].take());
            v.sample_error.clear();
            Ok(())
        })();
        if let Err(e) = result {
            let mut v = self.view.lock().unwrap();
            v.sample_error = format!("读取连接和流量失败：{e}");
            v.global.speed = [0; 2];
            for u in v.feeds.values_mut() {
                u.speed = [0; 2];
            }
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
