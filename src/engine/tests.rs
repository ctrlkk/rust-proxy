use super::{api::segment, *};
use crate::{profile::save, strategy};
use serde_json::json;
use std::io::{Read, Write};
#[test]
fn legacy_rankings_stay_unfiltered_after_migration() -> Result<()> {
    use monitor::{Meter, Outbound, Ranking, Scope, Shared};
    let dir = tempfile::tempdir()?;
    let day = "2026-12-20";
    let path = dir.path().join("traffic.json");
    std::fs::write(
        &path,
        serde_json::to_vec(&json!({
            "global": { (day): [100,20] },
            "feeds": { "feed-a": { (day): [50,15] } },
            "apps": { "chrome.exe": { (day): [90,18] } },
            "domains": { "chrome.exe": { "example.com": { (day): [60,12] } } },
            "record_domains": true
        }))?,
    )?;
    let view = Shared::default();
    let mut meter = Meter::load(dir.path(), view.clone());
    assert!(view.lock().unwrap().record_domains);
    meter.set_domains(Some(false))?;
    let restored = Shared::default();
    let mut updated = Meter::load(dir.path(), restored.clone());
    let all = Scope::default();
    let proxy = Scope {
        feed: "feed-a".into(),
        outbound: Outbound::Proxy,
    };
    let direct = Scope {
        feed: String::new(),
        outbound: Outbound::Direct,
    };
    {
        let v = restored.lock().unwrap();
        assert!(!v.record_domains);
        assert_eq!(v.summary(&all).days[day], [100, 20]);
        assert_eq!(v.summary(&proxy).days[day], [50, 15]);
        assert!(v.summary(&direct).days.is_empty());
        assert_eq!(v.ranking(&all, day, Ranking::Apps)["chrome.exe"], [90, 18]);
        assert_eq!(
            v.ranking(&all, day, Ranking::Domains(None))["example.com"],
            [60, 12]
        );
        for scope in [proxy, direct] {
            assert!(v.ranking(&scope, day, Ranking::Apps).is_empty());
            assert!(v.ranking(&scope, day, Ranking::Domains(None)).is_empty());
        }
    }
    updated.set_domains(None)?;
    assert!(!std::fs::read_to_string(path)?.contains("example.com"));
    assert_eq!(
        restored.lock().unwrap().ranking(&all, day, Ranking::Apps)["chrome.exe"],
        [90, 18]
    );
    Ok(())
}
#[test]
fn listener_scope_is_controlled_by_user() -> Result<()> {
    let mut p = Profile {
        source: "allow-lan: true\nbind-address: '*'\nproxies: [{name: local, type: direct}]".into(),
        ..Default::default()
    };
    assert_eq!(p.network.port, 7890);
    assert_eq!(p.config(false, 1234, "secret", 7890)?["allow-lan"], false);
    p.network = crate::profile::Network {
        port: 9123,
        lan: true,
    };
    let cfg = p.for_service().config(false, 1234, "secret", 9123)?;
    assert_eq!(cfg["allow-lan"], true);
    assert_eq!(cfg["mixed-port"], 9123);
    assert_eq!(cfg["external-controller"], "127.0.0.1:1234");
    assert!(
        cfg["lan-allowed-ips"]
            .as_sequence()
            .unwrap()
            .iter()
            .all(|s| s != "0.0.0.0/0")
    );
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("profile.json");
    p.persist(&path)?;
    assert_eq!(crate::profile::load(&path)?.network, p.network);
    let socket = TcpListener::bind(("127.0.0.1", 0))?;
    assert!(
        crate::profile::Network {
            port: socket.local_addr()?.port(),
            lan: false
        }
        .check()
        .is_err()
    );
    Ok(())
}

#[test]
#[ignore = "requires mihomo.exe; loopback traffic only"]
fn local_connection_and_traffic() -> Result<()> {
    loopback_traffic(false)?;
    loopback_traffic(true)
}
fn loopback_traffic(proxy: bool) -> Result<()> {
    use std::net::TcpStream;
    let dir = tempfile::tempdir()?;
    let server = TcpListener::bind(("127.0.0.1", 0))?;
    let addr = server.local_addr()?;
    let port = free_port()?;
    let mut p = Profile {
        network: crate::profile::Network { port, lan: false },
        source: if proxy {
            format!(
                "proxies: [{{name: local, type: http, server: 127.0.0.1, port: {}}}]\nrules: ['MATCH,local']",
                addr.port()
            )
        } else {
            "proxies: [{name: local, type: direct}]\nrules: ['MATCH,DIRECT']".into()
        },
        ..Default::default()
    };
    p.restore_feeds()?;
    let core = Core::launch(dir.path(), &crate::test_core(), &p, false, false, port)?;
    let mut stream = TcpStream::connect(("127.0.0.1", port))?;
    stream.set_read_timeout(Some(Duration::from_secs(4)))?;
    let target = if proxy {
        format!("video.example.com:{}", addr.port())
    } else {
        addr.to_string()
    };
    write!(
        stream,
        "CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n\r\n"
    )?;
    let mut buf = [0u8; 512];
    let n = stream.read(&mut buf)?;
    ensure!(
        String::from_utf8_lossy(&buf[..n]).contains("200"),
        "CONNECT failed"
    );
    stream.write_all(&[1; 1024])?;
    server.set_nonblocking(true)?;
    let start = Instant::now();
    let mut peer = loop {
        if let Ok((mut peer, _)) = server.accept() {
            peer.set_nonblocking(false)?;
            peer.set_read_timeout(Some(Duration::from_secs(4)))?;
            if proxy {
                let mut header = Vec::new();
                while !header.ends_with(b"\r\n\r\n") {
                    let mut byte = [0];
                    peer.read_exact(&mut byte)?;
                    header.push(byte[0]);
                    ensure!(header.len() < 4096, "invalid CONNECT request");
                }
                // Group health probes can arrive before the test tunnel.
                if !header.starts_with(format!("CONNECT {target} ").as_bytes()) {
                    continue;
                }
                peer.write_all(b"HTTP/1.1 200 OK\r\n\r\n")?;
            }
            break peer;
        }
        ensure!(
            start.elapsed() < Duration::from_secs(4),
            "local connection timeout"
        );
        thread::sleep(Duration::from_millis(10));
    };
    peer.read_exact(&mut [0; 1024])?;
    peer.write_all(&[2; 2048])?;
    stream.read_exact(&mut [0; 2048])?;
    let data = core.api.snapshot(true)?;
    assert!(data["count"].as_u64().unwrap() > 0);
    let view = monitor::Shared::default();
    let mut meter = monitor::Meter::load(dir.path(), view.clone());
    meter.configure(&p);
    meter.set_domains(Some(true))?;
    meter.tick(&core.api, false);
    let v = view.lock().unwrap();
    assert!(v.sample_error.is_empty());
    let app = std::env::current_exe()?
        .file_name()
        .unwrap()
        .to_string_lossy()
        .to_lowercase();
    let site = if proxy {
        "example.com"
    } else {
        "未识别域名"
    };
    let day = monitor::today();
    use monitor::{Outbound, Ranking, Scope};
    let scope = Scope {
        feed: p.subscriptions[0].traffic_id(),
        outbound: if proxy {
            Outbound::Proxy
        } else {
            Outbound::Direct
        },
    };
    assert_eq!(
        v.ranking(&scope, &day, Ranking::Apps)[app.as_str()],
        [2048, 1024]
    );
    assert_eq!(
        v.ranking(&scope, &day, Ranking::Domains(Some(&app)))[site],
        [2048, 1024]
    );
    assert_eq!(
        v.ranking(&scope, &day, Ranking::Domains(None))[site],
        [2048, 1024]
    );
    assert_eq!(v.summary(&scope).session, [2048, 1024]);
    assert_eq!(data["rows"][0]["port"], addr.port().to_string());
    assert!(data["up"].as_u64().unwrap() >= 1024 && data["down"].as_u64().unwrap() >= 2048);
    assert!(!monitor::tail(dir.path())?.is_empty());
    Ok(())
}
#[test]
fn only_tun_consults_service_manager() -> Result<()> {
    assert!(!needs_service(false, || panic!("unexpected SCM query"))?);
    assert!(needs_service(true, || service::Status::Stopped)?);
    assert!(needs_service(true, || service::Status::Running)?);
    assert!(needs_service(true, || service::Status::Legacy).is_err());
    Ok(())
}

#[test]
fn stopped_switches_persist_without_touching_network() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let root = dir.path().to_owned();
    let (commands, rx) = std::sync::mpsc::channel();
    let (tx, events) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || run(root, PathBuf::new(), State::default(), rx, tx));
    for command in [
        Action::Tun(true),
        Action::System(true),
        Action::Kernel(false),
    ] {
        commands.send(command).unwrap();
        let Event::Done(s, _) = events.recv_timeout(Duration::from_secs(3))? else {
            panic!("toggle failed")
        };
        assert!(!s.running && !s.tun && !s.system);
    }
    commands.send(Action::Kernel(true)).unwrap();
    assert!(matches!(
        events.recv_timeout(Duration::from_secs(3))?,
        Event::Failure(..)
    ));
    commands.send(Action::Quit).unwrap();
    worker.join().unwrap();
    assert_eq!(
        Switches::load(dir.path())?,
        Switches {
            kernel: false,
            tun: true,
            system: true
        }
    );
    assert!(!dir.path().join("proxy.json").exists());
    Ok(())
}
#[test]
fn subscription_agents() -> Result<()> {
    for fallback in [false, true] {
        let listener = TcpListener::bind("127.0.0.1:0")?;
        let addr = listener.local_addr()?;
        let server = thread::spawn(move || {
            for ua in ["Clash.Meta/1.19.35", "mihomo/1.19.35"] {
                let (mut stream, _) = listener.accept().unwrap();
                let mut req = Vec::new();
                while !req.ends_with(b"\r\n\r\n") {
                    let mut b = [0];
                    stream.read_exact(&mut b).unwrap();
                    req.push(b[0]);
                }
                assert!(String::from_utf8(req).unwrap().contains(ua));
                let valid = !fallback || ua.starts_with("mihomo");
                let body = if valid {
                    "proxies: [{name: test, type: direct}]"
                } else {
                    "c3M6Ly90ZXN0"
                };
                let total = if valid { 100 } else { 500 };
                write!(stream,"HTTP/1.1 200 OK\r\nsubscription-userinfo: upload=10; download=25; total={total}; expire=1798675200\r\nProfile-Update-Interval: 24\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",body.len(),body).unwrap();
                if valid {
                    break;
                }
            }
        });
        let data = download(&format!("http://{addr}/"))?;
        assert!(data.body.starts_with("proxies:"));
        assert_eq!(data.plan.remaining(), Some(65));
        assert_eq!(data.plan.expire, Some(1798675200));
        assert_eq!(data.plan.interval_hours, Some(24));
        server.join().unwrap();
    }
    Ok(())
}
#[test]
#[ignore = "optional private subscription validation"]
fn live_profile() -> Result<()> {
    let Ok(url) = std::env::var("RUST_PROXY_TEST_URL") else {
        return Ok(());
    };
    let p = Profile {
        source: download(&url)?.body,
        ..Default::default()
    };
    let cfg = p
        .config(false, 1, "", 2)
        .map_err(|_| anyhow::anyhow!("配置解析失败"))?;
    eprintln!(
        "nodes: {}",
        cfg["proxies"].as_sequence().map_or(0, Vec::len)
    );
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    Core::launch(dir.path(), &exe, &p, false, true, PORT)?;
    Ok(())
}
fn serve(body: String) -> (String, thread::JoinHandle<()>) {
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", server.local_addr().unwrap());
    (
        url,
        thread::spawn(move || {
            let (mut s, _) = server.accept().unwrap();
            let _ = s.read(&mut [0; 4096]).unwrap();
            write!(
                s,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            )
            .unwrap();
        }),
    )
}
#[test]
#[ignore = "requires mihomo.exe"]
fn cached_category_reload() -> Result<()> {
    use crate::routing::{Plan, lookup};
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    let data = dir.path().join("rules");
    fs::create_dir(&data)?;
    let file = data.join("RP-geosite-youtube.mrs");
    let source = data.join("test.list");
    fs::write(&source, "+.youtube.com\n+.youtu.be\n")?;
    let mut convert = Command::new(&exe);
    convert
        .args(["convert-ruleset", "domain", "text"])
        .arg(&source)
        .arg(&file)
        .current_dir(dir.path());
    ensure!(
        platform::spawn(&mut convert)?.wait()?.success(),
        "MRS test conversion failed"
    );
    let mut p = Profile {
        source: "proxies: [{name: local, type: direct}]\nrules: ['MATCH,local']".into(),
        ..Default::default()
    };
    let core = Core::launch(dir.path(), &exe, &p, false, false, free_port()?)?;
    p.routes.active = Plan::preset(4);
    p.routes
        .active
        .categories
        .insert("youtube".into(), "REJECT".into());
    core.api.reload(&p)?;
    let providers = core.api.get("/providers/rules")?;
    assert_eq!(providers["providers"]["RP-geosite-youtube"]["ruleCount"], 2);
    assert_eq!(
        lookup(dir.path(), &exe, "RP-geosite-youtube", "www.youtube.com")?,
        Some(true)
    );
    assert_eq!(
        lookup(dir.path(), &exe, "RP-geosite-youtube", "notyoutube.com")?,
        Some(false)
    );
    assert_eq!(lookup(dir.path(), &exe, "../data", "example.org")?, None);
    let ip = data.join("ip.mrs");
    fs::write(&source, "10.0.0.0/8\n")?;
    let mut convert = Command::new(&exe);
    convert
        .args(["convert-ruleset", "ipcidr", "text"])
        .arg(&source)
        .arg(&ip)
        .current_dir(dir.path());
    ensure!(
        platform::spawn(&mut convert)?.wait()?.success(),
        "MRS IP conversion failed"
    );
    for (_, key) in crate::routing::CATEGORIES {
        if let Some(id) = key.strip_prefix("ip:") {
            fs::copy(&ip, data.join(format!("RP-geoip-{id}.mrs")))?;
        } else if key != "youtube" {
            fs::copy(&file, data.join(format!("RP-geosite-{key}.mrs")))?;
        }
    }
    assert_eq!(
        lookup(dir.path(), &exe, "RP-geoip-private", "10.1.2.3")?,
        Some(true)
    );
    p.source =
        "proxies: [{name: HK, type: socks5, server: 127.0.0.1, port: 1}]\nrules: ['MATCH,HK']"
            .into();
    for i in 0..5 {
        p.routes.active = Plan::preset(i);
        let expected = p.routes.active.categories.len();
        core.api.reload(&p)?;
        let active = core.api.get("/providers/rules")?["providers"].take();
        assert_eq!(active.as_object().unwrap().len(), expected);
        assert!(
            active
                .as_object()
                .unwrap()
                .values()
                .all(|v| v["ruleCount"].as_u64().unwrap() > 0)
        );
    }
    Ok(())
}
#[test]
#[ignore = "requires mihomo.exe"]
fn real_strategies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    let p = Profile {
        source: "proxies:
  - {name: HK, type: socks5, server: 127.0.0.1, port: 1}
  - {name: JP, type: socks5, server: 127.0.0.1, port: 2}
proxy-groups: [{name: main, type: select, proxies: [JP, HK]}]
rules: ['MATCH,main']"
            .into(),
        ..Default::default()
    };
    let c = Core::launch(dir.path(), &exe, &p, false, false, free_port()?)
        .inspect_err(|_| eprintln!("{:?}", fs::read_to_string(dir.path().join("core.log"))))?;
    let nodes = c.api.get("/proxies")?["proxies"].take();
    assert_eq!(nodes["main"]["now"], "JP");
    for name in strategy::GROUPS {
        assert_eq!(nodes[name]["all"].as_array().unwrap().len(), 2);
        c.api.select("main", name)?;
        c.api.select("GLOBAL", name)?;
        assert_eq!(c.api.get("/proxies")?["proxies"]["main"]["now"], name);
    }
    assert!(c.api.probe(SMART, "http://127.0.0.1:1", 1000)?.is_empty());
    let mut state = State::default();
    let (tx, _rx) = std::sync::mpsc::channel();
    let mut smart = Smart::default();
    let job = thread::spawn(|| {
        Ok(HashMap::from([
            ("HK".to_string(), 300),
            ("JP".to_string(), 35),
        ]))
    });
    while !job.is_finished() {
        thread::yield_now();
    }
    smart.job = Some(job);
    smart.tick(&c.api, &mut state, &tx)?;
    assert_eq!(state.nodes[SMART]["now"], "JP");
    let mut changed = p.clone();
    changed.routes.active.regions.insert("香港".into(), 1);
    changed.routes.active.regions.insert("日本".into(), 6);
    changed.routes.active.regions.insert("韩国".into(), 0);
    changed.routes.active.text = "DOMAIN-SUFFIX,example.org,RP · 日本节点".into();
    c.api.reload(&changed)?;
    let groups = c.api.get("/proxies")?["proxies"].take();
    assert_eq!(groups["RP · 香港节点"]["all"], json!(["HK"]));
    assert_eq!(groups["RP · 日本节点"]["all"], json!(["JP"]));
    assert_eq!(groups["RP · 韩国节点"]["all"], json!(["REJECT"]));
    assert_eq!(c.api.get("/rules")?["rules"][0]["proxy"], "RP · 日本节点");
    changed.routes.active.text = "DOMAIN,bad.test,missing-node".into();
    assert!(c.api.reload(&changed).is_err());
    assert_eq!(c.api.get("/rules")?["rules"][0]["proxy"], "RP · 日本节点");
    Ok(())
}
#[test]
#[ignore = "requires mihomo.exe"]
fn provider_strategies() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    let mut p = Profile {
        source: "proxy-providers:
  test-provider:
    type: inline
    payload:
      - {name: HK, type: socks5, server: 127.0.0.1, port: 1}
      - {name: JP, type: socks5, server: 127.0.0.1, port: 2}"
            .into(),
        ..Default::default()
    };
    p.strategy.include = "jp".into();
    p.routes.active.regions.insert("日本".into(), 6);
    let c = Core::launch(dir.path(), &exe, &p, false, false, free_port()?)
        .inspect_err(|_| eprintln!("{:?}", fs::read_to_string(dir.path().join("core.log"))))?;
    let nodes = c.api.get("/proxies")?["proxies"].take();
    assert_eq!(nodes[SMART]["all"], json!(["JP"]));
    assert_eq!(nodes["RP · 日本节点"]["all"], json!(["JP"]));
    assert_eq!(nodes[strategy::MANUAL]["all"], json!(["HK", "JP"]));
    c.api.select("GLOBAL", SMART)?;
    Ok(())
}
#[test]
#[ignore = "requires mihomo.exe"]
fn failed_batch_keeps_saved_feeds() -> Result<()> {
    use crate::subscriptions::Change;
    let dir = tempfile::tempdir()?;
    let root = dir.path().to_owned();
    let path = root.join("profile.json");
    let exe = crate::test_core();
    let (url, server) = serve("proxies: [{name: new, type: direct}]".into());
    let mut p = Profile::default();
    for (name, url) in [
        ("a", url),
        ("b", format!("http://127.0.0.1:{}/", free_port()?)),
    ] {
        p.change(
            Change::Edit(None, name.into(), url),
            |_| {
                Ok(crate::subscriptions::Download {
                    body: "proxies: [{name: old, type: direct}]".into(),
                    plan: Default::default(),
                })
            },
            |_| Ok(()),
        )?;
    }
    p.persist(&path)?;
    let before = fs::read(&path)?;
    let (commands, rx) = std::sync::mpsc::channel();
    let (tx, events) = std::sync::mpsc::channel();
    let worker = thread::spawn(move || {
        run(
            root,
            exe,
            State {
                profile: p,
                ..Default::default()
            },
            rx,
            tx,
        )
    });
    commands
        .send(Action::Subscription(Change::Refresh(None)))
        .unwrap();
    let Event::Failure(s, msg) = events.recv_timeout(Duration::from_secs(15))? else {
        panic!("batch should fail")
    };
    assert!(msg.contains("b 下载失败"), "{msg}");
    assert!(s.profile.subscriptions[0].body.contains("old"));
    assert_eq!(fs::read(&path)?, before);
    commands.send(Action::Quit).unwrap();
    worker.join().unwrap();
    server.join().unwrap();
    Ok(())
}
#[test]
#[ignore = "requires mihomo.exe"]
fn multiple_subscriptions() -> Result<()> {
    use crate::subscriptions::Change;
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    let path = dir.path().join("profile.json");
    let mut p=Profile{
            source:"proxies: [{name: HK, type: socks5, server: 127.0.0.1, port: 1}]\nproxy-groups: [{name: A, type: select, proxies: [HK]}]\nrules: ['MATCH,A']".into(),
            url:"https://example.org/a".into(),..Default::default()
        };
    save(&path, &p)?;
    p = crate::profile::load(&path)?;
    assert!(p.subscriptions[0].enabled);
    let core = Core::launch(dir.path(), &exe, &p, false, false, free_port()?)?;
    let (url,server)=serve("proxies: [{name: HK, type: socks5, server: 127.0.0.1, port: 2}]\nproxy-providers: {test: {type: inline, payload: [{name: JP, type: socks5, server: 127.0.0.1, port: 3}]}}\nrules: ['MATCH,REJECT']".into());
    let original = p.source.clone();
    p.change(
        Change::Edit(None, "备用".into(), url.clone()),
        download,
        |_| Ok(()),
    )?;
    server.join().unwrap();
    assert_eq!(p.source, original);
    assert!(
        p.change(
            Change::Edit(None, "重复".into(), url),
            |_| panic!(),
            |_| Ok(())
        )
        .is_err()
    );
    p.change(Change::Toggle(1), download, |_| Ok(()))?;
    p.persist(&path)?;
    p = crate::profile::load(&path)?;
    core.api.reload(&p)?;
    let nodes = core.api.get("/proxies")?["proxies"].take();
    assert_eq!(
        nodes[strategy::MANUAL]["all"],
        json!(["HK", "[备用] HK", "[备用] JP"])
    );
    assert_eq!(core.api.get("/rules")?["rules"][0]["proxy"], "A");
    p.scripts.push(crate::scripts::Script::example());
    p.compose()?;
    core.api.reload(&p)?;
    let rules = core.api.get("/rules")?["rules"].take();
    assert_eq!(rules[0]["payload"], "bing.com");
    assert_eq!(rules[0]["proxy"], "DIRECT");
    assert_eq!(rules[3]["payload"], "dola.com");
    assert_eq!(rules[3]["proxy"], "A");
    p.change(Change::Primary(1, true), download, |_| Ok(()))?;
    core.api.reload(&p)?;
    let rules = core.api.get("/rules")?["rules"].take();
    assert_eq!(rules[3]["proxy"], "DIRECT");
    assert_eq!(rules[4]["proxy"], "REJECT");
    p.scripts.clear();
    assert_eq!(
        core.api.get("/proxies")?["proxies"][strategy::MANUAL]["all"],
        json!(["HK", "JP"])
    );
    p.change(Change::Primary(1, false), download, |_| Ok(()))?;
    assert!(p.subscriptions.iter().all(|f| f.enabled));
    p.change(Change::Remove(1), download, |_| Ok(()))?;
    assert_eq!(p.source, original);
    Ok(())
}
#[test]
#[ignore = "requires mihomo.exe"]
fn real_core() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let exe = crate::test_core();
    let (url,server)=serve("proxies: [{name: local, type: direct}]\nproxy-groups: [{name: '策略 A', type: select, proxies: [REJECT, local]}]\nrules: ['MATCH,策略 A']".into());
    let p = Profile {
        source: download(&url)?.body,
        url,
        ..Default::default()
    };
    server.join().unwrap();
    let port = free_port()?;
    let launch = |check| {
        Core::launch(dir.path(), &exe, &p, false, check, port)
            .inspect_err(|_| eprintln!("{:?}", fs::read_to_string(dir.path().join("core.log"))))
    };
    launch(true)?;
    let c = launch(false)?;
    assert!(!c.api.tun_enabled()?);
    c.api.set_tun(false)?;
    for mode in ["global", "direct", "rule"] {
        c.api
            .request("PATCH", "/configs")
            .send_json(json!({"mode":mode}))?;
        assert_eq!(c.api.get("/configs")?["mode"], mode);
    }
    c.api
        .request("PUT", &format!("/proxies/{}", segment("策略 A")))
        .send_json(json!({"name":"local"}))?;
    assert_eq!(c.api.get("/proxies")?["proxies"]["策略 A"]["now"], "local");
    let (target, server) = serve(String::new());
    c.api.delay("local", &target)?;
    server.join().unwrap();
    let (url, server) = serve("success".into());
    let proxy = ureq::Proxy::new(format!("http://127.0.0.1:{port}"))?;
    let http = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(5))
        .proxy(proxy)
        .build();
    assert_eq!(http.get(&url).call()?.into_string()?, "success");
    server.join().unwrap();
    Ok(())
}
