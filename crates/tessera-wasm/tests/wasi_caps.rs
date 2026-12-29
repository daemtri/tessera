mod common;
use common::*;

#[tokio::test]
async fn caps_env_settings_fs_network_no_restrictions() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(site.join("public")).unwrap();
    std::fs::write(site.join("public/hello.txt"), "public-data").unwrap();
    std::fs::write(
        site.join("index.wasm"),
        include_bytes!("fixtures/wasi_http_guest.wasm"),
    )
    .unwrap();
    let mut wasm_cfg = tessera_config::WasmConfig::default();
    wasm_cfg.env.insert("APP_ENV".into(), "prod".into());
    wasm_cfg.mounts = vec![
        tessera_config::WasmMount {
            guest: "/public".into(),
            source: tessera_config::WasmMountSource::Site,
            path: "public".into(),
            writable: false,
        },
        tessera_config::WasmMount {
            guest: "/data".into(),
            source: tessera_config::WasmMountSource::Data,
            path: "cache".into(),
            writable: true,
        },
    ];
    let settings = serde_json::json!({"apiBase":"https://api.example.com","nested":{"port":5432}})
        .as_object()
        .unwrap()
        .clone();
    let runtime = tessera_wasm::spawn_wasm_runtime(tessera_wasm::WasmConfig {
        site_id: "wasm".into(),
        site_dir: site.clone(),
        data_dir: root.path().join("data/sites/wasm"),
        wasm: wasm_cfg,
        settings,
        databases: Default::default(),
        shared_kv_host: None,
        runtime_timeout: std::time::Duration::from_secs(2),
        max_request_body: 1 << 20,
        max_response_body: 16 << 20,
    })
    .unwrap();

    // env 不继承宿主环境；只读配置生效
    let body = runtime.handle(get("/env?key=APP_ENV")).await.unwrap().body;
    assert_eq!(body, bytes::Bytes::from_static(b"prod"));
    assert_eq!(
        runtime.handle(get("/env?key=PATH")).await.unwrap().body,
        bytes::Bytes::new()
    );
    assert!(
        String::from_utf8_lossy(
            &runtime
                .handle(get("/settings?key=apiBase"))
                .await
                .unwrap()
                .body
        )
        .contains("https://api.example.com")
    );
    assert!(
        String::from_utf8_lossy(
            &runtime
                .handle(get("/settings?key=nested.port"))
                .await
                .unwrap()
                .body
        )
        .contains("5432")
    );
    assert_ne!(
        runtime.handle(post("/settings", "")).await.unwrap().status,
        http::StatusCode::OK
    );

    // 文件挂载：site 只读、data 可写、逃逸拒绝
    assert_eq!(
        runtime
            .handle(get("/read-public?file=hello.txt"))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"public-data")
    );
    assert!(
        runtime
            .handle(post("/write-data?file=a.txt", "x"))
            .await
            .unwrap()
            .status
            .is_success()
    );
    assert_ne!(
        runtime
            .handle(post("/write-site", "x"))
            .await
            .unwrap()
            .status,
        http::StatusCode::OK
    );
    assert_ne!(
        runtime
            .handle(get("/read-public?file=../../site.toml"))
            .await
            .unwrap()
            .status,
        http::StatusCode::OK
    );

    // TCP/UDP/HTTP 出站：本地回环/内网不设限
    let tcp = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let tcp_port = tcp.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = tcp.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut b = [0u8; 16];
            let n = s.read(&mut b).await.unwrap();
            s.write_all(&b[..n]).await.unwrap();
        }
    });
    assert_eq!(
        runtime
            .handle(get(&format!("/tcp?host=127.0.0.1&port={tcp_port}")))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"ping")
    );
    let udp = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_port = udp.local_addr().unwrap().port();
    tokio::spawn(async move {
        let mut b = [0u8; 16];
        if let Ok((n, peer)) = udp.recv_from(&mut b).await {
            let _ = udp.send_to(&b[..n], peer).await;
        }
    });
    assert_eq!(
        runtime
            .handle(get(&format!("/udp?host=127.0.0.1&port={udp_port}")))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"ping")
    );

    let http = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let http_port = http.local_addr().unwrap().port();
    tokio::spawn(async move {
        if let Ok((mut s, _)) = http.accept().await {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf).await;
            let _ = s
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok")
                .await;
        }
    });
    let resp = runtime
        .handle(get(&format!("/outgoing?url=http://127.0.0.1:{http_port}/")))
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&resp.body).contains("ok"));
}

#[tokio::test]
async fn settings_get_all_flattened_and_missing_key() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let mut config = cfg(&site, 2000);
    config.settings = serde_json::json!({
        "apiBase": "https://api.example.com",
        "nested": {"port": 5432, "flag": true},
        "list": [1, 2]
    })
    .as_object()
    .unwrap()
    .clone();
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();

    let all = runtime.handle(get("/settings")).await.unwrap();
    assert_eq!(all.status, http::StatusCode::OK);
    let text = String::from_utf8_lossy(&all.body);
    assert!(text.contains("apiBase=https://api.example.com\n"), "{text}");
    assert!(text.contains("nested.port=5432\n"), "{text}");
    assert!(text.contains("nested.flag=true\n"), "{text}");
    assert!(text.contains("list=[1,2]\n"), "{text}");

    let missing = runtime
        .handle(get("/settings?key=does.not.exist"))
        .await
        .unwrap();
    assert_eq!(missing.status, http::StatusCode::OK);
    assert!(missing.body.is_empty());

    let write = runtime
        .handle(post("/settings", "apiBase=evil"))
        .await
        .unwrap();
    assert_ne!(write.status, http::StatusCode::OK);
    runtime.shutdown();
}

#[tokio::test]
async fn env_and_args_and_stdin_are_isolated() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let mut config = cfg(&site, 5000);
    config.wasm.env.insert("ONLY_THIS".into(), "value".into());
    // Ensure a variable definitely present in the host environment is not inherited.
    let host_key = std::env::vars()
        .next()
        .map(|(k, _)| k)
        .unwrap_or_else(|| "PATH".into());
    config
        .wasm
        .env
        .insert("FALLBACK".into(), "wasm-only".into());
    let runtime = tessera_wasm::spawn_wasm_runtime(config).unwrap();
    assert_eq!(
        runtime
            .handle(get("/env?key=ONLY_THIS"))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"value")
    );
    assert_eq!(
        runtime.handle(get("/env?key=FALLBACK")).await.unwrap().body,
        bytes::Bytes::from_static(b"wasm-only")
    );
    assert!(
        runtime
            .handle(get(&format!("/env?key={host_key}")))
            .await
            .unwrap()
            .body
            .is_empty()
    );
    let args = runtime.handle(get("/args")).await.unwrap();
    assert_eq!(args.status, http::StatusCode::OK);
    assert!(args.body.is_empty());
    let stdin = runtime.handle(get("/stdin")).await.unwrap();
    assert_eq!(stdin.status, http::StatusCode::OK);
    assert!(stdin.body.is_empty());
    runtime.shutdown();
}

#[tokio::test]
async fn mounts_are_confined_and_validated() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(site.join("public/sub")).unwrap();
    std::fs::write(site.join("public/sub/hello.txt"), "nested-public").unwrap();
    write_fixture(&site);
    let outside = root.path().join("outside.txt");
    std::fs::write(&outside, "secret").unwrap();
    let data_dir = root.path().join("data/sites/wasm");

    let base_config = || {
        let mut config = cfg(&site, 2000);
        config.data_dir = data_dir.clone();
        config
    };

    // Default: no filesystem mounts at all.
    let runtime = tessera_wasm::spawn_wasm_runtime(base_config()).unwrap();
    assert_ne!(
        runtime
            .handle(get("/read-public?file=../outside.txt"))
            .await
            .unwrap()
            .status,
        http::StatusCode::OK
    );
    runtime.shutdown();

    // Site read-only + data writable; data directory auto-created.
    let mut mounted = base_config();
    mounted.wasm.mounts = vec![
        tessera_config::WasmMount {
            guest: "/public".into(),
            source: tessera_config::WasmMountSource::Site,
            path: "public".into(),
            writable: false,
        },
        tessera_config::WasmMount {
            guest: "/data".into(),
            source: tessera_config::WasmMountSource::Data,
            path: "cache".into(),
            writable: true,
        },
    ];
    let runtime = tessera_wasm::spawn_wasm_runtime(mounted).unwrap();
    assert!(data_dir.join("cache").is_dir());
    assert_eq!(
        runtime
            .handle(get("/read-public?file=sub/hello.txt"))
            .await
            .unwrap()
            .body,
        bytes::Bytes::from_static(b"nested-public")
    );
    // Guest-visible path traversal and absolute paths are rejected by WASI.
    for path in ["../outside.txt", "../../outside.txt", "/outside.txt"] {
        let resp = runtime
            .handle(get(&format!("/read-public?file={path}")))
            .await
            .unwrap();
        assert_ne!(resp.status, http::StatusCode::OK, "path {path}");
        assert!(!String::from_utf8_lossy(&resp.body).contains("secret"));
    }
    let write = runtime
        .handle(post("/write-data?file=sub.txt", "hello-data"))
        .await
        .unwrap();
    assert!(write.status.is_success());
    assert_eq!(
        std::fs::read_to_string(data_dir.join("cache/sub.txt")).unwrap(),
        "hello-data"
    );
    // Writing to the site mount fails and does not mutate the site directory.
    assert_ne!(
        runtime
            .handle(post("/write-site", "nope"))
            .await
            .unwrap()
            .status,
        http::StatusCode::OK
    );
    assert!(!site.join("public/out.txt").exists());
    runtime.shutdown();

    let mount =
        |guest: &str, source: tessera_config::WasmMountSource, path: &str, writable: bool| {
            tessera_config::WasmMount {
                guest: guest.into(),
                source,
                path: path.into(),
                writable,
            }
        };

    // writable site: mount is rejected (defense in depth beyond config parsing).
    let mut bad = base_config();
    bad.wasm.mounts = vec![mount(
        "/public",
        tessera_config::WasmMountSource::Site,
        "public",
        true,
    )];
    assert!(tessera_wasm::spawn_wasm_runtime(bad).is_err());

    // Missing site source directory.
    let mut bad = base_config();
    bad.wasm.mounts = vec![mount(
        "/public",
        tessera_config::WasmMountSource::Site,
        "does-not-exist",
        false,
    )];
    assert!(tessera_wasm::spawn_wasm_runtime(bad).is_err());

    // Duplicate guest paths.
    let mut bad = base_config();
    bad.wasm.mounts = vec![
        mount("/data", tessera_config::WasmMountSource::Data, "one", true),
        mount("/data", tessera_config::WasmMountSource::Data, "two", true),
    ];
    assert!(tessera_wasm::spawn_wasm_runtime(bad).is_err());

    // Invalid guest paths.
    for guest in ["public", "/", "/a/../b", "/a//b", "/a/", "/a\\b"] {
        let mut bad = base_config();
        bad.wasm.mounts = vec![mount(
            guest,
            tessera_config::WasmMountSource::Data,
            "d",
            true,
        )];
        assert!(
            tessera_wasm::spawn_wasm_runtime(bad).is_err(),
            "guest {guest}"
        );
    }

    // Host path escapes (direct config construction bypassing config validation).
    for (source, path) in [
        (tessera_config::WasmMountSource::Site, "../site/public"),
        (tessera_config::WasmMountSource::Site, "/outside"),
        (tessera_config::WasmMountSource::Data, "../escaped"),
        (tessera_config::WasmMountSource::Data, "/escaped"),
    ] {
        let mut bad = base_config();
        bad.wasm.mounts = vec![mount("/m", source, path, true)];
        assert!(
            tessera_wasm::spawn_wasm_runtime(bad).is_err(),
            "path {path:?}"
        );
    }
}

#[tokio::test]
async fn symlink_mount_escaping_site_or_data_is_rejected() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let outside = root.path().join("outside-dir");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "secret").unwrap();

    #[cfg(windows)]
    let link_result = std::os::windows::fs::symlink_dir(&outside, site.join("escape"));
    #[cfg(unix)]
    let link_result = std::os::unix::fs::symlink(&outside, site.join("escape"));
    #[cfg(not(any(windows, unix)))]
    let link_result: std::io::Result<()> = Err(std::io::Error::other("unsupported platform"));

    if link_result.is_err() {
        // Creating symlinks may require privileges on Windows; skip in that case.
        return;
    }

    let mut config = cfg(&site, 2000);
    config.data_dir = root.path().join("data/sites/wasm");
    config.wasm.mounts = vec![tessera_config::WasmMount {
        guest: "/public".into(),
        source: tessera_config::WasmMountSource::Site,
        path: "escape".into(),
        writable: false,
    }];
    assert!(tessera_wasm::spawn_wasm_runtime(config).is_err());
}

#[tokio::test]
async fn data_mount_rejects_symlink_intermediate_without_creating_outside_dirs() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let data_dir = root.path().join("data/sites/wasm");
    std::fs::create_dir_all(&data_dir).unwrap();
    let outside = root.path().join("outside-dir");
    std::fs::create_dir_all(&outside).unwrap();
    let link = data_dir.join("escape");
    #[cfg(windows)]
    let link_result = std::os::windows::fs::symlink_dir(&outside, &link);
    #[cfg(unix)]
    let link_result = std::os::unix::fs::symlink(&outside, &link);
    #[cfg(not(any(windows, unix)))]
    let link_result: std::io::Result<()> = Err(std::io::Error::other("unsupported platform"));
    if link_result.is_err() {
        // Creating symlinks may require privileges on Windows; skip when unavailable.
        return;
    }

    let mut config = cfg(&site, 2000);
    config.data_dir = data_dir;
    config.wasm.mounts = vec![tessera_config::WasmMount {
        guest: "/data".into(),
        source: tessera_config::WasmMountSource::Data,
        path: "escape/nested".into(),
        writable: true,
    }];
    let result = tessera_wasm::spawn_wasm_runtime(config);
    assert!(result.is_err(), "mount through symlink must be rejected");
    assert!(
        !outside.join("nested").exists(),
        "mount validation must not create directories outside the data root"
    );
}

#[tokio::test]
async fn guest_stdio_is_captured_and_truncated_without_trapping() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 5000)).unwrap();
    let resp = runtime.handle(get("/stdio?bytes=100000")).await.unwrap();
    assert_eq!(resp.status, http::StatusCode::OK);
    assert_eq!(resp.body, bytes::Bytes::from_static(b"wrote 100000"));
    // The instance stays usable after truncated stdio output.
    assert_eq!(
        runtime.handle(get("/")).await.unwrap().body,
        bytes::Bytes::from_static(b"hello from wasm")
    );
    runtime.shutdown();
}

#[tokio::test]
async fn keyvalue_is_per_instance_and_persists_across_requests() {
    let root = tempfile::tempdir().unwrap();
    let site = root.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 3000)).unwrap();

    for (uri, expected) in [
        ("/kv-set?key=alpha&value=one", "ok"),
        ("/kv-get?key=alpha", "one"),
        ("/kv-set?key=alpha&value=updated", "ok"),
        ("/kv-get?key=alpha", "updated"),
        ("/kv-exists?key=alpha", "true"),
        ("/kv-set?key=beta&value=two", "ok"),
        ("/kv-list", "alpha,beta"),
        ("/kv-delete?key=alpha", "ok"),
        ("/kv-exists?key=alpha", "false"),
        ("/kv-get?key=alpha", ""),
        ("/kv-open?bucket=other", "no-such-store"),
        ("/kv-open?bucket=", "ok"),
        ("/kv-set?key=counter&value=5", "ok"),
        ("/kv-inc?key=counter&delta=3", "8"),
        ("/kv-inc?key=counter", "9"),
        ("/kv-batch-set?pairs=k1:v1,k2:v2", "ok"),
        ("/kv-batch-get?keys=k1,missing,k2", "k1=v1\nmissing\nk2=v2"),
        ("/kv-batch-delete?keys=k1,k2", "ok"),
        ("/kv-batch-get?keys=k1,k2", "missing\nmissing"),
        ("/kv-exists?key=k1", "false"),
    ] {
        let resp = runtime.handle(get(uri)).await.unwrap();
        let expected_status = if uri == "/kv-open?bucket=other" {
            http::StatusCode::NOT_FOUND
        } else {
            http::StatusCode::OK
        };
        assert_eq!(resp.status, expected_status, "{uri}");
        assert_eq!(resp.body, bytes::Bytes::from(expected.to_string()), "{uri}");
    }
    let overflow = runtime
        .handle(get("/kv-inc?key=counter&delta=18446744073709551615"))
        .await
        .unwrap();
    assert_eq!(overflow.status, http::StatusCode::INTERNAL_SERVER_ERROR);
    assert!(String::from_utf8_lossy(&overflow.body).starts_with("err"));

    let invalid_delta = runtime
        .handle(get("/kv-inc?key=counter&delta=abc"))
        .await
        .unwrap();
    assert_eq!(invalid_delta.status, http::StatusCode::BAD_REQUEST);
    let missing_key = runtime.handle(get("/kv-get")).await.unwrap();
    assert_eq!(missing_key.status, http::StatusCode::BAD_REQUEST);

    // A guest trap destroys the instance; the rebuilt instance starts with an empty KV.
    runtime
        .handle(get("/kv-set?key=ephemeral&value=1"))
        .await
        .unwrap();
    assert!(runtime.handle(get("/trap")).await.is_err());
    let cleared = runtime.handle(get("/kv-get?key=ephemeral")).await.unwrap();
    assert_eq!(cleared.status, http::StatusCode::OK);
    assert!(cleared.body.is_empty());
    runtime.shutdown();

    // Two Wasm site instances are isolated.
    let site_b = root.path().join("site-b");
    std::fs::create_dir_all(&site_b).unwrap();
    write_fixture(&site_b);
    let mut cfg_a = cfg(&site, 3000);
    cfg_a.site_id = "wasm-a".into();
    let mut cfg_b = cfg(&site_b, 3000);
    cfg_b.site_id = "wasm-b".into();
    let rt_a = tessera_wasm::spawn_wasm_runtime(cfg_a).unwrap();
    let rt_b = tessera_wasm::spawn_wasm_runtime(cfg_b).unwrap();
    rt_a.handle(get("/kv-set?key=shared&value=a")).await.unwrap();
    let b_before = rt_b.handle(get("/kv-get?key=shared")).await.unwrap();
    assert!(b_before.body.is_empty());
    rt_b.handle(get("/kv-set?key=shared&value=b")).await.unwrap();
    assert_eq!(
        rt_a.handle(get("/kv-get?key=shared")).await.unwrap().body,
        bytes::Bytes::from_static(b"a")
    );
    assert_eq!(
        rt_b.handle(get("/kv-get?key=shared")).await.unwrap().body,
        bytes::Bytes::from_static(b"b")
    );
    rt_a.shutdown();
    rt_b.shutdown();
}

#[tokio::test]
async fn clocks_and_random_are_available() {
    let dir = tempfile::tempdir().unwrap();
    let site = dir.path().join("site");
    std::fs::create_dir_all(&site).unwrap();
    write_fixture(&site);
    let runtime = tessera_wasm::spawn_wasm_runtime(cfg(&site, 2000)).unwrap();

    let clock = runtime.handle(get("/clock")).await.unwrap();
    assert_eq!(clock.status, http::StatusCode::OK);
    let clock_text = String::from_utf8_lossy(&clock.body);
    let mut fields = clock_text.split_whitespace();
    let wall = fields.next().and_then(|value| value.strip_prefix("wall="));
    let mono = fields.next().and_then(|value| value.strip_prefix("mono="));
    assert!(wall.is_some(), "{clock_text}");
    assert!(mono.is_some(), "{clock_text}");
    assert!(fields.next().is_none(), "{clock_text}");
    let wall = wall.unwrap();
    let (seconds, nanos) = wall.split_once('.').unwrap_or((wall, ""));
    seconds.parse::<u64>().unwrap();
    if !nanos.is_empty() {
        nanos.parse::<u32>().unwrap();
    }
    mono.unwrap().parse::<u64>().unwrap();

    let random = runtime.handle(get("/random?bytes=16")).await.unwrap();
    assert_eq!(random.status, http::StatusCode::OK);
    let text = String::from_utf8_lossy(&random.body);
    assert_eq!(text.len(), 32, "{text}");
    assert!(text.bytes().all(|b| b.is_ascii_hexdigit()));
    let random2 = runtime.handle(get("/random?bytes=16")).await.unwrap();
    assert_ne!(random.body, random2.body);
    runtime.shutdown();
}
