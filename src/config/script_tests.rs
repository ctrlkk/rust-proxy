use super::*;
#[test]
fn verge_template_fallback_order_and_duplicates() -> Result<()> {
    for (names, expected) in [
        (vec!["流媒体", "自动选择", "节点选择"], "自动选择"),
        (vec!["其他", "Proxy 1"], "Proxy 1"),
        (vec!["默认", "其他"], "默认"),
        (vec![], "DIRECT"),
    ] {
        let groups: Vec<_> = names
            .iter()
            .map(|n| serde_json::json!({"name":n}))
            .collect();
        let mut data = serde_json::json!({"proxy-groups":groups}).to_string();
        for _ in 0..2 {
            apply(&[Script::example()], "A", &mut data)?;
            let obj: serde_json::Value = serde_json::from_str(&data)?;
            assert_eq!(
                obj["rules"],
                serde_json::json!([
                    "DOMAIN-SUFFIX,bing.com,DIRECT",
                    "DOMAIN-SUFFIX,bing.com.cn,DIRECT",
                    "DOMAIN-SUFFIX,cn.bing.com,DIRECT",
                    format!("DOMAIN-SUFFIX,dola.com,{expected}")
                ])
            );
        }
    }
    Ok(())
}
#[test]
fn chain_and_disable() -> Result<()> {
    use crate::profile::{Profile, load};
    let mut p = Profile {
        source: "proxies: [{name: A, type: direct}]\nrules: ['MATCH,A']".into(),
        ..Default::default()
    };
    p.restore_feeds()?;
    let original = p.source.clone();
    p.scripts=vec![Script::example(),Script{enabled:true,name:"test".into(),code:"function main(c,n) {console.log(n,c.rules.length); c.rules.unshift('DOMAIN,test.local,A'); return c;}".into()}];
    assert!(p.compose()?.contains("原有订阅 5"));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("profile.json");
    p.persist(&path)?;
    let mut p = load(&path)?;
    let cfg = p.config(false, 1, "", 7890)?;
    assert_eq!(cfg["rules"][0], "DOMAIN,test.local,A");
    assert_eq!(cfg["rules"][4], "DOMAIN-SUFFIX,dola.com,DIRECT");
    let output = report(&cfg, "", "dola.com,bing.com")?;
    assert!(output.log.contains("dola.com → DIRECT"));
    assert!(output.rules.starts_with("1. "));
    p.scripts.clear();
    p.compose()?;
    assert_eq!(p.source, original);
    Ok(())
}
#[test]
fn invalid_and_interrupted_scripts() {
    for code in [
        "function main(",
        "function main(){throw Error('bad')}",
        "function main(){return null}",
        "function main(){while(true){}}",
        "function main(){return require('fs')}",
    ] {
        assert!(
            execute(
                code,
                "{}",
                "test",
                Instant::now() + Duration::from_millis(150)
            )
            .is_err()
        );
    }
}
