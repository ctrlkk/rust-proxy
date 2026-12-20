//! Only daily byte totals go into traffic.json. The renderer reads the latest
//! snapshot rather than queueing samples while the window is in the tray.
use super::Api;
use anyhow::{Context, Result};
use serde_json::Value;
use std::{
    collections::{BTreeMap, VecDeque},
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
    meter.record(now, "2026-12-20".into(), [10, 20]);
    meter.record(now + Duration::from_secs(2), "2026-12-20".into(), [18, 40]);
    assert_eq!(view.lock().unwrap().speed, [4, 10]);
    meter.record(now + Duration::from_secs(3), "2026-12-21".into(), [3, 45]);
    assert_eq!(view.lock().unwrap().session, [21, 45]);
    meter.save();
    let other = Shared::default();
    let _meter = Meter::load(dir.path(), other.clone());
    let v = other.lock().unwrap();
    assert_eq!(v.days["2026-12-20"], [18, 40]);
    assert_eq!(v.days["2026-12-21"], [3, 5]);
    assert_eq!(v.session, [0, 0]);
    Ok(())
}
type Days = BTreeMap<String, Bytes>;
pub type Shared = Arc<Mutex<Display>>;
#[derive(Default, Clone)]
pub struct Display {
    pub days: Days,
    pub session: Bytes,
    pub speed: Bytes,
    pub history: VecDeque<Bytes>,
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
    dir: PathBuf,
    view: Shared,
    last: Option<(Instant, Bytes)>,
    attempt: Option<Instant>,
    saved: Instant,
    writable: bool,
    dirty: bool,
}
impl Meter {
    pub fn load(dir: &Path, view: Shared) -> Self {
        let mut writable = true;
        let file = dir.join("traffic.json");
        let days = match std::fs::read(file) {
            Ok(data) => serde_json::from_slice::<Days>(&data).ok(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Some(Days::default()),
            _ => None,
        };
        if let Some(days) = days {
            view.lock().unwrap().days = days;
        } else {
            writable = false;
            view.lock().unwrap().disk_error =
                "无法读取 traffic.json，仅在内存统计，原文件已保留".into();
        }
        if let Ok(log) = tail(dir) {
            view.lock().unwrap().logs = Arc::new(log);
        }
        Self {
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
        let days = self.view.lock().unwrap().days.clone();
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
        let mut v = self.view.lock().unwrap();
        v.speed = [0; 2];
        v.count = 0;
        v.rows = Arc::default();
        v.sample_error.clear();
    }
    fn record(&mut self, now: Instant, day: String, total: Bytes) {
        let mut v = self.view.lock().unwrap();
        let (time, old) = self.last.replace((now, total)).unwrap_or_else(|| {
            v.session = [0; 2];
            v.history.clear();
            (now, [0; 2])
        });
        let seconds = now.duration_since(time).as_secs_f64();
        for i in 0..2 {
            // Mihomo can reset counters independently on reload.
            let delta = total[i].checked_sub(old[i]).unwrap_or(total[i]);
            v.speed[i] = if seconds > 0. {
                (delta as f64 / seconds) as u64
            } else {
                0
            };
            v.session[i] = v.session[i].saturating_add(delta);
            if delta > 0 {
                let entry = v.days.entry(day.clone()).or_default();
                entry[i] = entry[i].saturating_add(delta);
                self.dirty = true;
            }
        }
        let speed = v.speed;
        v.history.push_back(speed);
        if v.history.len() > 60 {
            v.history.pop_front();
        }
    }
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
            self.record(Instant::now(), today(), total);
            let mut v = self.view.lock().unwrap();
            v.count = data["count"].as_u64().unwrap_or_default() as usize;
            v.rows = Arc::new(data["rows"].take());
            v.sample_error.clear();
            Ok(())
        })();
        if let Err(e) = result {
            let mut v = self.view.lock().unwrap();
            v.sample_error = format!("读取连接和流量失败：{e}");
            v.speed = [0; 2];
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
