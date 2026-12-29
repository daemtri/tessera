mod common;

use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use http::StatusCode;
use tessera_config::{SharedKvConfig, SharedKvEvictionPolicy};
use tessera_runtime::SiteRuntime;
use tessera_wasm::SharedKvHost;

async fn body(runtime: &Arc<dyn SiteRuntime>, uri: &str) -> String {
    let resp = runtime
        .handle(get(uri))
        .await
        .unwrap_or_else(|err| panic!("{uri}: {err:?}"));
    assert_eq!(resp.status, StatusCode::OK, "{uri}");
    String::from_utf8_lossy(&resp.body).into_owned()
}

#[tokio::test]
async fn guest_roundtrips_all_types_and_commands() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 3000)).unwrap();

    for (uri, expected) in [
        ("/skv-set?key=null&type=null", "true"),
        ("/skv-get?key=null", "null"),
        ("/skv-set?key=bool&type=bool&value=true", "true"),
        ("/skv-get?key=bool", "bool:true"),
        ("/skv-set?key=int&type=int&value=-42", "true"),
        ("/skv-get?key=int", "int:-42"),
        ("/skv-set?key=float&type=float&value=1.5", "true"),
        ("/skv-get?key=float", "float:1.5"),
        ("/skv-set?key=text&type=text&value=hello", "true"),
        ("/skv-get?key=text", "text:hello"),
        ("/skv-set?key=bytes&type=bytes&value=hello", "true"),
        ("/skv-get?key=bytes", "bytes:68656c6c6f"),
        (
            "/skv-set?key=list&type=list&value=int:1;text:a;bool:true;null;float:2.5;bytes:6869",
            "true",
        ),
        (
            "/skv-get?key=list",
            "list:int:1;text:a;bool:true;null;float:2.5;bytes:6869",
        ),
        ("/skv-set?key=map&type=map&value=a=int:1;b=text:two", "true"),
        ("/skv-get?key=map", "map:a=int:1;b=text:two"),
        ("/skv-keys", "bool,bytes,float,int,list,map,null,text"),
        ("/skv-exists?key=null", "true"),
        ("/skv-delete?key=null", "true"),
        ("/skv-delete?key=null", "false"),
        ("/skv-exists?key=null", "false"),
        ("/skv-get?key=null", ""),
        // NX / XX conditions.
        ("/skv-set?key=cond&value=one&nx=true", "true"),
        ("/skv-set?key=cond&value=two&nx=true", "false"),
        ("/skv-get?key=cond", "text:one"),
        ("/skv-set?key=missing&value=x&xx=true", "false"),
        ("/skv-set?key=cond&value=two&xx=true", "true"),
        ("/skv-get?key=cond", "text:two"),
        (
            "/skv-set?key=cond&value=x&nx=true&xx=true",
            "err:invalid-argument",
        ),
        ("/skv-set?key=cond&value=x&ttl=0", "err:invalid-argument"),
        (
            "/skv-set?key=cond&value=x&ttl=100&keep_ttl=true",
            "err:invalid-argument",
        ),
        // TTL / EXPIRE / PERSIST.
        ("/skv-set?key=ttl&value=x&ttl=5000", "true"),
        ("/skv-persist?key=ttl", "true"),
        ("/skv-ttl?key=ttl", "persistent"),
        ("/skv-persist?key=ttl", "false"),
        ("/skv-expire?key=ttl&ttl=60", "true"),
        ("/skv-expire?key=missing&ttl=60", "false"),
        ("/skv-expire?key=ttl&ttl=0", "err:invalid-argument"),
        // INCR.
        ("/skv-inc?key=counter&delta=5", "5"),
        ("/skv-inc?key=counter&delta=-2", "3"),
        ("/skv-get?key=counter", "int:3"),
        ("/skv-inc?key=text", "err:wrong-type"),
        (
            "/skv-set?key=max&type=int&value=9223372036854775807",
            "true",
        ),
        ("/skv-inc?key=max&delta=1", "err:overflow"),
        ("/skv-get?key=max", "int:9223372036854775807"),
        // Compare-and-swap.
        ("/skv-cas?key=cas&type=int&value=1", "true"),
        ("/skv-cas?key=cas&type=int&value=2", "false"),
        (
            "/skv-cas?key=cas&type=int&value=2&expected=1&expected_type=int",
            "true",
        ),
        ("/skv-get?key=cas", "int:2"),
        (
            "/skv-cas?key=cas&type=int&value=3&expected=9&expected_type=int",
            "false",
        ),
        (
            "/skv-cas?key=cas&type=int&value=3&expected=2&expected_type=int",
            "true",
        ),
        ("/skv-ttl?key=missing-key", "missing"),
    ] {
        assert_eq!(body(&runtime, uri).await, expected, "{uri}");
    }

    let ttl = body(&runtime, "/skv-ttl?key=ttl").await;
    assert!(
        ttl.starts_with("expiring:") || ttl == "missing",
        "unexpected ttl status: {ttl}"
    );
    tokio::time::sleep(Duration::from_millis(140)).await;
    assert_eq!(body(&runtime, "/skv-get?key=ttl").await, "");
    assert_eq!(body(&runtime, "/skv-exists?key=ttl").await, "false");
    assert_eq!(body(&runtime, "/skv-ttl?key=ttl").await, "missing");
    runtime.shutdown();
}

#[tokio::test]
async fn host_shares_same_site_across_workers_and_isolates_sites() {
    let root = tempfile::tempdir().unwrap();
    let site_a = root.path().join("site-a");
    let site_b = root.path().join("site-b");
    write_fixture(&site_a);
    write_fixture(&site_b);
    let host = Arc::new(SharedKvHost::new());

    let mut config_a = cfg(&site_a, 3000);
    config_a.site_id = "site-a".into();
    config_a.wasm.workers = 4;
    config_a.shared_kv_host = Some(host.clone());
    let runtime_a = tessera_wasm::spawn_wasm_runtime(config_a).unwrap();

    let mut config_b = cfg(&site_b, 3000);
    config_b.site_id = "site-b".into();
    config_b.wasm.workers = 2;
    config_b.shared_kv_host = Some(host.clone());
    let runtime_b = tessera_wasm::spawn_wasm_runtime(config_b).unwrap();

    assert_eq!(
        body(&runtime_a, "/skv-set?key=shared&value=a").await,
        "true"
    );
    assert_eq!(body(&runtime_b, "/skv-get?key=shared").await, "");
    assert_eq!(
        body(&runtime_b, "/skv-set?key=shared&value=b").await,
        "true"
    );
    assert_eq!(body(&runtime_a, "/skv-get?key=shared").await, "text:a");
    assert_eq!(body(&runtime_b, "/skv-get?key=shared").await, "text:b");

    // All four round-robin workers see the value written by another worker.
    for _ in 0..8 {
        assert_eq!(body(&runtime_a, "/skv-get?key=shared").await, "text:a");
    }

    let mut tasks = Vec::new();
    for _ in 0..64 {
        let runtime = runtime_a.clone();
        tasks.push(tokio::spawn(async move {
            let resp = runtime
                .handle(get("/skv-inc?key=race&delta=1"))
                .await
                .unwrap();
            assert_eq!(resp.status, StatusCode::OK);
            let text = String::from_utf8_lossy(&resp.body).into_owned();
            text.parse::<i64>()
                .unwrap_or_else(|_| panic!("unexpected increment response: {text:?}"))
        }));
    }
    for task in tasks {
        task.await.unwrap();
    }
    assert_eq!(body(&runtime_a, "/skv-get?key=race").await, "int:64");
    assert_eq!(body(&runtime_b, "/skv-get?key=race").await, "");

    // A new runtime for the same site reuses the host namespace (hot reload
    // semantics), while removing the site drops its namespace.
    runtime_a.shutdown();
    let mut config_a2 = cfg(&site_a, 3000);
    config_a2.site_id = "site-a".into();
    config_a2.wasm.workers = 2;
    config_a2.shared_kv_host = Some(host.clone());
    let runtime_a2 = tessera_wasm::spawn_wasm_runtime(config_a2).unwrap();
    assert_eq!(body(&runtime_a2, "/skv-get?key=shared").await, "text:a");
    assert_eq!(body(&runtime_a2, "/skv-get?key=race").await, "int:64");

    assert!(host.remove_site("site-a"));
    let mut config_a3 = cfg(&site_a, 3000);
    config_a3.site_id = "site-a".into();
    config_a3.shared_kv_host = Some(host.clone());
    let runtime_a3 = tessera_wasm::spawn_wasm_runtime(config_a3).unwrap();
    assert_eq!(body(&runtime_a3, "/skv-get?key=shared").await, "");
    assert_eq!(body(&runtime_b, "/skv-get?key=shared").await, "text:b");

    runtime_a2.shutdown();
    runtime_a3.shutdown();
    runtime_b.shutdown();
}

#[tokio::test]
async fn capacity_eviction_limits_and_default_ttl_are_configurable() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    write_fixture(&site);

    let mut config = cfg(&site, 3000);
    config.site_id = "limited".into();
    config.wasm.shared_kv = Some(SharedKvConfig {
        max_entries: Some(2),
        max_bytes: None,
        eviction: SharedKvEvictionPolicy::Lru,
        default_ttl: None,
        max_key_bytes: Some(16),
        max_value_bytes: Some(16),
    });
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    assert_eq!(body(&runtime, "/skv-set?key=a&value=1").await, "true");
    assert_eq!(body(&runtime, "/skv-set?key=b&value=2").await, "true");
    assert_eq!(body(&runtime, "/skv-get?key=a").await, "text:1");
    assert_eq!(body(&runtime, "/skv-set?key=c&value=3").await, "true");
    assert_eq!(body(&runtime, "/skv-keys").await, "a,c");
    assert_eq!(body(&runtime, "/skv-get?key=b").await, "");
    assert_eq!(
        body(&runtime, "/skv-set?key=toolongkey0123456&value=x").await,
        "err:key-too-large"
    );
    assert_eq!(
        body(&runtime, "/skv-set?key=k&value=12345678901234567").await,
        "err:value-too-large"
    );
    runtime.shutdown();

    let site2 = root.path().join("site2");
    write_fixture(&site2);
    let mut config = cfg(&site2, 3000);
    config.site_id = "ttl-default".into();
    config.wasm.shared_kv = Some(SharedKvConfig {
        max_entries: None,
        max_bytes: None,
        eviction: SharedKvEvictionPolicy::default(),
        default_ttl: Some(Duration::from_millis(80)),
        max_key_bytes: None,
        max_value_bytes: None,
    });
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    assert_eq!(body(&runtime, "/skv-set?key=k&value=v").await, "true");
    let ttl = body(&runtime, "/skv-ttl?key=k").await;
    assert!(ttl.starts_with("expiring:"), "{ttl}");
    tokio::time::sleep(Duration::from_millis(160)).await;
    assert_eq!(body(&runtime, "/skv-get?key=k").await, "");
    runtime.shutdown();

    let site3 = root.path().join("site3");
    write_fixture(&site3);
    let mut config = cfg(&site3, 3000);
    config.site_id = "byte-limited".into();
    config.wasm.shared_kv = Some(SharedKvConfig {
        max_entries: None,
        max_bytes: Some(6),
        eviction: SharedKvEvictionPolicy::Lru,
        default_ttl: None,
        max_key_bytes: None,
        max_value_bytes: None,
    });
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    assert_eq!(body(&runtime, "/skv-set?key=a&value=1234").await, "true");
    assert_eq!(body(&runtime, "/skv-set?key=b&value=1234").await, "true");
    assert_eq!(body(&runtime, "/skv-keys").await, "b");
    assert_eq!(body(&runtime, "/skv-get?key=a").await, "");
    runtime.shutdown();
}

#[tokio::test]
async fn scheduler_and_http_workers_share_site_namespace() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("sched");
    std::fs::create_dir_all(&site).unwrap();
    std::fs::copy(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("tests/fixtures/wasi_scheduler_guest.wasm"),
        site.join("index.wasm"),
    )
    .unwrap();
    let mut config = cfg(&site, 3000);
    config.site_id = "sched-kv".into();
    config.wasm.workers = 3;
    config.wasm.schedule_interval = Some(Duration::from_millis(100));
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();

    let deadline = Instant::now() + Duration::from_secs(3);
    let mut ticks = 0i64;
    while Instant::now() < deadline {
        let text = body(&runtime, "/skv-get?key=ticks").await;
        if let Ok(value) = text.parse::<i64>() {
            ticks = value;
            if value >= 2 {
                break;
            }
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(ticks >= 2, "scheduler never updated shared kv: {ticks}");

    let later = Instant::now() + Duration::from_secs(2);
    let mut grew = false;
    while Instant::now() < later {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let text = body(&runtime, "/skv-get?key=ticks").await;
        if text.parse::<i64>().is_ok_and(|value| value > ticks) {
            grew = true;
            break;
        }
    }
    assert!(
        grew,
        "shared kv counter did not keep increasing from scheduler ticks"
    );
    runtime.shutdown();
}
