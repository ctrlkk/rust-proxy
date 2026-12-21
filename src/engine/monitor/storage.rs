//! One writer on the engine thread. A read-only WAL snapshot serves the visible ranking.
use super::*;
use anyhow::{bail, ensure};
use rusqlite::{Connection, OpenFlags, params};

pub(super) enum Change {
    Flush,
    Record(bool),
    Retention(u32),
    Clear,
}
pub(super) struct Store {
    conn: Connection,
    cleaned: String,
    retention: u32,
}

// Zero IDs distinguish global totals, route totals and application totals.
const SCHEMA: &str = "
CREATE TABLE preferences (
 singleton INTEGER PRIMARY KEY CHECK(singleton=1), recording INTEGER NOT NULL,
 retention INTEGER NOT NULL, revision INTEGER NOT NULL);
INSERT INTO preferences VALUES(1,0,0,0);
CREATE TABLE routes(id INTEGER PRIMARY KEY, feed TEXT NOT NULL, outbound INTEGER NOT NULL,
 UNIQUE(feed,outbound));
CREATE TABLE apps(id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
CREATE TABLE domains(id INTEGER PRIMARY KEY, name TEXT UNIQUE NOT NULL);
CREATE TABLE daily (
 day TEXT NOT NULL, route INTEGER NOT NULL, app INTEGER NOT NULL, domain INTEGER NOT NULL,
 down INTEGER NOT NULL, up INTEGER NOT NULL,
 PRIMARY KEY(day,route,app,domain)) WITHOUT ROWID, STRICT;
CREATE INDEX summaries ON daily(route,day) WHERE app=0;
CREATE INDEX app_days ON daily(day,route,app) WHERE app>0 AND domain=0;
CREATE INDEX domain_days ON daily(app,day) WHERE domain>0;
PRAGMA user_version=1;";

fn outbound(value: Outbound) -> i64 {
    match value {
        Outbound::All => 0,
        Outbound::Direct => 1,
        Outbound::Proxy => 2,
    }
}
fn route_id(db: &Connection, scope: &Scope) -> Result<i64> {
    let key = params![scope.feed, outbound(scope.outbound)];
    db.prepare_cached("INSERT OR IGNORE INTO routes(feed,outbound) VALUES(?1,?2)")?
        .execute(key)?;
    Ok(db
        .prepare_cached("SELECT id FROM routes WHERE feed=?1 AND outbound=?2")?
        .query_row(key, |r| r.get(0))?)
}
fn name_id(db: &Connection, name: &str, domain: bool) -> Result<i64> {
    let (insert, select) = if domain {
        (
            "INSERT OR IGNORE INTO domains(name) VALUES(?)",
            "SELECT id FROM domains WHERE name=?",
        )
    } else {
        (
            "INSERT OR IGNORE INTO apps(name) VALUES(?)",
            "SELECT id FROM apps WHERE name=?",
        )
    };
    db.prepare_cached(insert)?.execute([name])?;
    Ok(db.prepare_cached(select)?.query_row([name], |r| r.get(0))?)
}
fn write_days(db: &Connection, route: i64, app: i64, domain: i64, days: &Days) -> Result<()> {
    let mut stmt = db.prepare_cached(
        "INSERT INTO daily(day,route,app,domain,down,up)
        VALUES(?,?,?,?,?,?) ON CONFLICT(day,route,app,domain) DO UPDATE SET
        down=down+excluded.down, up=up+excluded.up",
    )?;
    for (day, [down, up]) in days {
        stmt.execute(params![
            day,
            route,
            app,
            domain,
            i64::try_from(*down)?,
            i64::try_from(*up)?
        ])?;
    }
    Ok(())
}
fn write_bucket(
    db: &Connection,
    route: &Scope,
    b: &Bucket,
    days: &Days,
    clear: bool,
) -> Result<()> {
    if days.is_empty() && b.apps.is_empty() && b.domains.is_empty() {
        return Ok(());
    }
    let id = route_id(db, route)?;
    write_days(db, id, 0, 0, days)?;
    for (app, days) in b.apps.iter() {
        write_days(db, id, name_id(db, app, false)?, 0, days)?;
    }
    if !clear {
        for (app, domains) in b.domains.iter() {
            let app_id = name_id(db, app, false)?;
            for (domain, days) in domains {
                write_days(db, id, app_id, name_id(db, domain, true)?, days)?;
            }
        }
    }
    Ok(())
}
fn legacy(path: &Path) -> Result<Ledger> {
    let data = std::fs::read(path)?;
    serde_json::from_slice::<Ledger>(&data)
        .or_else(|_| {
            serde_json::from_slice::<Days>(&data).map(|global| Ledger {
                global,
                ..Default::default()
            })
        })
        .context("无法解析旧版 traffic.json，原件已保留")
}
fn migrate(db: &Connection, file: &Path) -> Result<()> {
    db.execute_batch(SCHEMA)?;
    if !file.try_exists()? {
        return Ok(());
    }
    let old = legacy(file)?;
    db.execute("UPDATE preferences SET recording=?", [old.record_domains])?;
    write_days(db, 0, 0, 0, &old.global)?;
    for (scope, b) in old.buckets {
        write_bucket(db, &scope, &b, &b.usage.days, false)?;
    }
    for (feed, days) in old.feeds {
        let id = route_id(
            db,
            &Scope {
                feed,
                outbound: Outbound::Proxy,
            },
        )?;
        write_days(db, id, 0, 0, &days)?;
    }
    let b = Bucket {
        apps: Arc::new(old.apps),
        domains: old.domains,
        ..Default::default()
    };
    write_bucket(db, &Scope::default(), &b, &Days::new(), false)
}
// Keep the original JSON as a migration backup. Explicit privacy actions must
// also remove domain history from that backup, without discarding other totals.
fn clear_backup(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        return Ok(());
    }
    let mut old = legacy(path)?;
    if old.domains.is_empty() && old.buckets.iter().all(|(_, b)| b.domains.is_empty()) {
        return Ok(());
    }
    old.domains = Arc::default();
    for (_, b) in &mut old.buckets {
        b.domains = Arc::default();
    }
    crate::profile::save(path, &old)
}
fn prune(db: &Connection, today: &str, keep: u32) -> Result<()> {
    if keep == 0 {
        return Ok(());
    }
    db.execute(
        "DELETE FROM daily WHERE domain>0 AND day < date(?1,?2)",
        params![today, format!("-{} days", keep - 1)],
    )?;
    db.execute(
        "DELETE FROM domains WHERE id NOT IN (SELECT domain FROM daily WHERE domain>0)",
        [],
    )?;
    Ok(())
}
fn has_domains(db: &Connection) -> Result<bool> {
    Ok(db.query_row("SELECT EXISTS(SELECT 1 FROM domains)", [], |r| r.get(0))?)
}
impl Store {
    pub(super) fn open(dir: &Path) -> Result<(Self, Display)> {
        let path = dir.join("traffic.db");
        let mut conn = Connection::open(&path)?;
        conn.busy_timeout(Duration::from_secs(2))?;
        let mode: String = conn.query_row("PRAGMA journal_mode=WAL", [], |r| r.get(0))?;
        ensure!(mode == "wal", "无法开启 SQLite WAL");
        conn.execute_batch("PRAGMA synchronous=FULL; PRAGMA secure_delete=ON;")?;
        let tx = conn.transaction()?;
        match tx.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? {
            0 => migrate(&tx, &dir.join("traffic.json"))?,
            1 => (),
            n => bail!("不支持的流量数据库版本 {n}"),
        }
        let (record_domains, retention, revision) = tx.query_row(
            "SELECT recording,retention,revision FROM preferences WHERE singleton=1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let cleaned = today();
        prune(&tx, &cleaned, retention)?;
        let mut view = Display {
            database: Some(path),
            record_domains,
            retention,
            revision,
            stored_domains: has_domains(&tx)?,
            ..Default::default()
        };
        {
            let mut stmt = tx.prepare(
                "SELECT d.route,d.day,d.down,d.up,r.feed,r.outbound
                FROM daily d LEFT JOIN routes r ON r.id=d.route WHERE d.app=0",
            )?;
            let mut rows = stmt.query([])?;
            while let Some(r) = rows.next()? {
                let days = if r.get::<_, i64>(0)? == 0 {
                    &mut view.global.days
                } else {
                    let outbound = match r.get::<_, i64>(5)? {
                        0 => Outbound::All,
                        1 => Outbound::Direct,
                        2 => Outbound::Proxy,
                        _ => bail!("未知流量分类"),
                    };
                    let scope = Scope {
                        feed: r.get(4)?,
                        outbound,
                    };
                    &mut view.buckets.entry(scope).or_default().usage.days
                };
                days.insert(r.get(1)?, read_bytes(r, 2)?);
            }
        }
        tx.commit()?;
        Ok((
            Self {
                conn,
                cleaned,
                retention,
            },
            view,
        ))
    }
    pub(super) fn cleanup_due(&self) -> bool {
        self.retention != 0 && self.cleaned != today()
    }
    pub(super) fn write(&mut self, v: &Display, change: Change) -> Result<(bool, u32, bool)> {
        let mut keep = v.retention;
        let mut record = v.record_domains;
        let clear = matches!(change, Change::Clear);
        match change {
            Change::Record(enabled) => record = enabled,
            Change::Retention(days) => {
                ensure!(matches!(days, 0 | 30 | 90 | 365), "无效的域名保留期限");
                keep = days;
            }
            _ => (),
        }
        let day = today();
        let tx = self.conn.transaction()?;
        ensure!(tx.execute("UPDATE preferences SET recording=?,retention=?,revision=revision+1 WHERE revision=?",
            params![record,keep,v.revision])? == 1,"流量数据库已被其他实例更改");
        write_days(&tx, 0, 0, 0, &v.global.pending)?;
        for (scope, b) in &v.buckets {
            write_bucket(&tx, scope, b, &b.usage.pending, clear)?;
        }
        if clear {
            tx.execute_batch("DELETE FROM daily WHERE domain>0; DELETE FROM domains;")?;
        } else if day != self.cleaned || keep != self.retention {
            prune(&tx, &day, keep)?;
        }
        let has = has_domains(&tx)?;
        if clear || (keep != 0 && keep != self.retention) {
            clear_backup(
                &v.database
                    .as_ref()
                    .context("缺少数据库路径")?
                    .with_file_name("traffic.json"),
            )?;
        }
        tx.commit()?;
        self.cleaned = day;
        self.retention = keep;
        Ok((record, keep, has))
    }
}

type Totals = BTreeMap<String, Bytes>;
fn read_bytes(row: &rusqlite::Row<'_>, first: usize) -> Result<Bytes> {
    Ok([
        row.get::<_, i64>(first)?.try_into()?,
        row.get::<_, i64>(first + 1)?.try_into()?,
    ])
}
#[derive(Clone, PartialEq)]
struct Key {
    path: Option<PathBuf>,
    revision: i64,
    scope: Scope,
    prefix: String,
    domains: bool,
    app: Option<String>,
}
pub struct Ranked {
    pub rows: Vec<(String, Bytes, u64)>,
    pub total: Bytes,
}
#[derive(Default)]
pub struct RankCache {
    job: Option<(Key, std::thread::JoinHandle<Result<Totals>>)>,
    base: Option<(Key, Result<Totals>)>,
    current: Option<(u64, Ranked)>,
}
impl RankCache {
    // Keep at most one query in flight. A new revision invalidates the old
    // snapshot so pending bytes never get counted twice across a commit.
    pub fn get(
        &mut self,
        view: &Display,
        scope: &Scope,
        prefix: &str,
        kind: Ranking<'_>,
    ) -> Result<Option<&Ranked>> {
        let key = Key {
            path: view.database.clone(),
            revision: view.revision,
            scope: scope.clone(),
            prefix: prefix.into(),
            domains: matches!(kind, Ranking::Domains(_)),
            app: match kind {
                Ranking::Domains(Some(app)) => Some(app.into()),
                _ => None,
            },
        };
        if self
            .job
            .as_ref()
            .is_some_and(|(_, task)| task.is_finished())
        {
            let (previous, task) = self.job.take().unwrap();
            let result = task
                .join()
                .map_err(|_| anyhow::anyhow!("流量查询线程异常"))?;
            self.base = Some((previous, result));
            self.current = None;
        }
        if self.base.as_ref().is_none_or(|(k, _)| k != &key) {
            if self.job.is_none() {
                let k = key.clone();
                let task = std::thread::Builder::new()
                    .name("traffic-query".into())
                    .spawn(move || {
                        let kind = if k.domains {
                            Ranking::Domains(k.app.as_deref())
                        } else {
                            Ranking::Apps
                        };
                        query(k.path.as_deref(), k.revision, &k.scope, &k.prefix, kind)
                    })?;
                self.job = Some((key, task));
            }
            return Ok(None);
        }
        if self
            .current
            .as_ref()
            .is_none_or(|(sample, _)| *sample != view.sample)
        {
            let mut data = match &self.base.as_ref().unwrap().1 {
                Ok(data) => data.clone(),
                Err(e) => bail!("流量查询失败：{e:#}"),
            };
            view.add_pending(scope, prefix, kind, &mut data);
            let mut total = [0; 2];
            let mut rows = Vec::with_capacity(data.len());
            for (name, bytes) in data {
                add_bytes(&mut total, bytes);
                let sum = bytes[0].saturating_add(bytes[1]);
                if sum > 0 {
                    rows.push((name, bytes, sum));
                }
            }
            rows.sort_by_key(|row| std::cmp::Reverse(row.2));
            self.current = Some((view.sample, Ranked { rows, total }));
        }
        Ok(self.current.as_ref().map(|(_, ranking)| ranking))
    }
}
pub(super) fn query(
    path: Option<&Path>,
    revision: i64,
    scope: &Scope,
    prefix: &str,
    kind: Ranking<'_>,
) -> Result<Totals> {
    let Some(path) = path else {
        return Ok(Totals::new());
    };
    let mut conn = Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = conn.transaction()?;
    let actual: i64 = tx.query_row("SELECT revision FROM preferences", [], |r| r.get(0))?;
    ensure!(actual == revision, "流量统计已更新");
    let (join, filter, app) = match kind {
        Ranking::Apps => ("apps n ON n.id=d.app", "d.app>0 AND d.domain=0", None),
        Ranking::Domains(None) => ("domains n ON n.id=d.domain", "d.domain>0", None),
        Ranking::Domains(Some(name)) => (
            "domains n ON n.id=d.domain",
            "d.domain>0 AND d.app=(SELECT id FROM apps WHERE name=?5)",
            Some(name),
        ),
    };
    let sql = format!(
        "SELECT n.name,SUM(d.down),SUM(d.up) FROM daily d
        JOIN routes r ON r.id=d.route JOIN {join}
        WHERE {filter} AND d.day>=?1 AND d.day<?2 AND (?3='' OR r.feed=?3)
        AND (?4=0 OR r.outbound=?4) GROUP BY n.id"
    );
    let mut stmt = tx.prepare(&sql)?;
    stmt.raw_bind_parameter(1, prefix)?;
    stmt.raw_bind_parameter(2, format!("{prefix}~"))?;
    stmt.raw_bind_parameter(3, &scope.feed)?;
    stmt.raw_bind_parameter(4, outbound(scope.outbound))?;
    if let Some(name) = app {
        stmt.raw_bind_parameter(5, name)?;
    }
    let mut rows = stmt.raw_query();
    let mut totals = Totals::new();
    while let Some(r) = rows.next()? {
        totals.insert(r.get(0)?, read_bytes(r, 1)?);
    }
    Ok(totals)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn migration_is_atomic_and_only_runs_once() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let path = dir.path().join("traffic.json");
        std::fs::write(&path, b"{broken")?;
        assert!(Store::open(dir.path()).is_err());
        assert_eq!(std::fs::read(&path)?, b"{broken");
        let original = serde_json::to_vec(&json!({
            "global":{"2026-01-01":[20,5]},
            "record_domains":true,
            "buckets":[[{"feed":"test","outbound":"Direct"},{
                "usage":{"days":{"2026-01-01":[10,4]}},
                "apps":{"app.exe":{"2026-01-01":[10,4]}},
                "domains":{"app.exe":{"example.org":{"2026-01-01":[7,2]}}}
            }]]
        }))?;
        std::fs::write(&path, &original)?;
        let scope = Scope {
            feed: "test".into(),
            outbound: Outbound::Direct,
        };
        for _ in 0..2 {
            let (db, v) = Store::open(dir.path())?;
            assert_eq!(
                db.conn
                    .query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))?,
                "ok"
            );
            assert!(v.record_domains);
            assert_eq!(v.global.days["2026-01-01"], [20, 5]);
            assert_eq!(v.summary(&scope).days["2026-01-01"], [10, 4]);
            assert!(v.buckets[&scope].domains.is_empty());
            assert_eq!(
                v.ranking(&scope, "", Ranking::Domains(None))["example.org"],
                [7, 2]
            );
            assert_eq!(v.ranking(&scope, "", Ranking::Apps)["app.exe"], [10, 4]);
            assert_eq!(std::fs::read(&path)?, original);
        }
        Ok(())
    }

    #[test]
    fn rollback_retries_deltas_and_retention_only_prunes_domains() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let view = Shared::default();
        let mut meter = Meter::load(dir.path(), view.clone());
        meter.set_domains(Some(true))?;
        let now = Instant::now();
        let row = |n, host: &str| json!(["1", "DIRECT", "", n, 1, "app.exe", host]);
        meter.record(now, "2001-01-01".into(), [10, 1], &[row(10, "old.org")]);
        meter.save();
        meter.record(now, today(), [12, 1], &[row(12, "new.org")]);
        let scope = Scope::default();
        let app = || view.lock().unwrap().ranking(&scope, "", Ranking::Apps)["app.exe"];
        assert_eq!(app(), [12, 1]);
        meter.db.as_ref().unwrap().conn.execute_batch(
            "CREATE TEMP TRIGGER fail BEFORE INSERT ON daily WHEN NEW.domain>0
             BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
        )?;
        meter.save();
        assert!(meter.dirty);
        assert_eq!(app(), [12, 1]);
        meter
            .db
            .as_ref()
            .unwrap()
            .conn
            .execute_batch("DROP TRIGGER fail")?;
        meter.save();
        assert!(!meter.dirty);
        meter.record(now, today(), [15, 1], &[row(15, "new.org")]);
        meter.set_retention(30)?;
        assert_eq!(app(), [15, 1]);
        let (db, v) = Store::open(dir.path())?;
        assert_eq!(v.retention, 30);
        assert_eq!(v.global.days["2001-01-01"], [10, 1]);
        assert_eq!(v.global.days[&today()], [5, 0]);
        let domains = v.ranking(&scope, "", Ranking::Domains(None));
        assert_eq!(domains.len(), 1);
        assert_eq!(domains["new.org"], [5, 0]);
        assert_eq!(
            db.conn
                .query_row("SELECT count(*) FROM domains", [], |r| r.get::<_, i64>(0))?,
            1
        );
        assert_eq!(v.ranking(&scope, "", Ranking::Apps)["app.exe"], [15, 1]);
        Ok(())
    }
}
